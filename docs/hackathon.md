# Relate by Neo4j hackathon: submission kit

Deadline: 11 December 2026, 6 pm PST.

## Checklist

- [x] New project, started during the contest (first commit 28 Nov 2026)
- [x] Uses Relate (`relate` crate 1.4): Cypher, transactions, write conflicts, `.rl` storage
- [x] Topic `relate` on the repo
- [x] Earlier code and AI use disclosed (README, "Uses")
- [x] Apache-2.0 license; no claim of Neo4j endorsement
- [x] Runs with no API keys: `scripts/demo.sh`
- [ ] Repo made **public**
- [ ] `relate serve` + Neo4j Browser tried end to end, screenshot for Devpost
- [ ] Demo video, 2 minutes or less, uploaded (YouTube or Vimeo, public or unlisted)
- [ ] Devpost form filled in (text below)

## Devpost text

**Name:** Clobber

**Tagline:** Shared memory for AI agent teams that catches agents silently overwriting each other.

**Inspiration.** When several AI agents share one memory, an agent reads a task, thinks for a few seconds, and writes. If a teammate changed the task in the meantime, the write lands anyway, built on an old view. No error, no log. In one public test, 5 coding agents on one repo lost about 24% of their intended changes.

**What it does.** Clobber stores a team's memory as a graph in Relate, including what each agent has read. On every write it asks one Cypher question: did a teammate change this after you last read it? Shadow mode stores the write and records what was missed. Protect mode refuses it until the agent reads again. A lineage query shows every later fact built on a bad one.

**How we built it.** Rust on the embedded `relate` crate. Agents, facts and entities are nodes; `SAW {seq}`, `WROTE`, `ABOUT`, `BUILT_ON` and `STALE_OVER` are relationships. The check runs in the same Relate transaction as the write, and every write bumps one shared counter, so two agents writing at once hit Relate's write conflict and the loser retries and sees the winner. That makes the check exact. `relate serve` lets you explore the result in Neo4j Browser.

**Results.** 5 agents on 3 tasks: without Clobber, about two out of three updates were lost; shadow mode recorded every one with no false alarms; protect mode let none through. With 50 agents on 5 tasks, shadow mode recorded all 207 lost updates exactly and protect mode again let none through. Numbers vary by run.

**Challenges.** A check that runs before the write has a race: two agents both check, both pass, both write. Our earlier Rust layer (BAiD) had exactly that gap, letting 23 of 484 lost updates through. Owning the store in Relate let us move the check inside the transaction and close it.

**What's next.** A counter per entity to cut contention, an MCP server with `recall` and `remember` tools, and real LLM agents instead of simulated ones.

**Built with:** Rust, Relate, Cypher, Neo4j Browser, clap, vis-network.

**Tools and AI use.** Written with help from Claude Code (Anthropic) for code and docs; reviewed and run by us. The stale-write idea comes from our earlier open-source project BAiD (PR #15); everything in this repo is new.

## Video script (about 1 min 50 s)

| Time | Screen | Say |
| --- | --- | --- |
| 0:00 | Title card | "When AI agents share memory, they overwrite each other, and nobody notices. This is Clobber, on Relate." |
| 0:12 | `story --mode off` | "Three agents, one ticket. The coder read it, went off to think. The planner found the real cause. The coder comes back and writes over it. Nothing complains." |
| 0:35 | `story --mode shadow` | "Same story with Clobber. It knows what each agent read, so it flags the coder's write, names the fact it missed, and shows the reviewer's approval was built on it." |
| 0:58 | `story --mode protect` | "In protect mode the write is refused. The coder reads again, sees the planner's finding, and builds on it." |
| 1:12 | The Cypher check in the README | "The check is one Cypher pattern, in the same Relate transaction as the write. Concurrent writers conflict in Relate and retry, so nothing slips past." |
| 1:28 | Neo4j Browser, the STALE_OVER query (or `story-report.html`) | "Every stale write is in the graph: who wrote it, what they missed, what was built on it." |
| 1:40 | `demo` output, 5 agents | "At scale: shadow caught every lost update, protect let none through. Open source, Apache-2.0." |

Record with `PAUSE=1 scripts/demo.sh` so each step waits for Enter.
