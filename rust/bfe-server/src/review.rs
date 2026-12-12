//! Private reports for the operator of this battle. Clients select an opaque
//! connection number, never a name, player key, address or recycled body slot.
use crate::{
    game_session::decision_summary,
    players::{self, Battle, Event},
    udp_server::{ConnectedPeer, UdpGameServer},
};
use bfe_sim::players::fair_play::Decisions;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(1);
const INTERVAL: u32 = 60;
const HISTORY: usize = 31;
const KEEP: u32 = 30 * 86400;
const LIMIT: u32 = 2000;

#[derive(Clone, Copy)]
struct Sample {
    tick: u32,
    decisions: Decisions,
    rtt: Option<f64>,
    dropped: u32,
}

pub(crate) struct Review {
    code: u32,
    joined: f64,
    list_at: f64,
    report_at: f64,
    next_tick: u32,
    follow_up: Option<u32>,
    samples: VecDeque<Sample>,
}

impl Review {
    pub(crate) fn new(joined: f64) -> Self {
        Self {
            code: NEXT.fetch_add(1, Ordering::Relaxed),
            joined,
            list_at: 0.,
            report_at: 0.,
            next_tick: 0,
            follow_up: None,
            samples: VecDeque::with_capacity(HISTORY),
        }
    }

    fn history(&self, after: Option<u32>) -> Value {
        Value::Array(
            self.samples
                .iter()
                .filter(|s| after.is_none_or(|at| s.tick > at))
                .map(|s| {
                    let mut row = decision_summary(s.decisions);
                    row["tick"] = json!(s.tick);
                    row["rttMs"] = json!(s.rtt);
                    row["droppedControls"] = json!(s.dropped);
                    row
                })
                .collect(),
        )
    }
}

struct Departed {
    left: f64,
    id: String,
    name: String,
    review: Review,
}

/// One extra minute for someone reporting a participant who just left.
/// Only retain the connection number, identity, display name and counters.
#[derive(Default)]
pub(crate) struct Recent(VecDeque<Departed>);

impl Recent {
    pub(crate) fn remember(&mut self, peer: ConnectedPeer, now: f64) {
        if !players::reports_ready()
            || !peer.session.started
            || peer.watching
            || peer.sitting_out.is_some()
        {
            return;
        }
        if self.0.len() >= 64 {
            self.0.pop_front();
        }
        self.0.push_back(Departed {
            left: now,
            id: peer.session.id,
            name: players::clean(&peer.peer.name, 24),
            review: peer.session.review,
        });
    }

    fn expire(&mut self, now: f64) {
        while self.0.front().is_some_and(|p| now - p.left >= 60_000.) {
            self.0.pop_front();
        }
    }

    fn known<'a>(&'a self, reporter: &'a str, joined: f64) -> impl Iterator<Item = &'a Departed> {
        self.0
            .iter()
            .rev()
            .filter(move |p| p.left >= joined && p.id != reporter)
    }
}

/// Fixed storage per connection. Only a report causes serialization or disk work.
pub(crate) fn sample(server: &mut UdpGameServer, tick: u32, battle: &Battle) {
    server.recent.expire(server.now_ms());
    for (key, peer) in &mut server.peers {
        let s = &mut peer.session;
        let Some(decisions) = s.decisions else {
            continue;
        };
        let r = &mut s.review;
        if tick < r.next_tick {
            continue;
        }
        r.next_tick = tick.saturating_add(INTERVAL);
        if r.samples.len() == HISTORY {
            r.samples.pop_front();
        }
        r.samples.push_back(Sample {
            tick,
            decisions,
            rtt: peer.peer.last_rtt,
            dropped: s.dropped_controls,
        });
        if let Some(at) = r
            .follow_up
            .filter(|at| tick.saturating_sub(*at) >= INTERVAL * 10)
        {
            r.follow_up = None;
            players::note(Event::Review(Update::After {
                battle: battle.token.clone(),
                target: key.clone(),
                connection: r.code,
                tick,
                samples: r.history(Some(at)),
            }));
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Report {
        battle: Battle,
        reporter: String,
        target: String,
        connection: u32,
        tick: u32,
        reason: String,
        samples: Value,
        replay: Option<String>,
    },
    After {
        battle: String,
        target: String,
        connection: u32,
        tick: u32,
        samples: Value,
    },
}

fn private(server: &mut UdpGameServer, id: &str, text: &str) {
    server.send_events(
        id,
        &json!({"type":"chat","sender":"Server","text":text,"team":false,"admin":true}),
    );
}

/// Reserve this namespace even for legacy senders. No error path broadcasts the command.
pub(crate) fn command(
    server: &mut UdpGameServer,
    battle: &Battle,
    tick: u32,
    now: f64,
    reporter: &str,
    text: &str,
    replay: Option<&str>,
) -> bool {
    let mut args = text.split_whitespace();
    if !args
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("/report"))
    {
        return false;
    }
    let Some(peer) = server.peers.get_mut(reporter) else {
        return true;
    };
    if !peer.session.started || peer.sitting_out.is_some() || peer.watching {
        return true;
    }
    let r = &mut peer.session.review;
    let joined = r.joined;
    server.recent.expire(now);
    let arg = args.next();
    if arg.is_none() || arg == Some("list") {
        if now < r.list_at {
            return true;
        }
        r.list_at = now + 2000.;
        let page = args
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 64);
        let mut names: Vec<_> = server
            .peers
            .iter()
            .filter(|(id, p)| {
                *id != reporter && !p.watching && p.sitting_out.is_none() && p.session.started
            })
            .map(|(_, p)| (p.session.review.code, players::clean(&p.peer.name, 24)))
            .collect();
        names.sort_unstable();
        names.extend(
            server
                .recent
                .known(reporter, joined)
                .map(|p| (p.review.code, format!("{} (left)", p.name))),
        );
        let pages = names.len().div_ceil(5).max(1);
        let page = page.min(pages);
        private(server, reporter, &format!("Players {page}/{pages}. /report list PAGE or /report NUMBER aim|vision|abuse|other"));
        for (number, name) in names.iter().skip((page - 1) * 5).take(5) {
            private(server, reporter, &format!("{number}  {name}"));
        }
        return true;
    }
    let code = arg.and_then(|a| a.parse::<u32>().ok());
    let reason = args.next().unwrap_or("");
    if !matches!(reason, "aim" | "vision" | "abuse" | "other")
        || args.next().is_some()
        || code.is_none()
    {
        private(
            server,
            reporter,
            "Use /report to list players. Then /report NUMBER aim|vision|abuse|other",
        );
        return true;
    }
    if now < r.report_at {
        private(
            server,
            reporter,
            "Please wait before sending another report.",
        );
        return true;
    }
    r.report_at = now + 30_000.;
    let active = server.peers.iter_mut().find(|(id, p)| {
        *id != reporter
            && Some(p.session.review.code) == code
            && p.session.started
            && !p.watching
            && p.sitting_out.is_none()
    });
    let (id, review, follow_up) = if let Some((id, target)) = active {
        let r = &mut target.session.review;
        (id, r, true)
    } else if let Some(target) = server
        .recent
        .0
        .iter_mut()
        .find(|p| p.left >= joined && p.id != reporter && Some(p.review.code) == code)
    {
        (&target.id, &mut target.review, false)
    } else {
        private(
            server,
            reporter,
            "No matching player. Refresh the list with /report.",
        );
        return true;
    };
    let update = Update::Report {
        battle: battle.clone(),
        reporter: reporter.to_owned(),
        target: id.clone(),
        connection: review.code,
        tick,
        reason: reason.into(),
        samples: review.history(None),
        replay: replay.map(str::to_owned),
    };
    let queued = players::try_note(Event::Review(update));
    if queued && follow_up {
        review.follow_up.get_or_insert(tick);
    }
    private(
        server,
        reporter,
        if queued {
            "Report queued privately for this server's operator."
        } else {
            "Reports are unavailable on this server right now."
        },
    );
    true
}

pub(crate) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS reports(
        number INTEGER PRIMARY KEY AUTOINCREMENT, created INTEGER NOT NULL, battle TEXT NOT NULL,
        game TEXT NOT NULL, map TEXT NOT NULL, reporter TEXT NOT NULL, target TEXT NOT NULL,
        connection INTEGER NOT NULL, tick INTEGER NOT NULL, reason TEXT NOT NULL, samples TEXT NOT NULL,
        followup TEXT, replay TEXT, decision TEXT, UNIQUE(battle,reporter,target));
        CREATE INDEX IF NOT EXISTS report_date ON reports(created);")
}

pub(crate) fn check_writer(db: &Connection) -> rusqlite::Result<()> {
    db.prepare(INSERT_REPORT)?;
    db.prepare("SELECT number, followup, decision FROM reports LIMIT 0")?;
    Ok(())
}

const INSERT_REPORT: &str = "INSERT INTO reports(created,battle,game,map,reporter,target,connection,tick,reason,samples,replay)
    VALUES(?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(battle,reporter,target) DO NOTHING";

pub(crate) fn prune(db: &Connection, now: u32) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM reports WHERE created < ?1 OR number <=
        (SELECT number FROM reports ORDER BY number DESC LIMIT 1 OFFSET ?2)",
        params![now.saturating_sub(KEEP), LIMIT],
    )?;
    Ok(())
}

pub(crate) fn write(db: &Connection, event: Update, now: u32) -> rusqlite::Result<()> {
    match event {
        Update::Report {
            battle,
            reporter,
            target,
            connection,
            tick,
            reason,
            samples,
            replay,
        } => {
            db.execute(
                INSERT_REPORT,
                params![
                    now,
                    battle.token,
                    battle.game,
                    battle.map,
                    reporter,
                    target,
                    connection,
                    tick,
                    reason,
                    samples.to_string(),
                    replay
                ],
            )?;
            prune(db, now)?;
        }
        Update::After {
            battle,
            target,
            connection,
            tick,
            samples,
        } => {
            db.execute("UPDATE reports SET followup=? WHERE battle=? AND target=? AND connection=? AND tick BETWEEN ? AND ? AND followup IS NULL",
                params![samples.to_string(), battle,target,connection,tick.saturating_sub(11*INTERVAL),tick])?;
        }
    }
    Ok(())
}

pub(crate) fn list(db: &Connection, number: Option<u32>) -> rusqlite::Result<Value> {
    let mut query = db.prepare("SELECT number,created,battle,game,map,reporter,target,tick,reason,samples,followup,replay,decision
        FROM reports WHERE (?1 IS NULL AND decision IS NULL) OR number=?1 ORDER BY number DESC LIMIT 50")?;
    let rows = query.query_map([number],|row| {
        let mut item = json!({"number":row.get::<_,u32>(0)?, "created":row.get::<_,u32>(1)?,
            "battle":row.get::<_,String>(2)?, "game":row.get::<_,String>(3)?, "map":row.get::<_,String>(4)?,
            "reporter":row.get::<_,String>(5)?, "target":row.get::<_,String>(6)?, "tick":row.get::<_,u32>(7)?,
            "reason":row.get::<_,String>(8)?, "replay":row.get::<_,Option<String>>(11)?, "decision":row.get::<_,Option<String>>(12)?});
        if number.is_some() {
            for (which,i) in [("before",9),("after",10)] {
                item[which] = row.get::<_,Option<String>>(i)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
            }
        }
        Ok(item)
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"ok":true, "reports":rows}))
}

pub(crate) fn resolve(db: &Connection, number: u32, decision: &str) -> Result<Value, String> {
    if !matches!(decision, "dismissed" | "reviewed" | "inconclusive") {
        return Err("invalid report decision".into());
    }
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    let changed = tx
        .execute(
            "UPDATE reports SET decision=? WHERE number=? AND decision IS NULL",
            params![decision, number],
        )
        .map_err(|e| e.to_string())?;
    if changed != 1 {
        return Err("no such open report".into());
    }
    tx.execute("INSERT INTO audit(time,action,id,reason) SELECT unixepoch()*1000,'resolve-report',target,? FROM reports WHERE number=?",
        params![format!("{number} {decision}"),number]).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_connections_expire_and_require_overlap() {
        let mut recent = Recent::default();
        recent.0.push_back(Departed {
            left: 100.,
            id: "target".into(),
            name: "Rook".into(),
            review: Review::new(0.),
        });
        assert_eq!(recent.known("target", 1.).count(), 0);
        assert_eq!(recent.known("late", 101.).count(), 0);
        recent.expire(60_099.);
        assert_eq!(recent.known("witness", 99.).count(), 1);
        recent.expire(60_100.);
        assert_eq!(recent.known("witness", 99.).count(), 0);
    }

    #[test]
    fn private_evidence_deduplicates_expires_and_requires_a_human_decision() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE audit(time INTEGER, action TEXT, id TEXT, reason TEXT);")
            .unwrap();
        migrate(&db).unwrap();
        let start = 1_800_000_000;
        let item = Update::Report {
            battle: Battle::of_query("?map=yard&match=one"),
            reporter: "a".repeat(64),
            target: "b".repeat(64),
            connection: 17,
            tick: 123,
            reason: "aim".into(),
            samples: json!([{"tick":120}]),
            replay: Some("example.bfereplay".into()),
        };
        write(&db, item.clone(), start).unwrap();
        write(&db, item, start + 1).unwrap();
        let open = list(&db, None).unwrap();
        assert_eq!(open["reports"].as_array().unwrap().len(), 1);
        assert!(open["reports"][0].get("before").is_none());
        for code in [18, 17] {
            write(
                &db,
                Update::After {
                    battle: "one".into(),
                    target: "b".repeat(64),
                    connection: code,
                    tick: 723,
                    samples: json!([code]),
                },
                start + 10,
            )
            .unwrap();
        }
        let case = &list(&db, Some(1)).unwrap()["reports"][0];
        assert_eq!(case["before"][0]["tick"], 120);
        assert_eq!(case["after"][0], 17);
        assert!(resolve(&db, 1, "ban").is_err());
        resolve(&db, 1, "inconclusive").unwrap();
        assert!(resolve(&db, 1, "reviewed").is_err());
        assert_eq!(list(&db, None).unwrap()["reports"], json!([]));
        assert_eq!(
            list(&db, Some(1)).unwrap()["reports"][0]["decision"],
            "inconclusive"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM audit", [], |r| r.get::<_, u32>(0))
                .unwrap(),
            1
        );
        prune(&db, start + KEEP + 1).unwrap();
        assert_eq!(list(&db, Some(1)).unwrap()["reports"], json!([]));
    }
}
