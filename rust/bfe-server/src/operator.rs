//! Operator SQLite store (`operator.sqlite`), token authentication (`operator-token`),
//! and local HTTP `/admin` + `/healthz` listener.

use crate::identity::{is_hex_64, write_mode_600};
use bfe_transport::crypto::random;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One row from the `bans` table returned by `OperatorStore::bans`
/// (`SELECT id,expires,reason FROM bans` in `OperatorStore.bans`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBan {
    /// 64-character lowercase SHA-256 hex digest of the banned player's Ed25519 SPKI public key.
    pub id: String,
    /// Unix timestamp in milliseconds when the ban expires, or `0` for a permanent ban.
    pub expires: i64,
    /// Operator-supplied ban reason truncated to at most 240 characters.
    pub reason: String,
}

/// Aggregated player statistics row returned by `OperatorStore::stats`
/// (`OperatorStore.stats`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStatRow {
    /// 64-character lowercase SHA-256 hex player identity.
    pub id: String,
    /// Lexicographically greatest recorded display name (`MAX(name)`).
    pub name: String,
    /// Total completed or recorded matches (`COUNT(*)`).
    pub matches: i64,
    /// Cumulative kills across recorded matches (`SUM(kills)`).
    pub kills: i64,
    /// Cumulative deaths across recorded matches (`SUM(deaths)`).
    pub deaths: i64,
    /// Cumulative score points across recorded matches (`SUM(points)`).
    pub points: i64,
    /// Most recent score update timestamp in milliseconds (`MAX(updated)`).
    pub last_seen: i64,
}

/// Input row passed to `OperatorStore::scores` at battle completion or periodic score flush
/// (`OperatorStore.scores(match, players)`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreInput {
    /// 64-character lowercase SHA-256 hex player identity.
    pub id: String,
    /// Player display name (defaults to `"Player"` and is truncated to 32 characters).
    pub name: Option<String>,
    /// Match kill count (`abs(kills) < 1_000_000`).
    pub kills: i64,
    /// Match death count (`abs(deaths) < 1_000_000`).
    pub deaths: i64,
    /// Match score points (`abs(points) < 1_000_000`).
    pub points: i64,
}

/// Persistent SQLite backing store for local operator bans, per-match player scores,
/// and administrative audit log entries (`export class OperatorStore`).
pub struct OperatorStore {
    /// Mutex-guarded `rusqlite::Connection`; `None` after `OperatorStore::close` is called.
    db: Mutex<Option<Connection>>,
    /// The bans as the table holds them, kept in memory: [`OperatorStore::banned`] runs on the
    /// world thread at every join and must never wait on the database.
    active: RwLock<Vec<LocalBan>>,
}

impl OperatorStore {
    /// Opens or initializes `<dir>/operator.sqlite`: created owner-only (`0600`) before SQLite
    /// touches it, `WAL` journal mode, a busy timeout, the `bans`, `scores` and `audit` tables,
    /// and the player-record columns of `scores` (`players::migrate`). It owns the file: every
    /// other connection (the player recorder) opens it only after this and never creates it.
    /// A state folder or file it cannot create or open is an error (the server cannot keep its
    /// state); a file it opens but cannot read or set up (corrupt, locked) leaves the store
    /// closed, said on stderr: the server runs on without local bans, scores or player records.
    pub fn open(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("failed to create state dir: {e}"))?;
        let file = dir.join("operator.sqlite");
        // Created owner-only before SQLite opens it, so it is never readable by others, even for
        // a moment; SQLite copies this mode when creating `-wal` and `-shm`, and any pre-existing
        // main or side files are narrowed to owner-only as well.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(&file)
                .map_err(|e| format!("failed to open {}: {e}", file.display()))?;
            let _ = fs::set_permissions(&file, fs::Permissions::from_mode(0o600));
            restrict_side_files(dir);
        }
        let conn = Connection::open(&file)
            .map_err(|e| format!("failed to open {}: {e}", file.display()))?;
        match Self::prepare(&conn).and_then(|()| Self::load_bans(&conn)) {
            Ok(active) => {
                #[cfg(unix)]
                restrict_side_files(dir);
                Ok(Self { db: Mutex::new(Some(conn)), active: RwLock::new(active) })
            }
            Err(e) => {
                eprintln!(
                    "bfeserver: {} is not usable ({e}); local bans, scores and player records are off until it is fixed or moved",
                    file.display()
                );
                Ok(Self { db: Mutex::new(None), active: RwLock::new(Vec::new()) })
            }
        }
    }

    fn load_bans(conn: &Connection) -> rusqlite::Result<Vec<LocalBan>> {
        let mut stmt = conn.prepare("SELECT id,expires,reason FROM bans WHERE expires=0 OR expires>?1")?;
        let rows = stmt.query_map(params![Self::now_ms()], |row| {
            Ok(LocalBan { id: row.get(0)?, expires: row.get(1)?, reason: row.get(2)? })
        })?;
        rows.collect()
    }

    /// The tables as src/operator.js made them (either binary opens the same file), with the
    /// player-record columns added only where missing.
    fn prepare(conn: &Connection) -> rusqlite::Result<()> {
        conn.busy_timeout(Duration::from_millis(crate::players::BUSY_MS.into()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS bans(id TEXT PRIMARY KEY, expires INTEGER NOT NULL, reason TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS scores(match TEXT NOT NULL,id TEXT NOT NULL,name TEXT NOT NULL,kills INTEGER NOT NULL,deaths INTEGER NOT NULL,points INTEGER NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(match,id));
             CREATE TABLE IF NOT EXISTS audit(time INTEGER NOT NULL,action TEXT NOT NULL,id TEXT,reason TEXT);",
        )?;
        crate::players::migrate(conn)?;
        // Optional evidence storage must never disable the admission ban list.
        let now = u32::try_from(Self::now_ms() / 1000).unwrap_or(u32::MAX);
        if let Err(error) = crate::review::migrate(conn).and_then(|()| crate::review::prune(conn, now)) {
            eprintln!("bfeserver: could not initialize player reports. {error}");
        }
        Ok(())
    }

    /// Whether the store has its database (see [`OperatorStore::open`]).
    pub fn is_open(&self) -> bool {
        self.db.lock().map(|guard| guard.is_some()).unwrap_or(false)
    }

    /// Current Unix epoch time in milliseconds (`Date.now()`).
    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
    }

    /// Appends an entry to the `audit` table (`OperatorStore.audit(action, id, reason)`
    ///). Reasons are truncated to 240 characters.
    pub fn audit(&self, action: &str, id: Option<&str>, reason: &str) {
        let Ok(guard) = self.db.lock() else { return };
        let Some(conn) = guard.as_ref() else {
            return;
        };
        let clipped: String = reason.chars().take(240).collect();
        let _ = conn.execute(
            "INSERT INTO audit(time,action,id,reason) VALUES(?1, ?2, ?3, ?4)",
            params![Self::now_ms(), action, id, clipped],
        );
    }

    /// Inserts or replaces a player ban and records an audit row
    /// (`OperatorStore.ban(id, hours, reason='')`).
    ///
    /// Rejects non-64-hex identities or `hours` outside `0.0..=8760.0` (one year).
    /// When `hours == 0`, `expires` is stored as `0` (permanent ban).
    pub fn ban(&self, id: &str, hours: f64, reason: &str) -> Result<(), String> {
        if !is_hex_64(id) || !hours.is_finite() || !(0.0..=8760.0).contains(&hours) {
            return Err("Invalid identity or ban duration".to_string());
        }
        let expires = if hours > 0.0 {
            Self::now_ms() + (hours * 3_600_000.0) as i64
        } else {
            0
        };
        let clipped: String = reason.chars().take(240).collect();
        {
            let guard = self.db.lock().map_err(|_| "operator database unavailable")?;
            let conn = guard
                .as_ref()
                .ok_or_else(|| "operator database closed".to_string())?;
            conn.execute(
                "INSERT OR REPLACE INTO bans(id,expires,reason) VALUES(?1, ?2, ?3)",
                params![id, expires, clipped],
            )
            .map_err(|e| format!("failed to insert ban: {e}"))?;
        }
        if let Ok(mut active) = self.active.write() {
            active.retain(|ban| ban.id != id);
            active.push(LocalBan { id: id.to_string(), expires, reason: clipped.clone() });
        }
        self.audit("ban", Some(id), &clipped);
        Ok(())
    }

    /// Removes a player ban and records an `"unban"` audit entry
    /// (`OperatorStore.unban(id)`).
    pub fn unban(&self, id: &str) -> Result<(), String> {
        if !is_hex_64(id) {
            return Err("Invalid identity".to_string());
        }
        {
            let guard = self.db.lock().map_err(|_| "operator database unavailable")?;
            let conn = guard
                .as_ref()
                .ok_or_else(|| "operator database closed".to_string())?;
            conn.execute("DELETE FROM bans WHERE id=?1", params![id])
                .map_err(|e| format!("failed to delete ban: {e}"))?;
        }
        if let Ok(mut active) = self.active.write() {
            active.retain(|ban| ban.id != id);
        }
        self.audit("unban", Some(id), "");
        Ok(())
    }

    /// Returns `true` if `id` is currently banned (`expires == 0 || expires > Date.now()`)
    /// (`OperatorStore.banned(id)`). It reads the bans kept in memory, never the database, so a
    /// join on the world thread never waits on a busy or locked file.
    pub fn banned(&self, id: &str) -> bool {
        let Ok(active) = self.active.read() else { return true };
        let now = Self::now_ms();
        active.iter().any(|ban| ban.id == id && (ban.expires == 0 || ban.expires > now))
    }

    /// Lists up to 1000 active bans ordered by `id`
    /// (`OperatorStore.bans()`).
    pub fn bans(&self) -> Vec<LocalBan> {
        let Ok(guard) = self.db.lock() else { return Vec::new() };
        let Some(conn) = guard.as_ref() else {
            return Vec::new();
        };
        let now = Self::now_ms();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id,expires,reason FROM bans WHERE expires=0 OR expires>?1 ORDER BY id LIMIT 1000",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![now], |row| {
            Ok(LocalBan {
                id: row.get(0)?,
                expires: row.get(1)?,
                reason: row.get(2)?,
            })
        }) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Records per-player match scores inside a single SQLite transaction
    /// (`OperatorStore.scores(match, players)`).
    ///
    /// Skips rows whose `id` is not a 64-character hex identity or whose `kills`,
    /// `deaths`, or `points` have magnitude `>= 1_000_000`.
    /// It names the columns it writes and updates a row the player recorder made in place, so
    /// the recorder's columns (`battle`, `joined`, `kind`, ...) stay.
    pub fn scores(&self, match_id: &str, players: &[ScoreInput]) -> Result<(), String> {
        if match_id.len() > 64 || players.len() > 128 {
            return Err("Invalid scores".to_string());
        }
        let mut guard = self.db.lock().map_err(|_| "operator database unavailable")?;
        let conn = guard
            .as_mut()
            .ok_or_else(|| "operator database closed".to_string())?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("failed to begin scores transaction: {e}"))?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO scores(match,id,name,kills,deaths,points,updated) VALUES(?1,?2,?3,?4,?5,?6,?7) \
                     ON CONFLICT(match,id) DO UPDATE SET name=excluded.name,kills=excluded.kills,\
                     deaths=excluded.deaths,points=excluded.points,updated=excluded.updated",
                )
                .map_err(|e| format!("failed to prepare scores insert: {e}"))?;
            let now = Self::now_ms();
            for p in players {
                if !is_hex_64(&p.id) {
                    continue;
                }
                if p.kills.abs() >= 1_000_000
                    || p.deaths.abs() >= 1_000_000
                    || p.points.abs() >= 1_000_000
                {
                    continue;
                }
                let name: String = p
                    .name
                    .as_deref()
                    .unwrap_or("Player")
                    .chars()
                    .take(32)
                    .collect();
                insert
                    .execute(params![
                        match_id, p.id, name, p.kills, p.deaths, p.points, now
                    ])
                    .map_err(|e| format!("failed to insert score row: {e}"))?;
            }
        }
        tx.commit()
            .map_err(|e| format!("failed to commit scores transaction: {e}"))?;
        Ok(())
    }

    /// Queries aggregated player score statistics across matches, optionally filtered
    /// to a single 64-character hex player identity (`OperatorStore.stats(id)`).
    /// Only players count: a spectator's or a sit-out's row (`kind`) never makes a match.
    pub fn stats(&self, id: Option<&str>) -> Result<Vec<PlayerStatRow>, String> {
        if let Some(target_id) = id {
            if !is_hex_64(target_id) {
                return Err("Invalid identity".to_string());
            }
        }
        let guard = self.db.lock().map_err(|_| "operator database unavailable")?;
        let Some(conn) = guard.as_ref() else {
            return Ok(Vec::new());
        };
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<PlayerStatRow> {
            Ok(PlayerStatRow {
                id: row.get(0)?,
                name: row.get(1)?,
                matches: row.get(2)?,
                kills: row.get(3)?,
                deaths: row.get(4)?,
                points: row.get(5)?,
                last_seen: row.get(6)?,
            })
        };
        if let Some(target_id) = id {
            let mut stmt = conn
                .prepare(
                    "SELECT id,MAX(name) name,COUNT(*) matches,SUM(kills) kills,SUM(deaths) deaths,SUM(points) points,MAX(updated) lastSeen \
                     FROM scores WHERE id=?1 AND (kind IS NULL OR kind='player') GROUP BY id ORDER BY lastSeen DESC LIMIT 100",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![target_id], map_row)
                .map_err(|e| e.to_string())?;
            Ok(rows.filter_map(Result::ok).collect())
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id,MAX(name) name,COUNT(*) matches,SUM(kills) kills,SUM(deaths) deaths,SUM(points) points,MAX(updated) lastSeen \
                     FROM scores WHERE kind IS NULL OR kind='player' GROUP BY id ORDER BY lastSeen DESC LIMIT 100",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], map_row).map_err(|e| e.to_string())?;
            Ok(rows.filter_map(Result::ok).collect())
        }
    }

    /// Explicitly closes the underlying SQLite connection (`OperatorStore.close()`).
    pub fn close(&self) {
        let Ok(mut guard) = self.db.lock() else { return };
        if let Some(conn) = guard.take() {
            let _ = conn.close();
        }
    }
}

impl Drop for OperatorStore {
    fn drop(&mut self) {
        self.close();
    }
}

/// Loads or creates the 64-character hex bearer token in `<dir>/operator-token`
/// with mode `0600` (`operatorHandler`).
pub fn operator_token(dir: &Path) -> Result<String, String> {
    fs::create_dir_all(dir).map_err(|e| format!("failed to create state dir: {e}"))?;
    let file = dir.join("operator-token");
    match bfe_content::files::read_text(&file, 8192) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("cannot read operator token: {e}")),
        Err(_) => {},
        Ok(existing) => {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&file, fs::Permissions::from_mode(0o600));
                }
                return Ok(trimmed.to_string());
            }
        }
    }
    let bytes = random::<32>().map_err(|e| e.to_string())?;
    let mut token = String::with_capacity(64);
    for b in bytes {
        token.push_str(&format!("{b:02x}"));
    }
    write_mode_600(&file, token.as_bytes())?;
    Ok(token)
}

/// Constant-time comparison of the HTTP `Authorization` header against
/// `"Bearer <expected_token>"` (`timingSafeEqual(auth, token)` in `operatorHandler`).
fn check_auth(header: Option<&str>, expected_token: &str) -> bool {
    let Some(header) = header else {
        return false;
    };
    let expected = format!("Bearer {expected_token}");
    let a = header.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Callback interface implemented by the running service (`serve`)
/// to answer `/healthz` probes and `/admin` control commands.
pub trait OperatorControl: Send + Sync {
    /// Current service lifecycle state (`"setup"`, `"loading"`, `"running"`, or `"fault"`).
    fn status(&self) -> String;
    /// Latest simulation tick reported by the active battle world.
    fn tick(&self) -> u64;
    /// Live 60 Hz world-loop tick for `/healthz`, or `None` to report [`Self::tick`].
    fn health_tick(&self) -> Option<u32> {
        None
    }
    /// Whether the running battle is waiting for players before starting.
    fn waiting_for_players(&self) -> bool {
        false
    }
    /// Service start timestamp in milliseconds since Unix epoch.
    fn started_at(&self) -> u64;
    /// Latest fault message, or `None` when healthy.
    fn error(&self) -> Option<String>;
    /// What the owner should put right while the server runs (`crate::stale_data`).
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
    /// Whether the server has a running, admitted multiplayer world ready for joins.
    fn multiplayer_ready(&self) -> bool;
    /// Active `NETWORK_CONTRACT` object (or `Value::Null` before the world is ready).
    fn network_contract(&self) -> Value;
    /// Connected player summaries (`id`, `name`, `address`, `rtt`, `droppedInputs`, `net`).
    fn players(&self) -> Vec<Value>;
    /// Transport-level counters (`received`, `sent`, `sessionsActive`, etc.), optionally reset.
    fn transport_metrics(&self, reset: bool) -> Option<Value>;
    /// How players reach the server (see `online_server::reachability_json`); `null` while it
    /// is not listed online (a network-only server, or before its online service starts).
    fn network(&self) -> Value {
        Value::Null
    }
    /// Change future tunnel offers only on a running external server.
    fn set_tunnel_offers(&self, _enabled: bool) -> Result<(), String> {
        Err("No online tunnel configured".into())
    }
    /// Kicks a connected player by 64-character hex identity with a reason string.
    fn kick(&self, id: &str, reason: &str);
    /// Kicks one connection of a player: `false` when that connection (`number`, never given
    /// twice while the server runs) has gone, even if the same player is back on a new one.
    fn kick_connection(&self, _id: &str, _number: u32, _reason: &str) -> bool {
        false
    }
    /// The battle running and those around it (`Null` between battles).
    fn battle(&self) -> Value {
        Value::Null
    }
    /// Changes the battle: `step` of the battle `seen` (its `match`), refused once that battle has
    /// ended or another change is on its way, so a request sent twice acts once.
    fn change_battle(&self, _step: &str, _entry: Option<&str>, _seen: &str) -> Result<Value, String> {
        Err("No running match to change".into())
    }
    /// Broadcasts a server-wide administrative chat message (`admin: true`).
    fn announce(&self, text: &str);
    /// Triggers a battle restart on the current map rotation entry (`RESTART_DELAY_MS = 3000`).
    fn restart(&self) -> Result<(), String>;
    /// Check occupancy and, if requested, close admission before initiating shutdown.
    fn idle_for_update(&self, _stop: bool) -> bool {
        false
    }
    /// Initiates graceful server shutdown.
    fn stop(&self);
}

/// Loopback TCP HTTP listener serving `POST /admin` and `GET /healthz`
/// (`operatorHandler` and `createServer`).
pub struct OperatorHttpServer {
    /// Bound loopback TCP port (`PORT` env var or `18450`).
    pub port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl OperatorHttpServer {
    /// Binds `127.0.0.1:<port>` and spawns the operator HTTP accept loop
    /// (`operatorHandler` in `src/operator.js` + `serve`).
    pub fn start(
        port: u16,
        dir: &Path,
        store: Arc<OperatorStore>,
        control: Arc<dyn OperatorControl>,
    ) -> Result<Self, String> {
        let token = operator_token(dir)?;
        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let listener = TcpListener::bind(bind_addr)
            .map_err(|e| format!("failed to bind operator server on {bind_addr}: {e}"))?;
        let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let _ = listener.set_nonblocking(true);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // Blocking like on Linux: Windows passes the listener's non-blocking mode on.
                        let _ = stream.set_nonblocking(false);
                        let _ = handle_operator_connection(stream, &token, &store, &control);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port: actual_port,
            stop,
            thread: Some(thread),
        })
    }

    /// Stops the HTTP listener thread and closes the loopback socket.
    pub fn close(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(
            &SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port),
            Duration::from_millis(50),
        );
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for OperatorHttpServer {
    fn drop(&mut self) {
        self.close();
    }
}

/// Handles one HTTP request on the loopback operator socket:
/// - `GET /healthz`: unauthenticated readiness/health JSON (`serve`).
/// - `POST /admin`: bearer-authenticated JSON command (`operatorHandler`).
/// - Any other path: `404 Not Found`.
fn handle_operator_connection(
    mut stream: TcpStream,
    token: &str,
    store: &Arc<OperatorStore>,
    control: &Arc<dyn OperatorControl>,
) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = bfe_transport::tcp::read_before(&mut stream, &mut chunk, deadline)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16384 {
            return write_json_response(&mut stream, 400, &json!({"error": "Request too large"}));
        }
    };
    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let url = parts.next().unwrap_or_default();

    let mut auth_header: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("authorization") {
                auth_header = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("content-type") {
                content_type = Some(val.to_string());
            } else if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
        }
    }

    if url != "/admin" {
        if url != "/healthz" {
            stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return Ok(());
        }
        // Mirrors the `/healthz` handler in `serve()`:
        // returns HTTP 200 when `status == "running" || status == "setup"`, else HTTP 503.
        // Importantly, `multiplayerReady` is `true` only when `control.multiplayer_ready()` is `true`
        // (which requires `NativeWorldHost` to have admitted a real world via `Context::world_admit`).
        let status = control.status();
        let http_status = if status == "running" || status == "setup" {
            200
        } else {
            503
        };
        // `ok` is what the dedicated server updater of earlier releases waits for.
        let tick = control
            .health_tick()
            .map_or_else(|| json!(control.tick()), |t| json!(t));
        let payload = json!({
            "ok": status != "fault",
            "service": "bfeserver",
            "status": status,
            "tick": tick,
            "waitingForPlayers": control.waiting_for_players(),
            "error": control.error(),
            "warnings": control.warnings(),
            "multiplayerReady": control.multiplayer_ready(),
            "networkContract": control.network_contract(),
        });
        return write_json_response(&mut stream, http_status, &payload);
    }

    // Verify `Authorization: Bearer <token>` in constant time (`timingSafeEqual`).
    if !check_auth(auth_header.as_deref(), token) {
        return write_json_response(&mut stream, 401, &json!({"error": "Unauthorized"}));
    }

    if method != "POST"
        || !content_type
            .as_deref()
            .is_some_and(|ct| ct == "application/json")
    {
        return write_json_response(&mut stream, 400, &json!({"error": "JSON POST required"}));
    }

    // Enforce the 4096-byte request body cap from `operatorHandler`.
    let body_start = header_end + 4;
    if content_length > 4096 || buf.len().saturating_sub(body_start) > 4096 {
        return write_json_response(&mut stream, 400, &json!({"error": "Request too large"}));
    }
    while buf.len() < body_start + content_length {
        let n = bfe_transport::tcp::read_before(&mut stream, &mut chunk, deadline)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() - body_start > 4096 {
            return write_json_response(&mut stream, 400, &json!({"error": "Request too large"}));
        }
    }
    let body_bytes = if content_length > 0 && buf.len() >= body_start + content_length {
        &buf[body_start..body_start + content_length]
    } else {
        &buf[body_start..]
    };

    let Ok(cmd) = serde_json::from_slice::<Value>(body_bytes) else {
        return write_json_response(&mut stream, 400, &json!({"error": "Invalid JSON"}));
    };
    if !cmd.is_object() {
        return write_json_response(&mut stream, 400, &json!({"error": "Invalid request"}));
    }

    match execute_admin_command(&cmd, store, control) {
        Ok(response) => write_json_response(&mut stream, 200, &response),
        Err(err) => write_json_response(&mut stream, 400, &json!({"error": err})),
    }
}

/// A kick of a connection that has gone.
pub const PLAYER_LEFT: &str = "That player has already left.";

/// Dispatches a parsed `/admin` JSON command (`handleOperator`).
///
/// Supported actions include `status`, `tunnel-offers`, `idle`, `stop-if-empty`, `stop`, `restart`, `change-battle`, `stats`, `metrics`,
/// `reset-metrics`, `unban`, `ban`, `kick`, and `message`.
pub fn execute_admin_command(
    cmd: &Value,
    store: &Arc<OperatorStore>,
    control: &Arc<dyn OperatorControl>,
) -> Result<Value, String> {
    let action = cmd
        .get("action")
        .or_else(|| cmd.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    // The in-battle menu belongs to the match it joined. A later service can
    // reuse both the hosting port and the connection numbers of its predecessor.
    if matches!(action, "kick" | "stop") {
        if let Some(seen) = cmd.get("match") {
            if !seen.is_string() || control.battle()["match"] != *seen {
                return Err("That battle is over. Look at the server again before changing it.".into());
            }
        }
    }
    match action {
        "status" => Ok(json!({
            // A successful operator request is independent of world readiness.
            "ok": true,
            "status": control.status(),
            "multiplayerReady": control.multiplayer_ready(),
            "waitingForPlayers": control.waiting_for_players(),
            "tick": control.tick(),
            "warnings": control.warnings(),
            "pid": std::process::id(),
            "startedAt": control.started_at(),
            "localStoreOpen": store.is_open(),
            "reportsReady": crate::players::reports_ready(),
            "bans": store.bans(),
            "players": control.players(),
            "transport": control.transport_metrics(false),
            "network": control.network(),
            "battle": control.battle(),
        })),
        "tunnel-offers" => {
            let enabled = cmd.get("enabled").and_then(Value::as_bool).ok_or("enabled must be a boolean")?;
            control.set_tunnel_offers(enabled)?;
            store.audit("tunnel-offers", None, if enabled { "resumed" } else { "paused" });
            Ok(json!({"ok": true, "tunnelOffersEnabled": enabled}))
        }
        "idle" | "stop-if-empty" => {
            // A supervisor may only switch the exact child it is watching.
            if cmd["pid"] != std::process::id() {
                return Err("The server process has changed".into());
            }
            Ok(json!({"ok": true, "idle": control.idle_for_update(action == "stop-if-empty")}))
        }
        "stop" => {
            control.stop();
            Ok(json!({"ok": true}))
        }
        "restart" => {
            control.restart()?;
            store.audit("restart", None, "");
            Ok(json!({"ok": true}))
        }
        "change-battle" => {
            let text = |name: &str| cmd.get(name).and_then(Value::as_str);
            let step = text("step").unwrap_or_default();
            let entry = text("entry");
            let changed = control.change_battle(step, entry, text("match").unwrap_or_default())?;
            store.audit("change-battle", None, &format!("{step} {}", entry.unwrap_or_default()));
            Ok(changed)
        }
        "stats" => {
            let id = cmd.get("id").and_then(Value::as_str);
            let players = store.stats(id)?;
            Ok(json!({"players": players}))
        }
        "reports" | "resolve-report" => {
            let db = store.db.lock().map_err(|_| "operator database unavailable")?;
            let conn = db.as_ref().ok_or("operator database closed")?;
            let number = cmd.get("number").map(|n| n.as_u64().and_then(|v| u32::try_from(v).ok())
                .filter(|n| *n != 0).ok_or("invalid report number")).transpose()?;
            if action == "reports" { return crate::review::list(conn, number).map_err(|e| e.to_string()); }
            crate::review::resolve(conn, number.ok_or("missing report number")?,
                cmd.get("decision").and_then(Value::as_str).unwrap_or_default())
        }
        "metrics" | "reset-metrics" => {
            let metrics = control
                .transport_metrics(action == "reset-metrics")
                .ok_or_else(|| "World metrics are not enabled".to_string())?;
            Ok(metrics)
        }
        "unban" => {
            let id = cmd.get("id").and_then(Value::as_str).unwrap_or("");
            store.unban(id)?;
            Ok(json!({"ok": true}))
        }
        "ban" => {
            let id = cmd.get("id").and_then(Value::as_str).unwrap_or("");
            let hours = cmd
                .get("hours")
                .and_then(Value::as_f64)
                .or_else(|| cmd.get("minutes").and_then(Value::as_f64).map(|m| m / 60.0))
                .unwrap_or(f64::NAN);
            let reason = cmd.get("reason").and_then(Value::as_str).unwrap_or("");
            store.ban(id, hours, reason)?;
            control.kick(id, reason);
            Ok(json!({"ok": true}))
        }
        "kick" => {
            let id = cmd.get("id").and_then(Value::as_str).unwrap_or("");
            if !is_hex_64(id) {
                return Err("Invalid identity".to_string());
            }
            let reason = cmd.get("reason").and_then(Value::as_str).unwrap_or("");
            if let Some(connection) = cmd.get("connection") {
                let number = connection.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("Invalid connection")?;
                if !control.kick_connection(id, number, reason) {
                    return Err(PLAYER_LEFT.to_string());
                }
                store.audit("kick", Some(id), reason);
                return Ok(json!({"ok": true}));
            }
            store.audit("kick", Some(id), reason);
            control.kick(id, reason);
            Ok(json!({"ok": true}))
        }
        "message" => {
            let Some(text) = cmd.get("text").and_then(Value::as_str) else {
                return Err("Invalid message".to_string());
            };
            if text.trim().is_empty() || text.chars().count() > 240 {
                return Err("Invalid message".to_string());
            }
            control.announce(text);
            Ok(json!({"ok": true}))
        }
        _ => Err("Unknown operator command".to_string()),
    }
}

/// Formats and writes an HTTP/1.1 JSON response with `Cache-Control: no-store`.
fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    payload: &Value,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)?;
    Ok(())
}

/// Sends an authenticated JSON command to `http://127.0.0.1:<port>/admin` using the
/// bearer token from `<dir>/operator-token` (`export async function operatorRequest`).
pub fn operator_request(dir: &Path, value: &Value, port: u16) -> Result<Value, String> {
    let token_raw = bfe_content::files::read_text(&dir.join("operator-token"), 8192)
        .map_err(|e| format!("failed to read operator-token: {e}"))?;
    let token = token_raw.trim();
    let body = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .map_err(|e| format!("failed to connect to operator server on {addr}: {e}"))?;
    stream.set_write_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let host = Ipv4Addr::LOCALHOST;
    write!(
        stream,
        "POST /admin HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    stream.write_all(&body).map_err(|e| e.to_string())?;
    let resp = bfe_transport::tcp::read_reply(&mut stream, std::time::Instant::now() + Duration::from_secs(10), 1024 * 1024)
        .map_err(|e| e.to_string())?;
    let Some(pos) = resp.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("invalid HTTP response from operator server".to_string());
    };
    let header_str = String::from_utf8_lossy(&resp[..pos]);
    let status_code = header_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(500);
    let parsed: Value = serde_json::from_slice(&resp[pos + 4..])
        .map_err(|e| format!("invalid operator JSON: {e}"))?;
    if status_code >= 400 {
        let err = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Operator request failed");
        return Err(err.to_string());
    }
    Ok(parsed)
}

#[cfg(unix)]
fn restrict_side_files(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::Permissions::from_mode(0o600);
    for name in ["operator.sqlite-wal", "operator.sqlite-shm"] {
        let _ = fs::set_permissions(dir.join(name), mode.clone());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn broken_report_schema_cannot_disable_local_bans() {
        let dir = std::env::temp_dir().join(format!("bfe-op-review-{}", std::process::id()));
        let key = "b".repeat(64);
        let store = OperatorStore::open(&dir).unwrap();
        store.ban(&key, 1., "local").unwrap();
        store.close();
        let db = Connection::open(dir.join("operator.sqlite")).unwrap();
        db.execute_batch("DROP TABLE reports; CREATE TABLE reports(unrelated TEXT);").unwrap();
        drop(db);
        let reopened = OperatorStore::open(&dir).unwrap();
        assert!(reopened.is_open());
        assert!(reopened.banned(&key));
        reopened.close();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn operator_sqlite_and_wal_side_files_are_owner_only() {
        let dir = std::env::temp_dir().join(format!("bfe-op-mode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let id = "a".repeat(64);
        let mode_of = |name: &str| {
            fs::metadata(dir.join(name))
                .unwrap_or_else(|e| panic!("missing {name}: {e}"))
                .permissions()
                .mode()
                & 0o777
        };

        // Fresh state directory: SQLite opens in WAL mode and creates `-wal` and `-shm` owner-only.
        let store = OperatorStore::open(&dir).expect("open fresh store");
        assert!(store.is_open());
        assert!(store.ban(&id, 1.0, "test").is_ok());
        assert_eq!(mode_of("operator.sqlite"), 0o600);
        assert_eq!(mode_of("operator.sqlite-wal"), 0o600);
        assert_eq!(mode_of("operator.sqlite-shm"), 0o600);
        store.close();

        // Pre-existing permissive files (from an older install) are narrowed to owner-only on open.
        let wide = fs::Permissions::from_mode(0o644);
        for name in ["operator.sqlite", "operator.sqlite-wal", "operator.sqlite-shm"] {
            let path = dir.join(name);
            if !path.exists() {
                fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path).unwrap();
            }
            fs::set_permissions(&path, wide.clone()).unwrap();
            assert_eq!(mode_of(name), 0o644);
        }
        let reopened = OperatorStore::open(&dir).expect("reopen store");
        assert!(reopened.is_open());
        assert!(reopened.ban(&"b".repeat(64), 1.0, "test").is_ok());
        assert_eq!(mode_of("operator.sqlite"), 0o600);
        assert_eq!(mode_of("operator.sqlite-wal"), 0o600);
        assert_eq!(mode_of("operator.sqlite-shm"), 0o600);
        reopened.close();
        let _ = fs::remove_dir_all(&dir);
    }
}
