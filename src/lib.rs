//! Clobber: shared memory for a team of AI agents, on Relate, that catches agents silently
//! overwriting each other.
//!
//! Every memory is a graph in Relate:
//!
//! ```text
//! (:Agent)-[:WROTE]->(:Fact {id, text})-[:ABOUT]->(:Entity)
//! (:Agent)-[:SAW {seq}]->(:Entity)          newest write number the agent has read
//! (:Fact)-[:BUILT_ON]->(:Fact)              the version the writer had read
//! (:Fact)-[:STALE_OVER]->(:Fact)            a teammate's newer fact the writer had not read
//! ```
//!
//! A write is **stale** when the entity has a fact by another agent that is newer than what
//! the writer last read. The check is a Cypher pattern over those relationships, and it runs
//! in the same Relate transaction as the write. Writers bump one shared counter, so two
//! concurrent writes conflict and one retries, seeing the other: the check has no race.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate::{Connection, Database, Error, Value};

pub use relate::Result;

/// What to do with a stale write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Do not check.
    Off,
    /// Apply it, and record which newer facts it missed.
    Shadow,
    /// Refuse it. The agent reads again and retries.
    Protect,
}

/// A fact as an agent reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    /// Write number: facts are numbered in commit order.
    pub id: i64,
    /// The agent that wrote it.
    pub by: String,
    /// The text.
    pub text: String,
}

/// The result of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// Stored. `missed` lists teammates' newer facts the writer had not read (empty if the
    /// write was on the latest version, or in `Off` mode).
    Applied {
        /// The new fact's id.
        fact: i64,
        /// Newer facts by others that the writer had not read.
        missed: Vec<Fact>,
    },
    /// Refused in `Protect` mode; nothing was stored.
    Refused {
        /// Newer facts by others that the writer had not read.
        missed: Vec<Fact>,
    },
}

/// One stale write, for reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The agent that wrote on an outdated view.
    pub writer: String,
    /// Its fact.
    pub fact: i64,
    /// The entity.
    pub entity: String,
    /// The newer fact it had not read.
    pub missed: i64,
    /// Who wrote that.
    pub missed_by: String,
}

/// A shared team memory in one Relate database.
#[derive(Clone)]
pub struct Team {
    db: Arc<Database>,
}

fn params(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn s(v: &str) -> Value {
    Value::String(v.into())
}

fn int(row: &[Value], i: usize) -> i64 {
    row.get(i).and_then(Value::as_int).unwrap_or(0)
}

fn text(row: &[Value], i: usize) -> String {
    row.get(i)
        .and_then(Value::as_string)
        .unwrap_or_default()
        .to_owned()
}

/// Runs `f` inside a transaction, retrying on a write-write conflict.
fn transact<T>(
    conn: &mut Connection,
    mut f: impl FnMut(&mut Connection) -> Result<T>,
) -> Result<T> {
    loop {
        conn.begin()?;
        let out = f(conn).and_then(|v| conn.commit().map(|_| v));
        match out {
            Ok(v) => return Ok(v),
            Err(Error::Conflict) => {
                let _ = conn.rollback();
                std::thread::yield_now();
            }
            Err(e) => {
                let _ = conn.rollback();
                return Err(e);
            }
        }
    }
}

impl Team {
    /// Opens (or creates) the team memory: `":memory:"`, a directory, or a `.rl` file.
    pub fn open(path: &str) -> Result<Self> {
        let db = Database::open(path)?;
        let team = Team { db: Arc::new(db) };
        let mut c = team.connect()?;
        for ddl in [
            "CREATE INDEX IF NOT EXISTS FOR (n:Fact) ON (n.id)",
            "CREATE INDEX IF NOT EXISTS FOR (n:Entity) ON (n.id)",
            "CREATE INDEX IF NOT EXISTS FOR (n:Agent) ON (n.name)",
        ] {
            // Indexes only speed things up; an engine without this syntax still works.
            let _ = c.query(ddl);
        }
        c.query("MERGE (c:Clock {name: 'seq'}) ON CREATE SET c.value = 0")?;
        Ok(team)
    }

    /// A connection for one agent or thread.
    pub fn connect(&self) -> Result<Connection> {
        self.db.connect()
    }

    /// What `agent` knows about `entity`: the newest `limit` facts, newest first. Records
    /// that the agent has now read everything up to the current write number.
    pub fn recall(
        &self,
        conn: &mut Connection,
        agent: &str,
        entity: &str,
        limit: i64,
    ) -> Result<Vec<Fact>> {
        transact(conn, |c| {
            c.query_with_params(
                "MATCH (k:Clock {name: 'seq'}) \
                 MERGE (a:Agent {name: $agent}) \
                 MERGE (e:Entity {id: $entity}) \
                 MERGE (a)-[s:SAW]->(e) \
                 SET s.seq = k.value",
                params(&[("agent", s(agent)), ("entity", s(entity))]),
            )?;
            let r = c.query_with_params(
                "MATCH (w:Agent)-[:WROTE]->(f:Fact)-[:ABOUT]->(:Entity {id: $entity}) \
                 RETURN f.id, w.name, f.text ORDER BY f.id DESC LIMIT $limit",
                params(&[("entity", s(entity)), ("limit", Value::Int(limit))]),
            )?;
            Ok(r.rows
                .iter()
                .map(|row| Fact {
                    id: int(row, 0),
                    by: text(row, 1),
                    text: text(row, 2),
                })
                .collect())
        })
    }

    /// Writes a fact by `agent` about `entity`, checking first whether a teammate changed the
    /// entity after this agent last read it.
    pub fn remember(
        &self,
        conn: &mut Connection,
        agent: &str,
        entity: &str,
        fact_text: &str,
        mode: Mode,
    ) -> Result<Written> {
        transact(conn, |c| {
            let who = params(&[("agent", s(agent)), ("entity", s(entity))]);
            let missed: Vec<Fact> = if mode == Mode::Off {
                Vec::new()
            } else {
                c.query_with_params(
                    "MATCH (a:Agent {name: $agent})-[s:SAW]->(e:Entity {id: $entity}) \
                     MATCH (b:Agent)-[:WROTE]->(f:Fact)-[:ABOUT]->(e) \
                     WHERE f.id > s.seq AND b.name <> $agent \
                     RETURN f.id, b.name, f.text ORDER BY f.id",
                    who.clone(),
                )?
                .rows
                .iter()
                .map(|row| Fact {
                    id: int(row, 0),
                    by: text(row, 1),
                    text: text(row, 2),
                })
                .collect()
            };
            if mode == Mode::Protect && !missed.is_empty() {
                // Nothing written yet; the commit is empty.
                return Ok(Written::Refused { missed });
            }
            // The version this agent had read, for lineage.
            let built_on = c
                .query_with_params(
                    "MATCH (a:Agent {name: $agent})-[s:SAW]->(e:Entity {id: $entity})<-[:ABOUT]-(p:Fact) \
                     WHERE p.id <= s.seq RETURN p.id ORDER BY p.id DESC LIMIT 1",
                    who.clone(),
                )?
                .rows
                .first()
                .map(|row| int(row, 0));
            // Bumping the shared counter makes concurrent writers conflict, so one retries
            // and sees the other's fact.
            let id = c
                .query_with_params(
                    "MATCH (k:Clock {name: 'seq'}) SET k.value = k.value + 1 \
                     WITH k \
                     MERGE (a:Agent {name: $agent}) \
                     MERGE (e:Entity {id: $entity}) \
                     CREATE (a)-[:WROTE]->(f:Fact {id: k.value, text: $text})-[:ABOUT]->(e) \
                     MERGE (a)-[s:SAW]->(e) SET s.seq = k.value \
                     RETURN f.id",
                    params(&[
                        ("agent", s(agent)),
                        ("entity", s(entity)),
                        ("text", s(fact_text)),
                    ]),
                )?
                .rows
                .first()
                .map(|row| int(row, 0))
                .unwrap_or(0);
            if let Some(prev) = built_on {
                c.query_with_params(
                    "MATCH (f:Fact {id: $id}), (p:Fact {id: $prev}) CREATE (f)-[:BUILT_ON]->(p)",
                    params(&[("id", Value::Int(id)), ("prev", Value::Int(prev))]),
                )?;
            }
            for m in &missed {
                c.query_with_params(
                    "MATCH (f:Fact {id: $id}), (x:Fact {id: $missed}) CREATE (f)-[:STALE_OVER]->(x)",
                    params(&[("id", Value::Int(id)), ("missed", Value::Int(m.id))]),
                )?;
            }
            Ok(Written::Applied {
                fact: id,
                missed: missed.clone(),
            })
        })
    }

    /// Every stale write recorded, in write order.
    pub fn conflicts(&self, conn: &mut Connection) -> Result<Vec<Conflict>> {
        let r = conn.query(
            "MATCH (a:Agent)-[:WROTE]->(f:Fact)-[:STALE_OVER]->(x:Fact)<-[:WROTE]-(b:Agent), \
                   (f)-[:ABOUT]->(e:Entity) \
             RETURN a.name, f.id, e.id, x.id, b.name ORDER BY f.id, x.id",
        )?;
        Ok(r.rows
            .iter()
            .map(|row| Conflict {
                writer: text(row, 0),
                fact: int(row, 1),
                entity: text(row, 2),
                missed: int(row, 3),
                missed_by: text(row, 4),
            })
            .collect())
    }

    /// Facts built, directly or through other facts, on `fact`: what to re-check if `fact`
    /// turns out to be wrong.
    pub fn blast_radius(&self, conn: &mut Connection, fact: i64) -> Result<Vec<Fact>> {
        let r = conn.query_with_params(
            "MATCH (:Fact {id: $id})<-[:BUILT_ON*1..]-(d:Fact)<-[:WROTE]-(w:Agent) \
             RETURN DISTINCT d.id, w.name, d.text ORDER BY d.id",
            params(&[("id", Value::Int(fact))]),
        )?;
        Ok(r.rows
            .iter()
            .map(|row| Fact {
                id: int(row, 0),
                by: text(row, 1),
                text: text(row, 2),
            })
            .collect())
    }

    /// The whole graph, for the HTML report: (agents, entities, facts with writer and
    /// entity, built_on edges, stale_over edges).
    pub fn snapshot(&self, conn: &mut Connection) -> Result<Snapshot> {
        let facts = conn.query(
            "MATCH (w:Agent)-[:WROTE]->(f:Fact)-[:ABOUT]->(e:Entity) RETURN f.id, w.name, e.id, f.text ORDER BY f.id",
        )?;
        let built = conn.query("MATCH (f:Fact)-[:BUILT_ON]->(p:Fact) RETURN f.id, p.id")?;
        let stale = conn.query("MATCH (f:Fact)-[:STALE_OVER]->(x:Fact) RETURN f.id, x.id")?;
        Ok(Snapshot {
            facts: facts
                .rows
                .iter()
                .map(|r| (int(r, 0), text(r, 1), text(r, 2), text(r, 3)))
                .collect(),
            built_on: built.rows.iter().map(|r| (int(r, 0), int(r, 1))).collect(),
            stale_over: stale.rows.iter().map(|r| (int(r, 0), int(r, 1))).collect(),
        })
    }
}

/// The graph as plain data.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// (id, writer, entity, text)
    pub facts: Vec<(i64, String, String, String)>,
    /// (fact, the fact it was built on)
    pub built_on: Vec<(i64, i64)>,
    /// (fact, a newer fact it missed)
    pub stale_over: Vec<(i64, i64)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_after_an_unread_change_is_stale_and_linked() {
        let t = Team::open(":memory:").unwrap();
        let mut c = t.connect().unwrap();
        t.recall(&mut c, "planner", "ticket", 10).unwrap();
        t.recall(&mut c, "coder", "ticket", 10).unwrap();
        let first = t
            .remember(&mut c, "planner", "ticket", "cause: cookie", Mode::Shadow)
            .unwrap();
        let Written::Applied { fact: f1, missed } = first else {
            panic!()
        };
        assert!(missed.is_empty());
        let second = t
            .remember(&mut c, "coder", "ticket", "cause: css", Mode::Shadow)
            .unwrap();
        let Written::Applied { fact: f2, missed } = second else {
            panic!()
        };
        assert_eq!(missed.len(), 1);
        assert_eq!(missed[0].id, f1);
        assert_eq!(missed[0].by, "planner");
        let conflicts = t.conflicts(&mut c).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!((conflicts[0].fact, conflicts[0].missed), (f2, f1));
    }

    #[test]
    fn protect_refuses_until_the_agent_reads_again() {
        let t = Team::open(":memory:").unwrap();
        let mut c = t.connect().unwrap();
        t.recall(&mut c, "coder", "ticket", 10).unwrap();
        t.remember(&mut c, "planner", "ticket", "owner: planner", Mode::Protect)
            .unwrap();
        let refused = t
            .remember(&mut c, "coder", "ticket", "owner: coder", Mode::Protect)
            .unwrap();
        assert!(matches!(refused, Written::Refused { ref missed } if missed.len() == 1));
        assert_eq!(
            t.recall(&mut c, "reviewer", "ticket", 10).unwrap().len(),
            1,
            "nothing stored"
        );
        let seen = t.recall(&mut c, "coder", "ticket", 10).unwrap();
        assert_eq!(seen[0].text, "owner: planner");
        let ok = t
            .remember(&mut c, "coder", "ticket", "owner: coder", Mode::Protect)
            .unwrap();
        assert!(matches!(ok, Written::Applied { ref missed, .. } if missed.is_empty()));
    }

    #[test]
    fn own_writes_are_not_stale_and_lineage_is_kept() {
        let t = Team::open(":memory:").unwrap();
        let mut c = t.connect().unwrap();
        t.recall(&mut c, "coder", "x", 10).unwrap();
        let Written::Applied { fact: a, .. } = t
            .remember(&mut c, "coder", "x", "step 1", Mode::Shadow)
            .unwrap()
        else {
            panic!()
        };
        let Written::Applied { fact: b, missed } = t
            .remember(&mut c, "coder", "x", "step 2", Mode::Shadow)
            .unwrap()
        else {
            panic!()
        };
        assert!(missed.is_empty());
        t.recall(&mut c, "reviewer", "x", 10).unwrap();
        let Written::Applied { fact: r, .. } = t
            .remember(&mut c, "reviewer", "x", "looks good", Mode::Shadow)
            .unwrap()
        else {
            panic!()
        };
        let downstream: Vec<i64> = t
            .blast_radius(&mut c, a)
            .unwrap()
            .iter()
            .map(|f| f.id)
            .collect();
        assert_eq!(downstream, vec![b, r]);
    }

    #[test]
    fn concurrent_writers_never_slip_past_protect() {
        let t = Team::open(":memory:").unwrap();
        let mut setup = t.connect().unwrap();
        t.remember(&mut setup, "seed", "x", "v0", Mode::Off)
            .unwrap();
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let t = t.clone();
                std::thread::spawn(move || {
                    let mut c = t.connect().unwrap();
                    let agent = format!("a{i}");
                    let mut applied = 0;
                    for _ in 0..20 {
                        loop {
                            t.recall(&mut c, &agent, "x", 1).unwrap();
                            match t
                                .remember(&mut c, &agent, "x", "next", Mode::Protect)
                                .unwrap()
                            {
                                Written::Applied { missed, .. } => {
                                    assert!(missed.is_empty());
                                    applied += 1;
                                    break;
                                }
                                Written::Refused { .. } => continue,
                            }
                        }
                    }
                    applied
                })
            })
            .collect();
        let total: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total, 160);
        assert!(t.conflicts(&mut setup).unwrap().is_empty());
    }
}
