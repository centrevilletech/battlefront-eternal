//! Discord local IPC rich-presence client (`discord-ipc-0..9`).
//!
//! Mirrors the desktop host (`OP`, `MAX_FRAME`, `encodeFrame`,
//! `FrameReader`, `SANDBOXES`, `socketCandidates`, `presentSockets`, `DiscordPresence`)
//! and the desktop host (`DISCORD_APPLICATION_ID`).
//!
//! Speaks Discord's length-prefixed framing protocol (`[opcode: u32 LE][length: u32 LE][json]`)
//! over Unix domain sockets on Linux/macOS and named pipes (`\\.\pipe\discord-ipc-N`)
//! on Windows.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::watch,
    time::{timeout, timeout_at, Instant},
};

use serde_json::{json, Value};

pub use crate::presence::activity::DISCORD_APPLICATION_ID as DEFAULT_DISCORD_CLIENT_ID;

/// Discord IPC frame opcode: initial handshake (`0`).
///
/// Mirrors `OP.HANDSHAKE` in the desktop host.
pub const OP_HANDSHAKE: u32 = 0;

/// Discord IPC frame opcode: standard JSON command/event frame (`1`).
///
/// Mirrors `OP.FRAME` in the desktop host.
pub const OP_FRAME: u32 = 1;

/// Discord IPC frame opcode: close frame (`2`).
///
/// Mirrors `OP.CLOSE` in the desktop host.
pub const OP_CLOSE: u32 = 2;

/// Discord IPC frame opcode: ping frame (`3`).
///
/// Mirrors `OP.PING` in the desktop host.
pub const OP_PING: u32 = 3;

/// Discord IPC frame opcode: pong frame (`4`).
///
/// Mirrors `OP.PONG` in the desktop host.
pub const OP_PONG: u32 = 4;

/// Maximum Discord IPC frame payload size (`64 KiB`).
///
/// Mirrors `MAX_FRAME` in the desktop host.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Relative sandbox subdirectories searched under each runtime base directory
/// for Discord, Vesktop, Legcord, and Discord Canary.
///
/// Mirrors `SANDBOXES` in the desktop host.
pub const SANDBOXES: &[&str] = &[
    "",
    "app/com.discordapp.Discord",
    ".flatpak/com.discordapp.Discord/xdg-run",
    "snap.discord",
    ".flatpak/dev.vencord.Vesktop/xdg-run",
    ".flatpak/app.legcord.Legcord/xdg-run",
    "app/com.discordapp.DiscordCanary",
    ".flatpak/com.discordapp.DiscordCanary/xdg-run",
    "snap.discord-canary",
];

/// Decoded Discord IPC frame returned by [`decode_frames`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedDiscordFrame {
    /// Frame opcode (`0..=4`).
    pub op: u32,
    /// Parsed JSON payload.
    pub data: Value,
}

/// Result of decoding a stream buffer via [`decode_frames`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeFramesResult {
    /// Complete frames decoded from the front of the buffer.
    pub frames: Vec<DecodedDiscordFrame>,
    /// Unconsumed trailing bytes belonging to an incomplete frame.
    pub rest: Vec<u8>,
}

/// Encodes a Discord IPC frame with an 8-byte little-endian header
/// (`[op: u32 LE][byte_len: u32 LE]`) followed by the UTF-8 JSON body.
///
/// Mirrors `encodeFrame` in the desktop host.
pub fn encode_frame(op: u32, payload: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// Decodes zero or more complete Discord IPC frames from `buffer`.
///
/// Returns an error if a frame declares a length exceeding [`MAX_FRAME_BYTES`].
/// Mirrors `FrameReader.push` in the desktop host.
pub fn decode_frames(buffer: &[u8]) -> Result<DecodeFramesResult, String> {
    let mut frames = Vec::new();
    let mut offset = 0usize;

    // Each Discord IPC frame starts with 4-byte LE opcode + 4-byte LE byte length.
    while offset + 8 <= buffer.len() {
        let op = u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap());
        let len = u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(format!("Discord frame of {} bytes", len));
        }
        // Wait for the rest of the frame if the stream buffer is only partially received.
        if offset + 8 + len > buffer.len() {
            break;
        }
        let raw_slice = &buffer[offset + 8..offset + 8 + len];
        offset += 8 + len;
        if let Ok(data) = serde_json::from_slice::<Value>(raw_slice) {
            frames.push(DecodedDiscordFrame { op, data });
        }
    }

    Ok(DecodeFramesResult {
        frames,
        rest: buffer[offset..].to_vec(),
    })
}

/// Enumerates candidate Discord IPC socket/pipe paths (`discord-ipc-0..9`) across
/// Windows named pipes, `XDG_RUNTIME_DIR`, Flatpak/Snap sandboxes ([`SANDBOXES`]), and `/tmp`.
///
/// Mirrors `socketCandidates` in the desktop host.
pub fn candidate_ipc_paths(
    platform: &str,
    env: &BTreeMap<String, String>,
    uid: Option<u32>,
) -> Vec<String> {
    // On Windows, Discord listens on named pipes `\\?\pipe\discord-ipc-0..9`
    // (as well as `\\.\pipe\discord-ipc-0..9`).
    if platform == "win32" || platform == "windows" {
        return (0..10)
            .map(|i| format!("\\\\.\\pipe\\discord-ipc-{}", i))
            .collect();
    }

    // On Linux and macOS, check XDG_RUNTIME_DIR (or /run/user/<uid>), TMPDIR, TMP, TEMP, and /tmp.
    let mut dirs = Vec::new();
    if let Some(xdg) = env.get("XDG_RUNTIME_DIR").filter(|s| !s.is_empty()) {
        dirs.push(PathBuf::from(xdg.trim_end_matches('/')));
    } else if platform == "linux" {
        if let Some(u) = uid {
            dirs.push(PathBuf::from(format!("/run/user/{}", u)));
        }
    }
    for key in ["TMPDIR", "TMP", "TEMP"] {
        if let Some(val) = env.get(key).filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(val.trim_end_matches('/')));
        }
    }
    dirs.push(PathBuf::from("/tmp"));

    let mut seen_dirs = std::collections::BTreeSet::new();
    let mut unique_dirs = Vec::new();
    for d in dirs {
        let s = d.to_string_lossy().into_owned();
        if seen_dirs.insert(s) {
            unique_dirs.push(d);
        }
    }

    let mut seen_out = std::collections::BTreeSet::new();
    let mut candidates = Vec::new();
    for dir in unique_dirs {
        for sub in SANDBOXES {
            let base = if sub.is_empty() {
                dir.clone()
            } else {
                dir.join(sub)
            };
            for i in 0..10 {
                // Format Unix domain socket paths with forward slashes regardless of host OS.
                let candidate = base
                    .join(format!("discord-ipc-{}", i))
                    .to_string_lossy()
                    .replace('\\', "/");
                if seen_out.insert(candidate.clone()) {
                    candidates.push(candidate);
                }
            }
        }
    }
    candidates
}

/// Filters `candidates` down to Unix domain sockets that currently exist on disk.
///
/// Mirrors `presentSockets` in the desktop host.
pub fn present_sockets(candidates: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for file in candidates {
        if let Ok(meta) = fs::metadata(file) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                if meta.file_type().is_socket() {
                    found.push(file.clone());
                }
            }
            #[cfg(not(unix))]
            {
                let _ = meta;
                found.push(file.clone());
            }
        }
    }
    found
}

/// Builds a `SET_ACTIVITY` command frame payload for the given PID and formatted activity.
///
/// Mirrors the `SET_ACTIVITY` frame built in `DiscordPresence.pump` in
/// the desktop host.
pub fn build_set_activity_frame(pid: u32, activity: Option<&Value>, nonce: &str) -> Vec<u8> {
    let mut payload = json!({"cmd": "SET_ACTIVITY", "args": {"pid": pid}, "nonce": nonce});
    if let Some(activity) = activity {
        payload["args"]["activity"] = activity.clone();
    }
    encode_frame(OP_FRAME, &payload)
}

/// A one-shot exchange for synchronous callers. The game uses [`DiscordPublisher`]
/// to keep the session alive and keep IPC off the window thread.
pub fn try_publish_discord_activity(
    client_id: &str,
    activity: Option<&Value>,
    platform: &str,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    let paths = paths(platform, env);
    runtime().map_err(|e| e.to_string())?.block_on(async {
        let (mut stream, path) = connect(&paths, client_id)
            .await
            .map_err(|e| e.to_string())?;
        publish(&mut stream, activity, "bfe-presence-1")
            .await
            .map_err(|e| e.to_string())?;
        Ok(path.to_owned())
    })
}

fn paths(platform: &str, env: &BTreeMap<String, String>) -> Vec<String> {
    // SAFETY: `libc::getuid` is a thread-safe POSIX syscall that takes no arguments,
    // reads no user memory, and is always sound to call on Unix targets.
    #[cfg(unix)]
    let uid = Some(unsafe { libc::getuid() });
    #[cfg(not(unix))]
    let uid = None;
    candidate_ipc_paths(platform, env, uid)
}

#[cfg(windows)]
type Socket = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type Socket = tokio::net::UnixStream;
type Stream = BufReader<Socket>;

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const UPDATE_INTERVAL: Duration = Duration::from_secs(4);
const FIRST_RETRY: Duration = Duration::from_secs(5);

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
}

async fn open(path: &str) -> io::Result<Socket> {
    // Another program can be shaking hands at this moment (ERROR_PIPE_BUSY): wait for the next free
    // instance. The caller's timeout bounds the wait.
    #[cfg(windows)]
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(Duration::from_millis(50)).await,
            result => return result,
        }
    }
    #[cfg(unix)]
    Socket::connect(path).await
}

// Read precisely one frame. READY can be split across reads or share a read
// with the next event. Never allocate based on an unchecked peer length.
async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<DecodedDiscordFrame> {
    let op = stream.read_u32_le().await?;
    let len = stream.read_u32_le().await? as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len];
    stream.read_exact(&mut body).await?;
    let data = serde_json::from_slice(&body)?;
    Ok(DecodedDiscordFrame { op, data })
}

async fn receive(stream: &mut Stream) -> io::Result<Option<Value>> {
    let DecodedDiscordFrame { op, data } = read_frame(stream).await?;
    match op {
        OP_PING => stream.write_all(&encode_frame(OP_PONG, &data)).await?,
        OP_PONG => {}
        OP_CLOSE if data["code"] == 4000 || data["code"] == 4004 => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Discord refused the application or protocol version",
            ))
        }
        OP_FRAME if data["evt"] != "ERROR" => return Ok(Some(data)),
        _ => return Err(io::ErrorKind::ConnectionAborted.into()),
    }
    Ok(None)
}

async fn handshake(path: &str, client_id: &str) -> io::Result<Stream> {
    // An unusable candidate (including a Unix path too long for a socket)
    // is not an explicit application refusal from Discord.
    let socket = open(path).await.map_err(|_| io::ErrorKind::NotConnected)?;
    let mut stream = BufReader::new(socket);
    stream
        .write_all(&encode_frame(
            OP_HANDSHAKE,
            &json!({"v": 1, "client_id": client_id}),
        ))
        .await?;
    loop {
        if let Some(event) = receive(&mut stream).await? {
            if event["cmd"] == "DISPATCH" && event["evt"] == "READY" {
                return Ok(stream);
            }
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

async fn connect<'a>(paths: &'a [String], client_id: &str) -> io::Result<(Stream, &'a str)> {
    for path in paths {
        match timeout(IPC_TIMEOUT, handshake(path, client_id)).await {
            Ok(Ok(stream)) => return Ok((stream, path)),
            Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidInput => return Err(e),
            _ => continue,
        }
    }
    Err(io::ErrorKind::NotConnected.into())
}

async fn publish(stream: &mut Stream, activity: Option<&Value>, nonce: &str) -> io::Result<()> {
    timeout(IPC_TIMEOUT, async {
        stream
            .write_all(&build_set_activity_frame(
                std::process::id(),
                activity,
                nonce,
            ))
            .await?;
        loop {
            if let Some(reply) = receive(stream).await? {
                if reply["cmd"] == "SET_ACTIVITY" && reply["nonce"] == nonce {
                    return Ok(());
                }
            }
        }
    })
    .await?
}

/// The game replaces a single pending value on scene or preference changes.
/// An idle connection still answers pings and notices a Discord restart.
#[derive(Default)]
pub struct DiscordPublisher {
    sender: Option<watch::Sender<Option<Value>>>,
    connected: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl DiscordPublisher {
    /// Queue the newest activity, or immediately request a clear when disabled.
    pub fn set(&mut self, activity: Option<Value>) {
        if let Some(sender) = &self.sender {
            // Several menu screens can have exactly the same public activity.
            if *sender.borrow() != activity {
                let _ = sender.send(activity);
            }
        } else if activity.is_some() {
            let (sender, updates) = watch::channel(activity);
            let connected = self.connected.clone();
            let worker = std::thread::Builder::new()
                .name("bfe-discord".into())
                .spawn(move || {
                    let id = std::env::var("BFE_DISCORD_APP_ID")
                        .unwrap_or_else(|_| DEFAULT_DISCORD_CLIENT_ID.into());
                    if id.is_empty() {
                        return;
                    }
                    let env = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
                        .into_iter()
                        .filter_map(|key| std::env::var(key).ok().map(|value| (key.into(), value)))
                        .collect();
                    let paths = paths(std::env::consts::OS, &env);
                    if let Ok(runtime) = runtime() {
                        runtime.block_on(run(updates, &paths, &id, &connected));
                    }
                });
            if let Ok(worker) = worker {
                self.sender = Some(sender);
                self.worker = Some(worker);
            }
        }
    }

    /// True only after Discord has acknowledged an activity on this connection.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }
}

impl Drop for DiscordPublisher {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(None);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn run(
    mut updates: watch::Receiver<Option<Value>>,
    paths: &[String],
    id: &str,
    connected: &AtomicBool,
) {
    let mut retry = FIRST_RETRY;
    while updates.wait_for(Option::is_some).await.is_ok() {
        // Off cancels discovery, even during a stalled handshake or a long backoff.
        let result = tokio::select! {
            _ = updates.wait_for(Option::is_none) => continue,
            result = connect(paths, id) => result,
        };
        match result {
            Ok((mut stream, _)) => {
                let cleared = session(&mut stream, &mut updates, connected).await.is_ok();
                if connected.swap(false, Ordering::Relaxed) {
                    retry = FIRST_RETRY;
                }
                if cleared {
                    continue;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => return,
            Err(_) => {}
        }
        if timeout(retry, updates.wait_for(Option::is_none))
            .await
            .is_ok()
        {
            retry = FIRST_RETRY;
        } else {
            retry = (retry * 2).min(Duration::from_secs(60));
        }
    }
}

async fn session(
    stream: &mut Stream,
    updates: &mut watch::Receiver<Option<Value>>,
    connected: &AtomicBool,
) -> io::Result<()> {
    let mut sequence = 0u32;
    loop {
        let activity = updates.borrow_and_update().clone();
        if activity.is_none() && sequence == 0 {
            return Ok(());
        }
        sequence = sequence.wrapping_add(1);
        let next = Instant::now() + UPDATE_INTERVAL;
        publish(stream, activity.as_ref(), &format!("bfe-{sequence}")).await?;
        if activity.is_none() {
            return Ok(());
        }
        connected.store(true, Ordering::Relaxed);
        loop {
            tokio::select! {
                result = updates.changed() => {
                    if result.is_err() { return Ok(()); }
                    // Coalesce fast menu changes. Never delay a clear.
                    let _ = timeout_at(next, updates.wait_for(Option::is_none)).await;
                    break;
                }
                ready = stream.fill_buf() => {
                    if ready?.is_empty() { return Err(io::ErrorKind::UnexpectedEof.into()); }
                    timeout(IPC_TIMEOUT, receive(stream)).await??;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
