# Clobber

**Shared memory for a team of AI agents, on [Relate](https://github.com/relatedb/relate), that catches agents silently overwriting each other.**

When several agents share one memory, an agent reads a task, thinks for a few seconds, and writes. If a teammate changed that task in the meantime, the write lands anyway, built on an outdated view. Nobody notices: the teammate's work is quietly contradicted or lost. Developers hit this as soon as agents share state (one public test: 5 coding agents on one repo lost about 24% of their intended changes).

Clobber stores the team's memory as a graph in Relate and uses the graph to answer one question on every write: *did a teammate change this after you last read it?*

- **Shadow mode** writes anyway and records which newer facts the writer missed.
- **Protect mode** refuses the write, tells the agent what it missed, and the agent reads again and retries.
- **Blast radius** follows the lineage graph to find every later fact built on a wrong one.

## The graph

```text
(:Agent)-[:WROTE]->(:Fact {id, text})-[:ABOUT]->(:Entity)
(:Agent)-[:SAW {seq}]->(:Entity)        the newest write number this agent has read
(:Fact)-[:BUILT_ON]->(:Fact)            the version the writer had read
(:Fact)-[:STALE_OVER]->(:Fact)          a teammate's newer fact the writer had not read
```

The stale-write check is a Cypher pattern over those relationships:

```cypher
MATCH (a:Agent {name: $agent})-[s:SAW]->(e:Entity {id: $entity})
MATCH (b:Agent)-[:WROTE]->(f:Fact)-[:ABOUT]->(e)
WHERE f.id > s.seq AND b.name <> $agent
RETURN f.id, b.name, f.text
```

It runs in the same Relate transaction as the write. Every write bumps one shared counter, so two agents writing at the same moment conflict in Relate's optimistic concurrency control; one retries and sees the other's fact. That makes the check exact: no race window.

## Results

From `clobber demo` on a laptop (embedded Relate, single `.rl` file), counted against the demo's own ground truth:

| Agents × updates on tasks | Mode | Writes applied | Updates lost | What Clobber did |
|---|---|---|---|---|
| 5 × 20 on 3 | off | 100 | 66 | nothing |
| 5 × 20 on 3 | shadow | 100 | 71 | recorded all 71; 0 missed, 0 false |
| 5 × 20 on 3 | protect | 100 | **0** | refused 98; agents re-read and retried |
| 50 × 10 on 5 | shadow | 500 | 207 | recorded all 207; 0 missed, 0 false |
| 50 × 10 on 5 | protect | 346 | **0** | refused 2,803; 154 updates gave up after 10 tries |

Lost update: a write applied on a view older than a teammate's change. Your numbers will differ by machine and seed.

## Try it

Requirements: Rust 1.99 or newer.

```bash
git clone https://github.com/froth-labs/clobber && cd clobber
scripts/demo.sh        # the whole demo in about a minute; PAUSE=1 to step through it
```

Or step by step:

```bash
cargo build --release
alias clobber=./target/release/clobber

clobber --db story.rl story --mode shadow   # planner, coder, reviewer on one ticket; the coder works from an old view
clobber --db safe.rl  story --mode protect  # same story: the coder is refused, reads again, writes on top

clobber --db team.rl demo --agents 5 --mode shadow   # agents write over each other; Clobber records it
clobber --db team.rl conflicts                       # who wrote on an outdated view, and what they missed
clobber --db team.rl blast --fact 4                  # every later fact built on fact #4
clobber --db team.rl report                          # clobber-report.html: the graph, stale writes in red

clobber --db safe.rl demo --agents 5 --mode protect  # same team, zero lost updates
```

Use it by hand, as an agent would:

```bash
clobber --db t.rl recall   --agent coder   --entity ticket-42
clobber --db t.rl remember --agent planner --entity ticket-42 --text "owner: planner"
clobber --db t.rl remember --agent coder   --entity ticket-42 --text "owner: coder" --mode protect
# refused: read these first, then retry:  #1 by planner: owner: planner
```

Or as a library: `Team::open("team.rl")`, then `recall` and `remember` (see `src/lib.rs`).

## Explore the graph with Relate and Neo4j Browser

Install the Relate CLI (`brew install relatedb/tap/relate`, or see [Relate's install docs](https://github.com/relatedb/relate)), serve the team memory over Bolt, and connect Neo4j Browser:

```bash
relate serve --database team.rl --bolt 7687
# open https://browser.neo4j.io and connect to bolt://localhost:7687
```

```cypher
// Who wrote on an outdated view, on which task, and whose change they missed
MATCH p=(:Agent)-[:WROTE]->(:Fact)-[:STALE_OVER]->(:Fact)<-[:WROTE]-(:Agent) RETURN p LIMIT 50

// The agents that most often worked on stale information
MATCH (a:Agent)-[:WROTE]->(:Fact)-[s:STALE_OVER]->() RETURN a.name, count(s) AS stale ORDER BY stale DESC

// Everything built on a bad fact
MATCH path=(:Fact {id: 4})<-[:BUILT_ON*1..]-(:Fact) RETURN path
```

`relate serve --database team.rl --mcp stdio` gives an MCP client (Claude Code, Cursor) the same graph as tools.

## Uses

- **Relate** (Apache-2.0), embedded through the `relate` crate: Cypher, explicit transactions, optimistic write conflicts (`Error::Conflict`), single-file `.rl` storage, variable-length path queries; plus `relate serve` (Bolt, MCP) for exploring.
- Rust crates: `clap`, `serde_json`. The HTML report loads `vis-network` from unpkg.
- No LLM and no paid service: the demo agents are simulated, so judges need no API keys.
- **Earlier code:** the stale-write idea comes from [BAiD](https://github.com/froth-labs/BAiD) (Froth Labs, Apache-2.0), where we built it as a write-sequence ledger in Rust (PR #15). Clobber is a new project started during the contest: the graph model, the Cypher checks, the Relate transactions, lineage, blast radius, the CLI and the report are all new.
- **AI use:** written with help from Claude Code (Anthropic) for code and docs; reviewed and run by us.

## Limits

- Every write bumps one shared counter. That keeps the check exact, but under heavy contention (50 agents on 5 tasks) writes retry a lot and the slowest take seconds. A per-entity counter is the next step.
- The demo's agents are simulated; real LLM agents would call `recall` and `remember` the same way.
- Writes made directly to the graph, around Clobber, are not checked.

## License

Apache-2.0. Relate and Neo4j are trademarks of Neo4j, Inc. This project is not affiliated with or endorsed by Neo4j.
