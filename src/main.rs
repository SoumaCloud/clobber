//! `clobber`: run a team of agents on one Relate memory, then see who overwrote whom.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use clobber::{Mode, Team, Written};

#[derive(Parser)]
#[command(
    version,
    about = "Shared memory for AI agent teams on Relate that catches agents overwriting each other"
)]
struct Cli {
    /// The team memory: a `.rl` file, a directory, or `:memory:`.
    #[arg(long, global = true, default_value = "team.rl")]
    db: String,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum ModeArg {
    Off,
    Shadow,
    Protect,
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Off => Mode::Off,
            ModeArg::Shadow => Mode::Shadow,
            ModeArg::Protect => Mode::Protect,
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// A short scripted story: three agents on one ticket, one of them working from an old
    /// view. Use a fresh --db.
    Story {
        #[arg(long, value_enum, default_value_t = ModeArg::Shadow)]
        mode: ModeArg,
    },
    /// Simulate agents updating shared tasks; count lost updates and what Clobber saw.
    Demo {
        #[arg(long, default_value_t = 5)]
        agents: usize,
        /// Updates each agent makes.
        #[arg(long, default_value_t = 20)]
        rounds: usize,
        /// Shared tasks.
        #[arg(long, default_value_t = 3)]
        tasks: usize,
        /// Longest think time between reading and writing, in ms.
        #[arg(long, default_value_t = 30)]
        think_ms: u64,
        #[arg(long, value_enum, default_value_t = ModeArg::Shadow)]
        mode: ModeArg,
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },
    /// Read what an agent knows about an entity (and record that it read it).
    Recall {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        entity: String,
        #[arg(long, default_value_t = 5)]
        limit: i64,
    },
    /// Write a fact as an agent, checking for a teammate's unread change first.
    Remember {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        entity: String,
        #[arg(long)]
        text: String,
        #[arg(long, value_enum, default_value_t = ModeArg::Shadow)]
        mode: ModeArg,
    },
    /// Every stale write: who wrote on an outdated view, and whose change they missed.
    Conflicts,
    /// Facts built on a fact, directly or indirectly: what to re-check if it is wrong.
    Blast {
        #[arg(long)]
        fact: i64,
    },
    /// Write an HTML page with the graph (agents, facts, entities, stale writes).
    Report {
        #[arg(long, default_value = "clobber-report.html")]
        out: String,
    },
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n.max(1)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let team = Team::open(&cli.db)?;
    let mut c = team.connect()?;
    match cli.cmd {
        Cmd::Recall {
            agent,
            entity,
            limit,
        } => {
            for f in team.recall(&mut c, &agent, &entity, limit)? {
                println!("#{:<4} {:<10} {}", f.id, f.by, f.text);
            }
        }
        Cmd::Remember {
            agent,
            entity,
            text,
            mode,
        } => match team.remember(&mut c, &agent, &entity, &text, mode.into())? {
            Written::Applied { fact, missed } if missed.is_empty() => println!("stored #{fact}"),
            Written::Applied { fact, missed } => {
                println!("stored #{fact}, but you had not read:");
                for m in missed {
                    println!("  #{} by {}: {}", m.id, m.by, m.text);
                }
            }
            Written::Refused { missed } => {
                println!("refused: read these first, then retry:");
                for m in missed {
                    println!("  #{} by {}: {}", m.id, m.by, m.text);
                }
                std::process::exit(2);
            }
        },
        Cmd::Conflicts => {
            let all = team.conflicts(&mut c)?;
            if all.is_empty() {
                println!("no stale writes");
            }
            for x in all {
                println!(
                    "{} wrote #{} on {} without reading #{} by {}",
                    x.writer, x.fact, x.entity, x.missed, x.missed_by
                );
            }
        }
        Cmd::Blast { fact } => {
            let down = team.blast_radius(&mut c, fact)?;
            println!("{} facts built on #{fact}:", down.len());
            for f in down {
                println!("  #{:<4} {:<10} {}", f.id, f.by, f.text);
            }
        }
        Cmd::Report { out } => {
            std::fs::write(&out, report_html(&team.snapshot(&mut c)?))?;
            println!("wrote {out}");
        }
        Cmd::Demo {
            agents,
            rounds,
            tasks,
            think_ms,
            mode,
            seed,
        } => {
            demo(&team, agents, rounds, tasks, think_ms, mode.into(), seed)?;
        }
        Cmd::Story { mode } => story(&team, &cli.db, mode.into())?,
    }
    Ok(())
}

const TICKET: &str = "ticket-42";

fn step(n: u32, what: &str) {
    println!("\n{n}. {what}");
}

fn show(w: &Written) -> Option<i64> {
    match w {
        Written::Applied { fact, missed } if missed.is_empty() => {
            println!("   stored #{fact}");
            Some(*fact)
        }
        Written::Applied { fact, missed } => {
            println!("   stored #{fact}, but it was written on an old view. It never read:");
            for m in missed {
                println!("     #{} by {}: {}", m.id, m.by, m.text);
            }
            Some(*fact)
        }
        Written::Refused { missed } => {
            println!("   REFUSED, nothing stored. Read these first, then retry:");
            for m in missed {
                println!("     #{} by {}: {}", m.id, m.by, m.text);
            }
            None
        }
    }
}

/// Three agents on one ticket. The coder reads first, then works from that old view while
/// the planner records the real cause.
fn story(team: &Team, db: &str, mode: Mode) -> Result<(), Box<dyn std::error::Error>> {
    let mut c = team.connect()?;
    if team.snapshot(&mut c)?.facts.iter().any(|f| f.2 == TICKET) {
        println!("note: {TICKET} already has facts in {db}; use a fresh --db for a clean story");
    }
    println!(
        "Story: planner, coder and reviewer share one memory. {TICKET}: login fails on Safari."
    );
    println!("Mode: {mode:?}");

    step(
        1,
        "The coder reads the ticket (nothing yet) and goes off to investigate.",
    );
    team.recall(&mut c, "coder", TICKET, 5)?;

    step(
        2,
        "Meanwhile the planner reads it and records the root cause.",
    );
    team.recall(&mut c, "planner", TICKET, 5)?;
    show(&team.remember(
        &mut c,
        "planner",
        TICKET,
        "cause: Safari blocks the session cookie; fix the SameSite flag",
        mode,
    )?);

    step(
        3,
        "The coder comes back, still working from step 1, and writes its own conclusion.",
    );
    let coder = team.remember(
        &mut c,
        "coder",
        TICKET,
        "cause: CSS bug in the login form; rewriting the form",
        mode,
    )?;
    let wrong = match (show(&coder), &coder) {
        (Some(f), Written::Applied { missed, .. }) if !missed.is_empty() => Some(f),
        (Some(_), _) => None,
        (None, _) => {
            step(
                4,
                "The coder reads again, sees the planner's finding, and writes on top of it.",
            );
            team.recall(&mut c, "coder", TICKET, 5)?;
            show(&team.remember(
                &mut c,
                "coder",
                TICKET,
                "agree with planner: fixing the SameSite cookie flag",
                mode,
            )?);
            None
        }
    };

    let next = if matches!(coder, Written::Refused { .. }) {
        5
    } else {
        4
    };
    step(next, "The reviewer reads the latest note and approves it.");
    team.recall(&mut c, "reviewer", TICKET, 5)?;
    show(&team.remember(
        &mut c,
        "reviewer",
        TICKET,
        "approved: ship the coder's fix",
        mode,
    )?);

    println!("\nWhat Clobber knows now:");
    let conflicts = team.conflicts(&mut c)?;
    if conflicts.is_empty() {
        println!("   no stale writes recorded");
    }
    for x in &conflicts {
        println!(
            "   stale write: {} wrote #{} on {} without reading #{} by {}",
            x.writer, x.fact, x.entity, x.missed, x.missed_by
        );
    }
    if let Some(f) = wrong {
        for d in team.blast_radius(&mut c, f)? {
            println!(
                "   built on that stale write: #{} by {}: {}",
                d.id, d.by, d.text
            );
        }
    }
    if mode == Mode::Off {
        println!("   (mode off: nothing was checked, so the coder silently overwrote the planner)");
    }
    println!("\nNext: clobber --db {db} report   (the graph, stale writes in red)");
    Ok(())
}

#[derive(Default)]
struct Tally {
    applied: usize,
    lost: usize,
    reported: usize,
    caught: usize,
    missed: usize,
    extra: usize,
    refused: usize,
    gave_up: usize,
    write_ms: Vec<f64>,
}

fn demo(
    team: &Team,
    agents: usize,
    rounds: usize,
    tasks: usize,
    think_ms: u64,
    mode: Mode,
    seed: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let run = format!(
        "run{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
            % 100_000
    );
    let names: Vec<String> = (1..=tasks).map(|i| format!("{run}-task-{i}")).collect();
    let mut c = team.connect()?;
    for n in &names {
        team.remember(&mut c, "seed", n, "created", Mode::Off)?;
    }
    // Ground truth, independent of the graph: how many writes each task has had.
    let truth: Arc<Mutex<HashMap<String, u64>>> =
        Arc::new(Mutex::new(names.iter().map(|n| (n.clone(), 0)).collect()));
    let tally = Arc::new(Mutex::new(Tally::default()));
    println!(
        "Clobber demo: {agents} agents x {rounds} updates on {tasks} shared tasks, mode {mode:?}"
    );
    let started = Instant::now();
    let handles: Vec<_> = (0..agents)
        .map(|a| {
            let (team, names, truth, tally) = (
                team.clone(),
                names.clone(),
                Arc::clone(&truth),
                Arc::clone(&tally),
            );
            std::thread::spawn(move || -> clobber::Result<()> {
                let agent = format!("agent-{}", a + 1);
                let mut c = team.connect()?;
                let mut rng = Rng(seed.wrapping_add(a as u64 * 7919));
                for _ in 0..rounds {
                    let task = names[rng.below(names.len() as u64) as usize].clone();
                    let mut tries = 0;
                    loop {
                        tries += 1;
                        team.recall(&mut c, &agent, &task, 3)?;
                        let seen = truth.lock().unwrap()[&task];
                        std::thread::sleep(Duration::from_millis(1 + rng.below(think_ms.max(1))));
                        let t0 = Instant::now();
                        let w = team.remember(
                            &mut c,
                            &agent,
                            &task,
                            &format!("{agent} update {}", seen + 1),
                            mode,
                        )?;
                        let ms = t0.elapsed().as_secs_f64() * 1000.0;
                        let mut tl = tally.lock().unwrap();
                        match w {
                            Written::Applied { missed, .. } => {
                                let lost = {
                                    let mut tr = truth.lock().unwrap();
                                    let v = tr.get_mut(&task).unwrap();
                                    let lost = *v > seen;
                                    *v += 1;
                                    lost
                                };
                                let reported = !missed.is_empty();
                                tl.applied += 1;
                                tl.write_ms.push(ms);
                                tl.lost += usize::from(lost);
                                tl.reported += usize::from(reported);
                                tl.caught += usize::from(lost && reported);
                                tl.missed += usize::from(lost && !reported);
                                tl.extra += usize::from(reported && !lost);
                                break;
                            }
                            Written::Refused { .. } => {
                                tl.refused += 1;
                                if tries >= 10 {
                                    tl.gave_up += 1;
                                    break;
                                }
                            }
                        }
                    }
                }
                Ok(())
            })
        })
        .collect();
    for h in handles {
        h.join().expect("agent thread")?;
    }
    let mut tl = std::mem::take(&mut *tally.lock().unwrap());
    tl.write_ms.sort_by(f64::total_cmp);
    let pct = |p: f64| {
        tl.write_ms
            .get(((tl.write_ms.len() as f64 - 1.0) * p).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    println!();
    println!("  writes applied ............ {}", tl.applied);
    println!(
        "  updates lost .............. {} (written on a view older than a teammate's change)",
        tl.lost
    );
    match mode {
        Mode::Off => println!("  Clobber ................... off"),
        Mode::Shadow => {
            println!("  stale writes recorded ..... {}", tl.reported);
            println!("    lost and recorded ....... {}", tl.caught);
            println!("    lost, not recorded ...... {}", tl.missed);
            println!("    recorded, not lost ...... {}", tl.extra);
        }
        Mode::Protect => {
            println!(
                "  refused ................... {} (the agent read again and retried)",
                tl.refused
            );
            println!("  gave up after 10 tries .... {}", tl.gave_up);
        }
    }
    println!(
        "  write latency ............. p50 {:.2} ms, p99 {:.2} ms",
        pct(0.5),
        pct(0.99)
    );
    println!(
        "  wall time ................. {:.2} s",
        started.elapsed().as_secs_f64()
    );
    println!("\nNext: `clobber conflicts`, `clobber blast --fact <id>`, `clobber report`");
    Ok(())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn report_html(snap: &clobber::Snapshot) -> String {
    let stale: std::collections::HashSet<i64> = snap.stale_over.iter().map(|(f, _)| *f).collect();
    let mut nodes = String::new();
    let mut edges = String::new();
    let mut seen_agents = std::collections::HashSet::new();
    let mut seen_entities = std::collections::HashSet::new();
    for (id, by, entity, txt) in &snap.facts {
        if seen_agents.insert(by.clone()) {
            let _ = write!(
                nodes,
                r#"{{id:"a:{0}",label:"{0}",group:"agent"}},"#,
                esc(by)
            );
        }
        if seen_entities.insert(entity.clone()) {
            let _ = write!(
                nodes,
                r#"{{id:"e:{0}",label:"{0}",group:"entity"}},"#,
                esc(entity)
            );
        }
        let group = if stale.contains(id) { "stale" } else { "fact" };
        let _ = write!(
            nodes,
            r##"{{id:"f:{id}",label:"#{id}",title:"{} by {}",group:"{group}"}},"##,
            esc(txt),
            esc(by)
        );
        let _ = write!(
            edges,
            r##"{{from:"a:{}",to:"f:{id}",label:"WROTE",color:{{color:"#8a8f98"}}}},"##,
            esc(by)
        );
        let _ = write!(
            edges,
            r##"{{from:"f:{id}",to:"e:{}",label:"ABOUT",dashes:true,color:{{color:"#b9bcc2"}}}},"##,
            esc(entity)
        );
    }
    for (f, p) in &snap.built_on {
        let _ = write!(
            edges,
            r##"{{from:"f:{f}",to:"f:{p}",label:"BUILT_ON",color:{{color:"#3db47a"}}}},"##
        );
    }
    for (f, x) in &snap.stale_over {
        let _ = write!(
            edges,
            r##"{{from:"f:{f}",to:"f:{x}",label:"STALE_OVER",width:3,color:{{color:"#e0484f"}}}},"##
        );
    }
    format!(
        r##"<!doctype html><html><head><meta charset="utf-8"><title>Clobber report</title>
<script src="https://unpkg.com/vis-network@9.1.9/standalone/umd/vis-network.min.js"></script>
<style>body{{margin:0;font:14px system-ui,sans-serif;background:#0e1012;color:#f3e8d6}}header{{padding:14px 18px}}#g{{height:calc(100vh - 70px)}}b{{color:#e0484f}}</style></head>
<body><header><strong>Clobber report</strong> · {} facts · <b>{} stale writes</b> (red edges: a fact written without reading the newer fact it points to) · green: the version it was built on</header>
<div id="g"></div><script>
new vis.Network(document.getElementById("g"),{{nodes:new vis.DataSet([{nodes}]),edges:new vis.DataSet([{edges}])}},
{{edges:{{arrows:"to",font:{{size:9,color:"#8a8f98",strokeWidth:0}}}},physics:{{stabilization:true}},
groups:{{agent:{{shape:"dot",size:18,color:"#f2a541",font:{{color:"#f3e8d6"}}}},entity:{{shape:"box",color:"#3a4f9a",font:{{color:"#fff"}}}},
fact:{{shape:"dot",size:7,color:"#3db47a",font:{{color:"#cfcac0",size:10}}}},stale:{{shape:"dot",size:11,color:"#e0484f",font:{{color:"#f3e8d6",size:11}}}}}}}});
</script></body></html>"##,
        snap.facts.len(),
        snap.stale_over.len()
    )
}
