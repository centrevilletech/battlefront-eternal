//! Durable, opt-in delivery of a small server-signed clip. Only the background
//! sender uses HTTP. A retry signs exactly the frozen bytes with a new request nonce.
use crate::{identity::ServerIdentity, master_client::MasterClient, trust::digest};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

/// Simulation tick, position (cm), horizontal heading (mrad), life number.
pub(crate) type Point = (u32, i32, i32, i32, i32, u32);

#[derive(Clone, Debug, PartialEq)]
pub struct Destination {
    network: String,
    server: String,
    directory: String,
}

impl Destination {
    pub(crate) fn new(network: &str, server: &str, url: &str) -> Self {
        Self {
            network: network.into(),
            server: server.into(),
            directory: digest(url.trim().trim_end_matches('/')),
        }
    }
    pub(crate) fn name(&self) -> &str {
        &self.network
    }
}

pub(crate) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS report_delivery(
        number INTEGER PRIMARY KEY, network TEXT NOT NULL, server TEXT NOT NULL, directory TEXT NOT NULL,
        token TEXT NOT NULL UNIQUE, due INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
        lead TEXT NOT NULL, tail TEXT, frozen TEXT, state TEXT NOT NULL DEFAULT 'pending', receipt TEXT);
        CREATE INDEX IF NOT EXISTS report_due ON report_delivery(state,due);")
}

pub(crate) fn queue(
    db: &Connection,
    destination: &Destination,
    track: &[Point],
    now: u32,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO report_delivery(number,network,server,directory,token,due,lead)
        VALUES(?,?,?,?,lower(hex(randomblob(32))),?,?)",
        params![
            db.last_insert_rowid(),
            destination.network,
            destination.server,
            destination.directory,
            now.saturating_add(12),
            json!(track).to_string()
        ],
    )?;
    Ok(())
}

pub(crate) fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(200))?;
    Ok(db)
}

struct Packet {
    number: u32,
    payload: String,
}

fn array(raw: Option<String>) -> Value {
    raw.and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]))
}

fn next(db: &Connection, dest: &Destination, now: u32) -> rusqlite::Result<Option<Packet>> {
    // Build from an allowlist of columns. Never copy the local report row,
    // player names, reporter, chat, replay filename or free text.
    let packet = db.query_row(
        "SELECT r.number,d.frozen,d.token,r.game,r.map,r.tick,r.created,r.target,r.reason,r.samples,r.followup,d.lead,d.tail
         FROM report_delivery d JOIN reports r USING(number)
         WHERE d.state='pending' AND d.due<=? AND d.network=? AND d.server=? AND d.directory=?
         AND r.created>=? ORDER BY d.due,d.number LIMIT 1",
        params![now,dest.network,dest.server,dest.directory,now.saturating_sub(30*86400)], |row| {
            let number = row.get(0)?;
            if let Some(payload) = row.get(1)? { return Ok(Packet { number, payload }); }
            let tick: u32 = row.get(5)?;
            let mut track = array(row.get(11)?);
            if let Some(points) = track.as_array_mut() {
                points.extend(array(row.get(12)?).as_array().into_iter().flatten()
                    .filter(|p| p[0].as_u64().is_some_and(|v| v > tick.into())).cloned());
            }
            let mut after = array(row.get(10)?);
            if let Some(samples) = after.as_array_mut() {
                samples.retain(|s| s["tick"].as_u64().is_some_and(|v| v > tick.into()));
            }
            let payload = json!({"v":1,"network":dest.network,"server":dest.server,
                "token":row.get::<_,String>(2)?, "game":row.get::<_,String>(3)?, "map":row.get::<_,String>(4)?,
                "tick":tick, "created":row.get::<_,u32>(6)?, "target":row.get::<_,String>(7)?,
                "reason":row.get::<_,String>(8)?, "before":array(row.get(9)?),"after":after,"track":track}).to_string();
            Ok(Packet { number, payload })
        }).optional()?;
    if let Some(p) = &packet {
        // A lost response or a crash after sending cannot change the evidence
        // on retry. Send only if this worker claimed this exact row.
        if db.execute(
            "UPDATE report_delivery SET frozen=?,attempts=attempts+1,due=?
            WHERE number=? AND state='pending' AND due<=? AND (frozen IS NULL OR frozen=?)",
            params![p.payload, now.saturating_add(60), p.number, now, p.payload],
        )? != 1
        {
            return Ok(None);
        }
    }
    Ok(packet)
}

enum ResultKind {
    Delivered(String),
    Retry,
    Refused,
}

fn store(db: &Connection, number: u32, outcome: ResultKind, now: u32) -> rusqlite::Result<()> {
    match outcome {
        ResultKind::Delivered(id) => {
            db.execute(
                "UPDATE report_delivery SET state='sent',receipt=?,frozen=NULL WHERE number=?",
                params![id, number],
            )?;
        }
        ResultKind::Refused => {
            db.execute(
                "UPDATE report_delivery SET state='refused',frozen=NULL WHERE number=?",
                [number],
            )?;
        }
        ResultKind::Retry => {
            db.execute(
                "UPDATE report_delivery SET due=?+MIN(3600,15*(1<<MIN(8,attempts))) WHERE number=?",
                params![now, number],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn send_one(
    db: &Connection,
    dest: &Destination,
    identity: &ServerIdentity,
    master: &MasterClient,
    now: u32,
) -> rusqlite::Result<()> {
    if dest.server != identity.id
        || dest.server != master.id()
        || dest.directory != digest(master.base_url())
    {
        return Ok(());
    }
    let Some(packet) = next(db, dest, now)? else {
        return Ok(());
    };
    let signature = identity.sign(&format!("BFE/review/1\n{}", packet.payload));
    let envelope = json!({"payload":packet.payload,"signature":signature});
    let outcome = match master.request("/v1/moderation/reports", "POST", Some(&envelope), 0) {
        Ok(v) => match v["id"].as_str() {
            Some(id)
                if id.len() == 32
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
            {
                ResultKind::Delivered(id.into())
            }
            _ => ResultKind::Retry,
        },
        Err(e) if matches!(e.status, Some(400 | 409 | 413 | 422)) => ResultKind::Refused,
        Err(_) => ResultKind::Retry,
    };
    store(db, packet.number, outcome, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        players::Battle,
        review::{self, Update},
    };

    fn event(dest: Option<Destination>, reporter: &str) -> Update {
        Update::Report {
            battle: Battle::of_query("?map=swbf2/yard&match=one"),
            reporter: reporter.into(),
            target: "a".repeat(64),
            connection: 2,
            tick: 60,
            reason: "aim".into(),
            samples: json!([]),
            replay: Some("private.bfereplay".into()),
            share: dest.map(|d| Box::new((d, vec![(60, 1, 2, 3, 4, 5)]))),
        }
    }

    #[test]
    fn local_reports_cannot_be_promoted_by_a_retry_or_later_config_change() {
        let db = Connection::open_in_memory().unwrap();
        review::migrate(&db).unwrap();
        let dest = Destination::new("blue", &"b".repeat(64), "https://directory.invalid");
        review::write(&db, event(None, "private-id"), 1).unwrap();
        review::write(&db, event(Some(dest.clone()), "private-id"), 2).unwrap();
        assert!(next(&db, &dest, 20).unwrap().is_none());
        assert!(review::list(&db, Some(1)).unwrap()["reports"][0]
            .get("delivery")
            .is_none());
    }

    #[test]
    fn restart_and_loss_retry_the_same_clip_only_to_the_consented_destination() {
        let db = Connection::open_in_memory().unwrap();
        review::migrate(&db).unwrap();
        let dest = Destination::new("blue", &"b".repeat(64), "https://directory.invalid/");
        review::write(&db, event(Some(dest.clone()), "private-id"), 1).unwrap();
        assert!(next(&db, &dest, 12).unwrap().is_none());
        for other in [
            Destination::new("green", &dest.server, "https://directory.invalid"),
            Destination::new("blue", &"c".repeat(64), "https://directory.invalid"),
            Destination::new("blue", &dest.server, "https://other.invalid"),
        ] {
            assert!(next(&db, &other, 100).unwrap().is_none());
        }
        review::write(
            &db,
            Update::After {
                battle: "one".into(),
                target: "a".repeat(64),
                connection: 2,
                tick: 660,
                samples: json!([]),
                track: vec![(60, 1, 2, 3, 4, 5), (84, 5, 2, 0, 1, 5)],
            },
            11,
        )
        .unwrap();
        let packet = next(&db, &dest, 13).unwrap().unwrap();
        assert!(!packet.payload.contains("private"));
        let clip: Value = serde_json::from_str(&packet.payload).unwrap();
        assert_eq!(clip["game"], "swbf2");
        assert_eq!(clip["track"].as_array().unwrap().len(), 2);
        assert_eq!(clip["token"].as_str().unwrap().len(), 64);
        assert!(next(&db, &dest, 20).unwrap().is_none());
        db.execute("UPDATE reports SET reason='other'", []).unwrap();
        let retry = next(&db, &dest, 73).unwrap().unwrap();
        assert_eq!(retry.payload, packet.payload);
        store(&db, packet.number, ResultKind::Retry, 74).unwrap();
        assert!(next(&db, &dest, 75).unwrap().is_none());
        let retry = next(&db, &dest, 200).unwrap().unwrap();
        assert_eq!(retry.payload, packet.payload);
        store(
            &db,
            packet.number,
            ResultKind::Delivered("d".repeat(32)),
            201,
        )
        .unwrap();
        assert!(next(&db, &dest, 1000).unwrap().is_none());
        let status = review::list(&db, Some(1)).unwrap();
        assert_eq!(status["reports"][0]["delivery"]["state"], "sent");
        assert_eq!(status["reports"][0]["delivery"]["attempts"], 3);
        review::prune(&db, 31 * 86400).unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM report_delivery", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }
}
