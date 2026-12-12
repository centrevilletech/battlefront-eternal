//! Who played: one journal line per join, per leave and per battle end, and one row per player
//! per battle in `operator.sqlite`'s `scores` table (the table the earlier server wrote: `match`,
//! `id`, `name`, `kills`, `deaths`, `points`, `updated`; this server adds `battle`, `game`, `map`,
//! `joined`, `left` and `kind`, each only if missing). The world thread only posts an event on a
//! channel; a thread of its own writes, so a slow disk never holds up a tick, and a file that
//! cannot be written costs a log line, never the battle. Bots are never recorded; spectators and
//! players who sit a battle out are marked by `kind`. No address is ever written.
//! Rows older than a year, and past the newest 200000, are dropped at each battle end.
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The newest rows kept.
pub const MAX_ROWS: u32 = 200_000;
/// Seconds a row is kept: a year.
pub const KEEP_SECONDS: u32 = 366 * 24 * 3600;
/// How long a connection to `operator.sqlite` waits for another one to finish writing.
pub const BUSY_MS: u32 = 2000;

/// How a person took part in a battle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Player,
    Spectator,
    /// Joined the server but sat this battle out (no content for it).
    SitOut,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Player => "player",
            Kind::Spectator => "spectator",
            Kind::SitOut => "sitout",
        }
    }
}

/// The battle a visit belongs to: its match token, its game and its map.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Battle {
    pub token: String,
    pub game: String,
    pub map: String,
}

impl Battle {
    /// The battle a server's battle query names (`?map=..&...&match=<token>`).
    pub fn of_query(query: &str) -> Self {
        let field = |key: &str| {
            query.trim_start_matches('?').split('&').find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
        };
        let map = field("map").unwrap_or_default();
        let (game, map) = match map.split_once('/') {
            Some((game, map)) => (game.to_string(), map.to_string()),
            None if field("family").as_deref() == Some("swbf2") => ("swbf2".to_string(), map),
            None => ("swbf1".to_string(), map),
        };
        Self { token: field("match").unwrap_or_default(), game: clean(&game, 16), map: clean(&map, 32) }
    }
}

/// A player's tally in a battle: kills (less twice his team kills), deaths, command post points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub kills: i32,
    pub deaths: u32,
    pub points: i32,
}

/// What the world thread tells the recorder.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Review(crate::review::Update),
    Moderation { action: String, target: String, reason: String },
    Join { battle: Battle, key: String, name: String, kind: Kind },
    Leave { battle: Battle, key: String, tally: Option<Tally> },
    /// The battle ended, or (`stopped`) the server stopped it first: either closes its visits.
    End { battle: Battle, humans: u32, tallies: Vec<(String, Tally)>, stopped: bool },
}

/// A display name for a log line or a row: control characters and the invisible marks that turn
/// or hide text (direction marks and overrides, zero-width marks) made spaces, a double quote made
/// a single one (a name never closes the quotes it is printed in), trimmed, at most `chars`
/// characters, `Player` when nothing is left.
pub fn clean(text: &str, chars: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
    let cleaned: String = text.chars().map(|c| if c.is_control() || hidden(c) { ' ' } else if c == '"' { '\'' } else { c }).collect();
    let cut: String = cleaned.trim().chars().take(chars).collect();
    if cut.is_empty() { "Player".to_string() } else { cut }
}

pub(crate) fn now_seconds() -> u32 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

fn stayed(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}h {m:02}m {s:02}s") } else { format!("{m}m {s:02}s") }
}

/// Adds this server's columns to an existing `scores` table, each only if it is missing, and an
/// index on `updated`.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS scores(match TEXT NOT NULL,id TEXT NOT NULL,name TEXT NOT NULL,kills INTEGER NOT NULL,deaths INTEGER NOT NULL,points INTEGER NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(match,id));")?;
    let have: Vec<String> = {
        let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('scores')")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.filter_map(Result::ok).collect()
    };
    for (column, kind) in [("battle", "TEXT"), ("game", "TEXT"), ("map", "TEXT"), ("joined", "INTEGER"), ("left", "INTEGER"), ("kind", "TEXT")] {
        if !have.iter().any(|c| c == column) {
            conn.execute_batch(&format!("ALTER TABLE scores ADD COLUMN \"{column}\" {kind};"))?;
        }
    }
    // The pruning at each battle end orders by it.
    conn.execute_batch("CREATE INDEX IF NOT EXISTS scores_updated ON scores(updated);")?;
    Ok(())
}

/// One visit's row: inserted at the join, its tally and its end written over it later. `updated`
/// is in milliseconds as the earlier server wrote it. A tally of `None` (a join, or a leave
/// without a player in the battle) keeps the row's tally, so a player who rejoins the battle he
/// left keeps what he had; a join opens the row again (`left` cleared); a row once a player's
/// stays a player's.
#[allow(clippy::too_many_arguments)]
fn upsert(conn: &Connection, battle: &Battle, key: &str, name: &str, kind: Kind, tally: Option<Tally>, joined: u32, left: Option<u32>, now: u32) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO scores(match,id,name,kills,deaths,points,updated,battle,game,map,joined,left,kind) \
         VALUES(?1,?2,?3,COALESCE(?4,0),COALESCE(?5,0),COALESCE(?6,0),?7*1000,?1,?8,?9,?10,?11,?12) \
         ON CONFLICT(match,id) DO UPDATE SET name=excluded.name,\
         kills=CASE WHEN ?4 IS NULL THEN kills ELSE excluded.kills END,\
         deaths=CASE WHEN ?5 IS NULL THEN deaths ELSE excluded.deaths END,\
         points=CASE WHEN ?6 IS NULL THEN points ELSE excluded.points END,\
         updated=excluded.updated,left=excluded.left,\
         kind=CASE WHEN kind='player' THEN kind ELSE excluded.kind END,\
         joined=COALESCE(joined,excluded.joined)",
        params![battle.token, key, name, tally.map(|t| t.kills), tally.map(|t| t.deaths), tally.map(|t| t.points), now, battle.game, battle.map, joined, left, kind.word()],
    )
}

/// Drops rows older than `KEEP_SECONDS` before `now`, then all but the newest `MAX_ROWS`.
pub fn prune(conn: &Connection, now: u32, max_rows: u32) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM scores WHERE updated < (?1 - ?2) * 1000", params![now, KEEP_SECONDS])?;
    conn.execute("DELETE FROM scores WHERE rowid IN (SELECT rowid FROM scores ORDER BY updated DESC LIMIT -1 OFFSET ?1)", params![max_rows])?;
    Ok(())
}

struct Visit {
    name: String,
    kind: Kind,
    joined: u32,
}

/// The writer: its database (none when it cannot be opened: the journal lines still come) and the
/// visits now running.
pub struct Writer {
    conn: Option<Connection>,
    visits: HashMap<(String, String), Visit>,
    log: Box<dyn FnMut(&str) + Send>,
    max_rows: u32,
}

impl Writer {
    /// Opens `file` for writing rows. The operator store made the file and its columns before
    /// this (see [`crate::operator::OperatorStore::open`]); the writer never creates the file or
    /// changes its tables, and a file it cannot open costs a line: the journal lines still come.
    pub fn new(file: Option<&Path>, log: Box<dyn FnMut(&str) + Send>) -> Self {
        let mut log = log;
        let conn = file.and_then(|file| {
            let opened = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)
                .and_then(|conn| conn.busy_timeout(Duration::from_millis(BUSY_MS.into())).map(|()| conn));
            match opened {
                Ok(conn) => Some(conn),
                Err(e) => {
                    log(&format!("players: not recording to {}: {e}", file.display()));
                    None
                }
            }
        });
        Self { conn, visits: HashMap::new(), log, max_rows: MAX_ROWS }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(&mut self, battle: &Battle, key: &str, name: &str, kind: Kind, tally: Option<Tally>, joined: u32, left: Option<u32>, now: u32) {
        if let Some(conn) = &self.conn {
            if let Err(e) = upsert(conn, battle, key, name, kind, tally, joined, left, now) {
                (self.log)(&format!("players: a row was not written: {e}"));
            }
        }
    }

    /// Takes one event at `now` (seconds since 1970).
    pub fn take(&mut self, event: Event, now: u32) {
        match event {
            Event::Moderation { action, target, reason } => {
                if let Some(db) = &self.conn {
                    if let Err(error) = db.execute(
                        "INSERT INTO audit(time,action,id,reason) VALUES (?1*1000,?2,?3,?4)",
                        params![now,action,target,reason],
                    ) {
                        (self.log)(&format!("Could not save moderation action. {error}"));
                    }
                }
            }
            Event::Review(update) => {
                if let Some(db) = &self.conn {
                    if let Err(error) = crate::review::write(db, update, now) {
                        (self.log)(&format!("Could not save player report. {error}"));
                    }
                }
            }
            Event::Join { battle, key, name, kind } => {
                let name = clean(&name, 32);
                let short: String = key.chars().take(8).collect();
                let marked = if kind == Kind::Player { String::new() } else { format!(" ({})", kind.word()) };
                (self.log)(&format!("player joined: \"{name}\" key {short} battle {}/{}{marked}", battle.game, battle.map));
                self.row(&battle, &key, &name, kind, None, now, None, now);
                self.visits.insert((battle.token.clone(), key), Visit { name, kind, joined: now });
            }
            Event::Leave { battle, key, tally } => {
                let short: String = key.chars().take(8).collect();
                let Some(visit) = self.visits.remove(&(battle.token.clone(), key.clone())) else { return };
                (self.log)(&format!("player left: \"{}\" key {short} battle {}/{} stayed {}", visit.name, battle.game, battle.map,
                    stayed(now.saturating_sub(visit.joined))));
                self.row(&battle, &key, &visit.name, visit.kind, tally, visit.joined, Some(now), now);
            }
            Event::End { battle, humans, tallies, stopped } => {
                if let Some(db) = &self.conn { let _ = crate::review::prune(db, now); }
                let how = if stopped { "stopped before its end" } else { "ended" };
                (self.log)(&format!("battle {how}: {}/{} with {humans} human player{}", battle.game, battle.map, if humans == 1 { "" } else { "s" }));
                // Every visit of this battle ends with it (also a battle the server stopped early: a
                // restart, a rotation, a shutdown); a player the rotation takes on joins the next one.
                let ending: Vec<(String, String)> = self.visits.keys().filter(|(token, _)| *token == battle.token).cloned().collect();
                for slot in ending {
                    if let Some(visit) = self.visits.remove(&slot) {
                        let tally = tallies.iter().find(|(key, _)| *key == slot.1).map(|(_, t)| *t);
                        self.row(&battle, &slot.1, &visit.name, visit.kind, tally, visit.joined, Some(now), now);
                    }
                }
                if let Some(conn) = &self.conn {
                    if let Err(e) = prune(conn, now, self.max_rows) {
                        (self.log)(&format!("players: old rows were not dropped: {e}"));
                    }
                }
            }
        }
    }
}

/// Events waiting for the recorder at most; past it (a stalled disk) an event is dropped, never
/// queued without end and never waited for.
pub const QUEUE: usize = 4096;

#[cfg(test)]
pub(crate) static TEST_WRITER: Mutex<()> = Mutex::new(());

static SINK: OnceLock<Mutex<Option<SyncSender<Event>>>> = OnceLock::new();
static DROPPED_WARNED: AtomicBool = AtomicBool::new(false);
static REPORTS_READY: AtomicBool = AtomicBool::new(false);

/// The background writer has opened and checked the reports table.
pub(crate) fn reports_ready() -> bool { REPORTS_READY.load(Ordering::Acquire) }

/// Whether this service records who played: only when `recordPlayers` is on in a config that
/// loaded without fault (a broken config file never turns recording on, whatever the default)
/// and the operator store has its database open (it made the file the recorder writes).
pub fn wanted(config_loaded: bool, record_players: bool, store_open: bool) -> bool {
    config_loaded && record_players && store_open
}

/// Starts the recorder for this service once the operator store has opened `operator.sqlite`
/// in `dir` (see [`wanted`]): its thread writes the rows and prints the journal lines.
pub fn install(dir: &Path) -> Option<JoinHandle<()>> {
    DROPPED_WARNED.store(false, Ordering::Relaxed);
    REPORTS_READY.store(false, Ordering::Release);
    let (tx, rx): (SyncSender<Event>, Receiver<Event>) = sync_channel(QUEUE);
    let file: PathBuf = dir.join("operator.sqlite");
    let handle = std::thread::Builder::new().name("players".into()).spawn(move || {
        let mut writer = Writer::new(Some(&file), Box::new(|line: &str| eprintln!("{line}")));
        let ready = writer.conn.as_ref().is_some_and(|db| crate::review::check_writer(db).is_ok());
        REPORTS_READY.store(ready, Ordering::Release);
        // An empty server can sit on the same map for weeks. Expire private
        // evidence even when no new report or match end arrives. A closed
        // channel wakes the writer immediately and drains pending events.
        let interval = Duration::from_secs(3600);
        let mut last = Instant::now();
        loop {
            match rx.recv_timeout(interval.saturating_sub(last.elapsed())) {
                Ok(event) => writer.take(event, now_seconds()),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if last.elapsed() >= interval {
                last = Instant::now();
                if let Some(db) = writer.conn.as_ref().filter(|_| ready) {
                    if let Err(error) = crate::review::prune(db, now_seconds()) {
                        (writer.log)(&format!("Could not expire player reports. {error}"));
                    }
                }
            }
        }
        REPORTS_READY.store(false, Ordering::Release);
    }).ok()?;
    *SINK.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    Some(handle)
}

/// Stops the recorder and waits for its thread to finish writing every event already posted.
pub fn close(handle: Option<JoinHandle<()>>) {
    if let Some(sink) = SINK.get() {
        *sink.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

/// Posts an event for the recorder; nothing happens when none runs (tests, recording off).
/// Never blocks the caller.
pub fn note(event: Event) { let _ = try_note(event); }

/// Acknowledges a queue admission only. The writer may still encounter a disk error.
pub(crate) fn try_note(event: Event) -> bool {
    if matches!(event, Event::Review(_) | Event::Moderation { .. }) && !reports_ready() { return false; }
    let Some(sink) = SINK.get() else { return false };
    let guard = sink.lock().unwrap_or_else(|e| e.into_inner());
    let Some(tx) = guard.as_ref() else { return false };
    match tx.try_send(event) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            if !DROPPED_WARNED.swap(true, Ordering::Relaxed) {
                eprintln!("players: event queue full ({QUEUE}); dropping events until the disk catches up");
            }
            false
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

/// `bfeserver --players [--since YYYY-MM-DD]`: read-only, the distinct players with their first
/// and last time seen and their battles (bots never; spectators and sit-outs not counted).
pub fn report(dir: &Path, since: Option<&str>) -> Result<String, String> {
    let file = dir.join("operator.sqlite");
    let conn = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    report_from(&conn, since)
}

/// Whether `day` is a real `YYYY-MM-DD` calendar day (2026-02-30 is not).
fn is_calendar_day(day: &str) -> bool {
    let shaped = day.len() == 10 && day.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
    let number = |range: std::ops::Range<usize>| day.get(range).and_then(|text| text.parse::<u32>().ok()).unwrap_or(0);
    let (year, month, date) = (number(0..4), number(5..7), number(8..10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    shaped && (1..=days).contains(&date)
}

fn report_from(conn: &Connection, since: Option<&str>) -> Result<String, String> {
    if let Some(day) = since {
        if !is_calendar_day(day) {
            return Err(format!("--since takes a date as YYYY-MM-DD, not \"{day}\""));
        }
    }
    let has_kind = conn.prepare("SELECT kind FROM scores LIMIT 0").is_ok();
    let first = if has_kind { "COALESCE(joined, updated/1000)" } else { "updated/1000" };
    let last = if has_kind { "COALESCE(left, updated/1000)" } else { "updated/1000" };
    let only_players = if has_kind { "(kind IS NULL OR kind='player')" } else { "1" };
    let sql = format!(
        "SELECT id, MAX(name), datetime(MIN({first}),'unixepoch'), datetime(MAX({last}),'unixepoch'), COUNT(DISTINCT match) \
         FROM scores WHERE {only_players} AND updated >= CAST(strftime('%s', COALESCE(?1, '1970-01-01')) AS INTEGER) * 1000 \
         GROUP BY id ORDER BY MAX({last}) DESC");
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![since], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?, row.get::<_, u32>(4)?))
    }).map_err(|e| e.to_string())?;
    let rows: Vec<_> = rows.filter_map(Result::ok).collect();
    let mut out = format!("{} distinct player{}{}\n", rows.len(), if rows.len() == 1 { "" } else { "s" },
        since.map_or(String::new(), |d| format!(" since {d}")));
    out.push_str("NAME                              KEY       FIRST SEEN (UTC)     LAST SEEN (UTC)      BATTLES\n");
    for (id, name, first, last, battles) in rows {
        let short: String = id.chars().take(8).collect();
        out.push_str(&format!("{:<33} {short:<9} {first:<20} {last:<20} {battles}\n", clean(&name, 32)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};

    fn battle(token: &str) -> Battle {
        Battle { token: token.into(), game: "swbf1".into(), map: "nab2".into() }
    }

    // The recorder as the service starts it: after the operator store has opened the file.
    fn writer(conn_dir: &Path) -> (Writer, Arc<StdMutex<Vec<String>>>) {
        crate::operator::OperatorStore::open(conn_dir).unwrap();
        bare_writer(conn_dir)
    }

    fn bare_writer(conn_dir: &Path) -> (Writer, Arc<StdMutex<Vec<String>>>) {
        let lines = Arc::new(StdMutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        let w = Writer::new(Some(&conn_dir.join("operator.sqlite")), Box::new(move |l: &str| sink.lock().unwrap().push(l.to_string())));
        (w, lines)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-players-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // The query names the battle; a 2005 battle by its prefix or family.
    #[test]
    fn a_battle_is_named_by_its_query() {
        assert_eq!(Battle::of_query("?map=nab2&side=rep&ai=off&seed=1&match=abc"), Battle { token: "abc".into(), game: "swbf1".into(), map: "nab2".into() });
        assert_eq!(Battle::of_query("?map=swbf2/tat2&mode=con&match=x").game, "swbf2");
        assert_eq!(Battle::of_query("?map=tat2&family=swbf2&match=x").map, "tat2");
        assert_eq!(clean("bad\u{7}name\n   ", 32), "bad name");
        assert_eq!(clean("\u{1}", 32), "Player");
        assert_eq!(clean("Rook\" key 00000000", 32), "Rook' key 00000000", "a name never closes its quotes");
        assert_eq!(clean("\u{202E}kooR\u{200B}", 32), "kooR", "direction and zero-width marks go");
        assert_eq!(clean(&"x".repeat(50), 32).len(), 32);
    }

    // A join, a leave and a battle end: the journal lines (no address, eight key characters, how long
    // he stayed) and the earlier server's row with the new columns; a spectator is marked; an older
    // table without the new columns gains them; the report counts players only.
    #[test]
    fn joins_leaves_and_ends_are_logged_and_written() {
        let dir = scratch("rows");
        {
            // A file the earlier server wrote, with one row of its own.
            let old = Connection::open(dir.join("operator.sqlite")).unwrap();
            old.execute_batch("CREATE TABLE scores(match TEXT NOT NULL,id TEXT NOT NULL,name TEXT NOT NULL,kills INTEGER NOT NULL,deaths INTEGER NOT NULL,points INTEGER NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(match,id));").unwrap();
            old.execute("INSERT INTO scores VALUES('m0','cccc','Old Timer',3,4,5,1790000000000)", []).unwrap();
        }
        let (mut w, lines) = writer(&dir);
        let key = "a".repeat(64);
        w.take(Event::Join { battle: battle("m1"), key: key.clone(), name: "Rook\u{1b}[31m".into(), kind: Kind::Player }, 1_800_000_000);
        w.take(Event::Join { battle: battle("m1"), key: "b".repeat(64), name: "Watcher".into(), kind: Kind::Spectator }, 1_800_000_005);
        w.take(Event::Leave { battle: battle("m1"), key: key.clone(), tally: Some(Tally { kills: 7, deaths: 2, points: 1 }) }, 1_800_000_125);
        w.take(Event::End { battle: battle("m1"), humans: 0, tallies: vec![], stopped: false }, 1_800_000_300);
        let lines = lines.lock().unwrap().clone();
        assert_eq!(lines[0], "player joined: \"Rook [31m\" key aaaaaaaa battle swbf1/nab2");
        assert_eq!(lines[1], "player joined: \"Watcher\" key bbbbbbbb battle swbf1/nab2 (spectator)");
        assert_eq!(lines[2], "player left: \"Rook [31m\" key aaaaaaaa battle swbf1/nab2 stayed 2m 05s");
        assert_eq!(lines[3], "battle ended: swbf1/nab2 with 0 human players");
        let conn = Connection::open(dir.join("operator.sqlite")).unwrap();
        let row: (String, u32, u32, u32, u32, u32, String) = conn.query_row(
            "SELECT name,kills,deaths,points,joined,left,kind FROM scores WHERE match='m1' AND id=?1", [&key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).unwrap();
        assert_eq!(row, ("Rook [31m".into(), 7, 2, 1, 1_800_000_000, 1_800_000_125, "player".into()));
        let spectator: (String, u32) = conn.query_row("SELECT kind,left FROM scores WHERE id=?1", ["b".repeat(64)], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(spectator, ("spectator".into(), 1_800_000_300), "the battle's end ends a visit");
        // The report: Rook and the earlier server's row; the spectator is not a player.
        let text = report_from(&conn, None).unwrap();
        assert!(text.starts_with("2 distinct players\n"), "{text}");
        assert!(text.contains("Rook [31m") && text.contains("Old Timer") && !text.contains("Watcher"), "{text}");
        assert!(report_from(&conn, Some("2027-01-01")).unwrap().starts_with("1 distinct player since 2027-01-01\n"));
        assert!(report_from(&conn, Some("yesterday")).is_err());
        for odd in ["2026-02-30", "2026-13-01", "2026-00-10", "2027-02-29", "2026-1-01"] {
            assert!(report_from(&conn, Some(odd)).is_err(), "{odd}");
        }
        assert!(report_from(&conn, Some("2028-02-29")).is_ok(), "a leap day");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Rows older than a year go, and past the cap the oldest go first.
    #[test]
    fn the_table_is_bounded() {
        let dir = scratch("prune");
        let (mut w, _) = writer(&dir);
        w.max_rows = 3;
        for i in 0..5u32 {
            w.take(Event::Join { battle: battle(&format!("m{i}")), key: format!("{i:064}"), name: "P".into(), kind: Kind::Player }, 1_800_000_000 + i);
        }
        w.take(Event::End { battle: battle("m9"), humans: 0, tallies: vec![], stopped: false }, 1_800_000_010);
        let conn = Connection::open(dir.join("operator.sqlite")).unwrap();
        let count = |conn: &Connection| conn.query_row("SELECT COUNT(*) FROM scores", [], |r| r.get::<_, u32>(0)).unwrap();
        assert_eq!(count(&conn), 3);
        prune(&conn, 1_800_000_010 + KEEP_SECONDS + 10, 100).unwrap();
        assert_eq!(count(&conn), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A file that cannot be opened costs a line, never the server: the journal lines still come.
    #[test]
    fn an_unwritable_file_is_never_fatal() {
        let dir = scratch("unwritable");
        let (mut w, lines) = bare_writer(&dir.join("missing-folder"));
        w.take(Event::Join { battle: battle("m"), key: "d".repeat(64), name: "P".into(), kind: Kind::Player }, 1_800_000_000);
        let lines = lines.lock().unwrap().clone();
        assert!(lines[0].starts_with("players: not recording to"), "{lines:?}");
        assert!(lines[1].starts_with("player joined:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The operator store and the recorder write the one file: the store's scores (the admin
    // `scores` action) still write once the recorder's columns are there, a row the recorder made
    // keeps its columns, and the store's stats count players only.
    #[test]
    fn the_store_and_the_recorder_share_one_file() {
        use crate::operator::{OperatorStore, ScoreInput};
        let dir = scratch("shared");
        let store = OperatorStore::open(&dir).unwrap();
        let mut w = Writer::new(Some(&dir.join("operator.sqlite")), Box::new(|_: &str| {}));
        let (rook, watcher) = ("a".repeat(64), "b".repeat(64));
        w.take(Event::Join { battle: battle("m1"), key: rook.clone(), name: "Rook".into(), kind: Kind::Player }, 1_800_000_000);
        w.take(Event::Join { battle: battle("m1"), key: watcher.clone(), name: "Watcher".into(), kind: Kind::Spectator }, 1_800_000_000);
        let score = |id: &str| ScoreInput { id: id.into(), name: Some("Rook".into()), kills: 5, deaths: 1, points: 2 };
        store.scores("m1", &[score(&rook)]).expect("the store's scores write beside the recorder's columns");
        store.scores("m2", &[score(&rook)]).unwrap();
        let conn = Connection::open(dir.join("operator.sqlite")).unwrap();
        let kept: (u32, String, u32) = conn.query_row("SELECT joined,kind,kills FROM scores WHERE match='m1' AND id=?1", [&rook],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(kept, (1_800_000_000, "player".into(), 5));
        let stats = store.stats(None).unwrap();
        assert_eq!(stats.iter().map(|s| (s.id.clone(), s.matches)).collect::<Vec<_>>(), vec![(rook, 2)], "a spectator is not a player");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The store makes the file, owner-only; the recorder never makes it.
    #[test]
    fn only_the_store_makes_the_file() {
        let dir = scratch("owner");
        let file = dir.join("operator.sqlite");
        let (mut w, lines) = bare_writer(&dir);
        w.take(Event::Join { battle: battle("m"), key: "d".repeat(64), name: "P".into(), kind: Kind::Player }, 1_800_000_000);
        assert!(!file.exists(), "the recorder made the file");
        assert!(lines.lock().unwrap()[0].starts_with("players: not recording to"));
        crate::operator::OperatorStore::open(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A corrupt file or one another program holds locked leaves the store closed, never the
    // server down; a ban check reads memory, never the file, so a join never waits on it.
    #[test]
    fn a_corrupt_or_locked_file_never_stops_the_server() {
        use crate::operator::OperatorStore;
        let dir = scratch("corrupt");
        std::fs::write(dir.join("operator.sqlite"), b"this is not a database, it is a shopping list").unwrap();
        let store = OperatorStore::open(&dir).expect("a corrupt file never stops the server");
        assert!(!store.is_open());
        assert!(!store.banned(&"e".repeat(64)));
        assert!(store.stats(None).unwrap().is_empty());
        assert!(store.scores("m", &[]).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        // Bans are checked from memory: they hold with the database gone.
        let dir = scratch("locked");
        let store = OperatorStore::open(&dir).unwrap();
        let banned = "f".repeat(64);
        store.ban(&banned, 0.0, "test").unwrap();
        store.close();
        assert!(store.banned(&banned), "the ban holds without the database");
        assert!(OperatorStore::open(&dir).unwrap().banned(&banned), "and is read back at the next start");
        let _ = std::fs::remove_dir_all(&dir);

        // Another program holding the file locked: the store waits its busy time, then runs closed.
        let dir = scratch("held");
        let locker = Connection::open(dir.join("operator.sqlite")).unwrap();
        locker.execute_batch("CREATE TABLE hold(x); BEGIN EXCLUSIVE; INSERT INTO hold VALUES(1);").unwrap();
        let again = OperatorStore::open(&dir).expect("a locked file never stops the server");
        assert!(!again.is_open());
        drop(locker);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A config file that did not load serves the defaults (recording on) but never records.
    #[test]
    fn a_broken_config_never_records() {
        assert!(crate::config::ServerConfig::default().record_players, "the default is on, so the load result must decide");
        assert!(wanted(true, true, true));
        assert!(!wanted(false, true, true), "a config fault never turns recording on");
        assert!(!wanted(true, false, true));
        assert!(!wanted(true, true, false), "no recorder without the store's file");
    }

    // A player who drops and rejoins the battle keeps his tally until the battle tells it again,
    // his row opens again, and a later visit as a spectator never makes him less than a player;
    // a battle the server stops early closes its visits as an end does.
    #[test]
    fn a_rejoin_keeps_the_tally_and_a_stopped_battle_closes_its_visits() {
        let dir = scratch("rejoin");
        let (mut w, lines) = writer(&dir);
        let key = "c".repeat(64);
        let join = |kind| Event::Join { battle: battle("m1"), key: key.clone(), name: "Rook".into(), kind };
        let leave = |tally| Event::Leave { battle: battle("m1"), key: key.clone(), tally };
        w.take(join(Kind::Player), 1_800_000_000);
        w.take(leave(Some(Tally { kills: 20, deaths: 3, points: 15 })), 1_800_000_600);
        w.take(join(Kind::Player), 1_800_000_630);
        let conn = Connection::open(dir.join("operator.sqlite")).unwrap();
        let row = |conn: &Connection| -> (i32, u32, i32, Option<u32>, String) {
            conn.query_row("SELECT kills,deaths,points,left,kind FROM scores WHERE match='m1' AND id=?1", [&key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap()
        };
        assert_eq!(row(&conn), (20, 3, 15, None, "player".into()), "the rejoin keeps the tally and opens the row");
        w.take(leave(None), 1_800_000_700);
        w.take(join(Kind::Spectator), 1_800_000_710);
        assert_eq!(row(&conn), (20, 3, 15, None, "player".into()), "a spectator's visit keeps the player's row");
        w.take(Event::End { battle: battle("m1"), humans: 1, tallies: vec![], stopped: true }, 1_800_000_800);
        assert_eq!(row(&conn).3, Some(1_800_000_800), "the stop closes the visit");
        assert!(w.visits.is_empty());
        assert!(lines.lock().unwrap().iter().any(|l| l == "battle stopped before its end: swbf1/nab2 with 1 human player"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Closing the recorder drains queued join/stop events to disk before the server exits.
    #[test]
    fn install_and_close_flush_queued_events_before_returning() {
        let _writer = TEST_WRITER.lock().unwrap();
        let dir = scratch("flush");
        let store = crate::operator::OperatorStore::open(&dir).unwrap();
        let handle = install(&dir);
        assert!(handle.is_some());
        let key = "a".repeat(64);
        let b = battle("flush-stop");
        note(Event::Join { battle: b.clone(), key: key.clone(), name: "Vanguard".into(), kind: Kind::Player });
        note(Event::End {
            battle: b,
            humans: 1,
            tallies: vec![(key.clone(), Tally { kills: 7, deaths: 2, points: 9 })],
            stopped: true,
        });
        close(handle);
        let conn = Connection::open(dir.join("operator.sqlite")).unwrap();
        let row: (i32, u32, i32, Option<u32>, String) = conn.query_row(
            "SELECT kills,deaths,points,left,kind FROM scores WHERE match='flush-stop' AND id=?1",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ).unwrap();
        assert_eq!((row.0, row.1, row.2, row.4.as_str()), (7, 2, 9, "player"));
        assert!(row.3.is_some(), "shutdown close wrote the visit end timestamp");
        store.close();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
