//! Master directory HTTP and WebSocket signaling client.

use std::io::Read;
use bfe_online::signal_socket::SignalSocket;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tungstenite::Message;
use ureq::config::{Config, IpFamily};
use ureq::Agent;

use crate::bans::BanRequester;
use crate::identity::ServerIdentity;

/// Maximum master HTTP response size (`1 << 20` bytes / 1 MiB, `requestOver`).
const MAX_RESPONSE_BYTES: u64 = 1 << 20;
/// Timeout for master HTTP requests (`timeout: 10000` ms).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Error returned by [`MasterClient::request`], preserving the HTTP status code when the master
/// answered with `>= 400` (`Object.assign(Error(...), { status: r.status })`).
///
/// Preserving `status` is essential for `OnlineServer.beat`, which only
/// marks an IP family (`4` or `6`) down for 10 minutes on network/routing failures (`!error.status`),
/// not on HTTP 4xx/5xx responses.
#[derive(Debug, Clone)]
pub struct MasterHttpError {
    pub message: String,
    pub status: Option<u16>,
}

impl std::fmt::Display for MasterHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for MasterHttpError {}

/// Parsed TURN server descriptor returned by [`MasterClient::credentials`]
/// (`MasterClient.credentials`).
///
/// Maps `turns:...` to `relayType = "TurnTls"`, `turn:...?transport=tcp` to `"TurnTcp"`, and
/// `turn:...?transport=udp` to `"TurnUdp"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayCredentialServer {
    pub hostname: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    #[serde(rename = "relayType")]
    pub relay_type: String,
}

/// Incoming WebSocket signaling envelope from `/v1/signal` (`this.emit("signal", JSON.parse(data))`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalEnvelope {
    #[serde(default)]
    pub from: String,
    #[serde(default, rename = "type")]
    pub msg_type: String,
    #[serde(default)]
    pub payload: String,
}

/// Event emitted by the `MasterClient` WebSocket reader thread to [`crate::online_server::OnlineServer`].
pub enum MasterEvent {
    /// Parsed signaling message (`"signal"` event).
    Signal(SignalEnvelope),
    /// WebSocket closed or faulted (`"disconnected"` event).
    Disconnected,
}

/// Client for the Battlefront Eternal master directory and signaling service
/// (`export class MasterClient`).
/// HTTP + WebSocket client for the BfE master directory and signaling service, porting
/// `MasterClient`.
pub struct MasterClient {
    base_url: String,
    identity: ServerIdentity,
    agent_any: Agent,
    agent_v4: Agent,
    agent_v6: Agent,
    pub signal_drops: Arc<AtomicU32>,
    ws_tx: Mutex<Option<SyncSender<String>>>,
    ws_stop: Arc<AtomicBool>,
    ws_thread: Mutex<Option<JoinHandle<()>>>,
}

impl MasterClient {
    /// Constructs a `MasterClient` (`constructor({ url, keys, noticeAccepted = false })`).
    ///
    /// Enforces:
    /// - `https:` scheme unless the hostname is loopback (`"master requires HTTPS"`).
    /// - `notice_accepted == true` (`"online notice must be accepted before connecting"`).
    pub fn new(
        url: &str,
        identity: ServerIdentity,
        notice_accepted: bool,
    ) -> Result<Self, String> {
        let base_url = url.trim().trim_end_matches('/').to_string();
        let (scheme, host) = parse_scheme_and_host(&base_url)?;
        let loopback_v4 = std::net::Ipv4Addr::LOCALHOST.to_string();
        if scheme != "https" && host != loopback_v4 && host != "localhost" && host != "[::1]" {
            return Err("master requires HTTPS".to_string());
        }
        // Plain http only to a loopback directory (tests and local rigs); every other one is https only.
        let https = scheme == "https";
        if !notice_accepted {
            return Err("online notice must be accepted before connecting".to_string());
        }
        Ok(Self {
            base_url,
            identity,
            agent_any: build_agent(IpFamily::Any, https),
            agent_v4: build_agent(IpFamily::Ipv4Only, https),
            agent_v6: build_agent(IpFamily::Ipv6Only, https),
            signal_drops: Default::default(),
            ws_tx: Mutex::new(None),
            ws_stop: Arc::new(AtomicBool::new(false)),
            ws_thread: Mutex::new(None),
        })
    }

    /// Returns the server's 64-character hex identity (`this.id = keyId(keys.publicKey)`).
    pub fn id(&self) -> &str {
        &self.identity.id
    }

    /// Returns the normalized base URL of the master server.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Sends an Ed25519-signed HTTP request to `path` on the master server (`request` and
    /// `requestOver`).
    pub fn request(
        &self,
        path: &str,
        method: &str,
        value: Option<&Value>,
        family: u8,
    ) -> Result<Value, MasterHttpError> {
        let (status, kind, raw) = self.exchange(path, method, value, family)?;
        if raw.trim().is_empty() {
            return Ok(serde_json::json!({}));
        }
        // An answer that is not the directory's JSON (a page of something in front of it) is
        // told as what it is, with its status: never as the parser's words alone.
        serde_json::from_str(&raw).map_err(|_| MasterHttpError {
            message: not_json(status, &kind, &raw),
            status: Some(status),
        })
    }

    /// Like [`Self::request`], returning the response body as received.
    pub fn request_text(
        &self,
        path: &str,
        method: &str,
        value: Option<&Value>,
        family: u8,
    ) -> Result<String, MasterHttpError> {
        self.exchange(path, method, value, family).map(|(_, _, raw)| raw)
    }

    /// One signed request: the answer's status, content type and body. An answer of 400 or
    /// more, and a redirect (never followed), is an error that keeps its status.
    fn exchange(
        &self,
        path: &str,
        method: &str,
        value: Option<&Value>,
        family: u8,
    ) -> Result<(u16, String, String), MasterHttpError> {
        let body = match value {
            Some(v) => serde_json::to_string(v).map_err(|e| MasterHttpError {
                message: e.to_string(),
                status: None,
            })?,
            None => String::new(),
        };
        // Sign `<METHOD>\n<path>\n<timestamp>\n<nonce>\n<sha256(body)>` (`headers`).
        let signed = self
            .identity
            .headers(method, path, &body)
            .map_err(|e| MasterHttpError {
                message: e,
                status: None,
            })?;
        let url = format!("{}{}", self.base_url, path);
        let agent = match family {
            4 => &self.agent_v4,
            6 => &self.agent_v6,
            _ => &self.agent_any,
        };

        let response_res = match method.to_ascii_uppercase().as_str() {
            "GET" => {
                let mut req = agent.get(&url).header("content-type", "application/json");
                for (k, v) in signed {
                    req = req.header(k, &v);
                }
                req.call()
            }
            "DELETE" => {
                let mut req = agent
                    .delete(&url)
                    .header("content-type", "application/json");
                for (k, v) in signed {
                    req = req.header(k, &v);
                }
                req.call()
            }
            "PUT" => {
                let mut req = agent.put(&url).header("content-type", "application/json");
                for (k, v) in signed {
                    req = req.header(k, &v);
                }
                req.send(body.as_bytes())
            }
            _ => {
                let mut req = agent.post(&url).header("content-type", "application/json");
                for (k, v) in signed {
                    req = req.header(k, &v);
                }
                req.send(body.as_bytes())
            }
        };

        let mut response = response_res.map_err(|e| {
            let text = e.to_string();
            MasterHttpError {
                message: if text.to_ascii_lowercase().contains("redirect") {
                    format!("the directory's address answered with a redirect, not followed ({text}): check the directory address")
                } else {
                    text
                },
                status: None,
            }
        })?;

        // Enforce the 1 MiB response body cap (`size > 1 << 20` in `requestOver`).
        let status = response.status().as_u16();
        let kind = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|v| bfe_online::text::display_text(v, 60))
            .unwrap_or_default();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(|v| bfe_online::text::display_text(v, 120));
        let mut reader = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .reader();
        let mut raw = String::new();
        reader.read_to_string(&mut raw).map_err(|e| MasterHttpError {
            message: if e.to_string().to_ascii_lowercase().contains("limit") {
                "master response too large".to_string()
            } else {
                e.to_string()
            },
            status: None,
        })?;

        // Preserve `status` on HTTP >= 400 so `OnlineServer.beat` can distinguish HTTP rejections from family routing errors.
        // An answer that is not the directory's JSON keeps its status too: it is an answer, not a
        // network failure.
        if status >= 400 {
            let parsed: Value = if raw.trim().is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&raw).map_err(|_| MasterHttpError {
                    message: not_json(status, &kind, &raw),
                    status: Some(status),
                })?
            };
            let err_msg = parsed
                .get("error")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("master HTTP {status}"));
            return Err(MasterHttpError {
                message: err_msg,
                status: Some(status),
            });
        }
        // A redirect is never followed (the request is signed for this directory only): it is
        // not an answer, whatever its body.
        if (300..400).contains(&status) {
            return Err(MasterHttpError {
                message: match location {
                    Some(to) => format!("the directory's address answered HTTP {status}, a redirect to {to} (not followed: check the directory address)"),
                    None => format!("the directory's address answered HTTP {status}, a redirect (not followed: check the directory address)"),
                },
                status: Some(status),
            });
        }
        Ok((status, kind, raw))
    }

    /// Requests a single-use signal ticket via `POST /v1/signal-ticket` and opens the `/v1/signal`
    /// WebSocket (`async connect()`).
    /// Opens the persistent signaling WebSocket to the master server using a single-use ticket
    /// from `POST /api/servers/ws-ticket`, porting `MasterClient.connect()`.
    pub fn connect(&self, events_tx: SyncSender<MasterEvent>) -> Result<(), String> {
        let ticket_resp = self
            .request("/v1/signal-ticket", "POST", Some(&serde_json::json!({})), 0)
            .map_err(|e| e.message)?;
        let ticket = ticket_resp
            .get("ticket")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing signal ticket".to_string())?;

        let ws_url = build_signal_ws_url(&self.base_url, ticket)?;
        let socket = SignalSocket::open(&ws_url)?;
        let drops = Arc::clone(&self.signal_drops);

        self.close_ws();
        self.ws_stop.store(false, Ordering::SeqCst);
        let stop = Arc::clone(&self.ws_stop);
        let (out_tx, out_rx): (SyncSender<String>, Receiver<String>) = mpsc::sync_channel(64);
        if let Ok(mut guard) = self.ws_tx.lock() {
            *guard = Some(out_tx);
        }

        let handle = thread::Builder::new()
            .name("bfe-master-ws".to_string())
            .spawn(move || {
                ws_loop(socket, out_rx, &events_tx, &stop, &drops);
                // A full event queue drains before the reconnect notice, or shutdown cancels it.
                while !stop.load(Ordering::Acquire) {
                    match events_tx.try_send(MasterEvent::Disconnected) {
                        Err(TrySendError::Full(_)) => thread::sleep(Duration::from_millis(20)),
                        _ => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        if let Ok(mut guard) = self.ws_thread.lock() {
            *guard = Some(handle);
        }
        Ok(())
    }

    /// Sends a signaling message to `to` over the open `/v1/signal` WebSocket
    /// (`signal(to, message)`).
    ///
    /// Wraps `message` in `{"to": to, "type": message.type ?? "candidate", "payload": JSON.stringify(message)}`.
    pub fn signal(&self, to: &str, message: &Value) -> bool {
        let msg_type = message
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("candidate");
        let payload = match serde_json::to_string(message) {
            Ok(s) => s,
            Err(_) => return false,
        };
        let wire = serde_json::json!({
            "to": to,
            "type": msg_type,
            "payload": payload,
        })
        .to_string();
        if let Ok(guard) = self.ws_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                if wire.len() <= 32768 && tx.try_send(wire).is_ok() { return true; }
                self.signal_drops.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        false
    }

    /// Requests short-lived TURN relay credentials via `POST /v1/relay-credentials`
    /// (`async credentials(serverId, peerId)`).
    /// Fetches ephemeral TURN relay credentials (`POST /api/turn/credentials`) and caches them
    /// until `ttl / 2` before expiry, porting `MasterClient.credentials()`.
    pub fn credentials(
        &self,
        server_id: &str,
        peer_id: Option<&str>,
    ) -> Result<Vec<RelayCredentialServer>, String> {
        let body = match peer_id {
            Some(peer) => serde_json::json!({
                "serverId": server_id,
                "peerId": peer,
            }),
            None => serde_json::json!({
                "serverId": server_id,
            }),
        };
        let resp = self
            .request("/v1/relay-credentials", "POST", Some(&body), 0)
            .map_err(|e| e.message)?;
        let username = resp
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let password = resp
            .get("credential")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let urls = resp
            .get("urls")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "missing TURN urls".to_string())?;
        let mut out = Vec::with_capacity(urls.len());
        for uri_val in urls {
            let uri = uri_val
                .as_str()
                .ok_or_else(|| "unsupported TURN URI".to_string())?;
            out.push(parse_turn_uri(uri, &username, &password)?);
        }
        Ok(out)
    }

    /// Stops the background WebSocket thread if running.
    pub fn close_ws(&self) {
        self.ws_stop.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.ws_tx.lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.ws_thread.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }

    /// Closes the master WebSocket connection (`close()`).
    pub fn close(&self) {
        self.close_ws();
    }
}

impl Drop for MasterClient {
    fn drop(&mut self) {
        self.close();
    }
}

impl BanRequester for MasterClient {
    fn request_text(&self, path: &str) -> Result<String, String> {
        MasterClient::request_text(self, path, "GET", None, 0).map_err(|e| e.message)
    }
}

/// Builds an HTTP agent configured for `family` (`Any`, `Ipv4Only`, or `Ipv6Only`) and a 10 s timeout.
/// The directory answers itself: a redirect is never followed (a signed request would otherwise be
/// replayed to wherever it points, and could go down to plain http).
fn build_agent(family: IpFamily, https_only: bool) -> Agent {
    let config = Config::builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .https_only(https_only)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .ip_family(family)
        .build();
    bfe_online::http::agent(config)
}

/// Extracts `(scheme, host)` from `url` to enforce the HTTPS requirement (`new URL(url)`).
fn parse_scheme_and_host(url: &str) -> Result<(&str, &str), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "invalid master URL".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err("invalid master URL".to_string());
    }
    let host = if authority.starts_with('[') {
        authority
            .find(']')
            .map(|idx| &authority[..=idx])
            .ok_or_else(|| "invalid master URL".to_string())?
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    Ok((scheme, host))
}

/// Converts `http(s)://<host>` into `ws(s)://<host>/v1/signal?ticket=<ticket>` (`MasterClient.connect`).
fn build_signal_ws_url(base_url: &str, ticket: &str) -> Result<String, String> {
    let (scheme, rest) = base_url
        .split_once("://")
        .ok_or_else(|| "invalid master URL".to_string())?;
    let ws_scheme = if scheme == "https" { "wss" } else { "ws" };
    let encoded_ticket = url_encode_component(ticket);
    Ok(format!("{ws_scheme}://{rest}/v1/signal?ticket={encoded_ticket}"))
}

/// Percent-encodes a URL query component (`url.searchParams.set("ticket", ticket)`).
fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Parses a TURN URI matching `/^(turns?):([^:]+):(\d+)\?transport=(udp|tcp)$/`
/// (`MasterClient.credentials`).
pub fn parse_turn_uri(
    uri: &str,
    username: &str,
    password: &str,
) -> Result<RelayCredentialServer, String> {
    let (scheme, rest) = uri
        .split_once(':')
        .ok_or_else(|| "unsupported TURN URI".to_string())?;
    if scheme != "turn" && scheme != "turns" {
        return Err("unsupported TURN URI".to_string());
    }
    let (host_port, query) = rest
        .split_once("?transport=")
        .ok_or_else(|| "unsupported TURN URI".to_string())?;
    if query != "udp" && query != "tcp" {
        return Err("unsupported TURN URI".to_string());
    }
    let (hostname, port_str) = host_port
        .split_once(':')
        .ok_or_else(|| "unsupported TURN URI".to_string())?;
    if hostname.is_empty() || hostname.contains(':') {
        return Err("unsupported TURN URI".to_string());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "unsupported TURN URI".to_string())?;
    let relay_type = if scheme == "turns" {
        "TurnTls"
    } else if query == "tcp" {
        "TurnTcp"
    } else {
        "TurnUdp"
    };
    Ok(RelayCredentialServer {
        hostname: hostname.to_string(),
        port,
        username: username.to_string(),
        password: password.to_string(),
        relay_type: relay_type.to_string(),
    })
}

/// Background WebSocket read/write loop (`this.ws.on("message", ...)` and `this.ws.on("close", ...)`
///), enforcing `maxPayload: 32768` and closing the socket on invalid JSON.
fn ws_loop(
    mut socket: SignalSocket,
    out_rx: Receiver<String>,
    events_tx: &SyncSender<MasterEvent>,
    stop: &AtomicBool,
    drops: &AtomicU32,
) {
    // The master pings every 30 s: a socket silent for 75 s is dead (a NAT rebinding leaves
    // the master holding the old one), so reconnect instead of waiting for offers that never come.
    const SILENT: Duration = Duration::from_secs(75);
    let mut heard = Instant::now();
    let closed = |why: &str| eprintln!("Online signalling: closed ({why}); reconnecting");
    while !stop.load(Ordering::Relaxed) {
        for wire in out_rx.try_iter().take(64) {
            if let Err(error) = socket.send(Message::Text(wire.into())) {
                closed(&format!("send: {error}"));
                return;
            }
        }
        let read = socket.read();
        if read.is_ok() {
            heard = Instant::now();
        }
        match read {
            Ok(Message::Text(text)) => {
                // Reject WebSocket frames exceeding `maxPayload: 32768`.
                if text.len() > 32768 {
                    closed("oversized frame");
                    socket.close();
                    return;
                }
                match serde_json::from_str::<SignalEnvelope>(text.as_str()) {
                    Ok(sig) => {
                        if events_tx.try_send(MasterEvent::Signal(sig)).is_err() {
                            drops.fetch_add(1, Ordering::Relaxed);
                            closed("signalling queue full");
                            return;
                        }
                    }
                    Err(_) => {
                        closed("unreadable frame");
                        socket.close();
                        return;
                    }
                }
            }
            Ok(Message::Binary(bin)) => {
                if bin.len() > 32768 {
                    closed("oversized frame");
                    socket.close();
                    return;
                }
                match serde_json::from_slice::<SignalEnvelope>(&bin) {
                    Ok(sig) => {
                        if events_tx.try_send(MasterEvent::Signal(sig)).is_err() {
                            drops.fetch_add(1, Ordering::Relaxed);
                            closed("signalling queue full");
                            return;
                        }
                    }
                    Err(_) => {
                        closed("unreadable frame");
                        socket.close();
                        return;
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                closed(&format!("by the master: {frame:?}"));
                return;
            }
            Ok(_) => {}
            Err(ref err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                if heard.elapsed() >= SILENT {
                    closed("nothing heard for 75 s");
                    return;
                }
            }
            Err(error) => {
                closed(&format!("read: {error}"));
                return;
            }
        }
    }
    socket.close();
}

/// What an answer that is not JSON was, for the log: its status, its content type and, for a web
/// page (a proxy's error page, a site in place of the directory), its title, else its first words.
fn not_json(status: u16, kind: &str, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let title = lower.find("<title>").and_then(|at| {
        let from = at + "<title>".len();
        lower[from..].find("</title>").map(|len| &raw[from..from + len])
    });
    let what = match title {
        Some(title) => format!("a web page titled \"{}\"", bfe_online::text::display_text(title, 80)),
        None => format!("\"{}\"", bfe_online::text::display_text(raw, 80)),
    };
    let kind = if kind.is_empty() { String::new() } else { format!(", {kind}") };
    format!("the directory's address answered HTTP {status}{kind} with {what}, not the directory's JSON (a proxy or another site in front of it?)")
}

#[cfg(test)]
mod answer_tests {
    use super::*;
    use crate::sponsor_logo::review_tests::serve;

    fn answer(head: &str, body: &str) -> MasterHttpError {
        let (port, _) = serve(format!("{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
        let client = MasterClient::new(&format!("http://127.0.0.1:{port}"), ServerIdentity::generate().unwrap(), true).unwrap();
        client.request("/v1/servers/x/logo", "PUT", Some(&serde_json::json!({"png": "AAAA"})), 0).unwrap_err()
    }

    /// A logo upload answered by a page in front of the directory (a proxy's "413", a site) is
    /// logged as that page with its status, never as "expected value at line 1 column 1", and
    /// keeps its status (an answer, not a network failure).
    #[test]
    fn an_answer_that_is_not_the_directorys_json_says_what_it_was() {
        let page = "<html>\r\n<head><title>413 Request Entity Too Large</title></head>\r\n<body>nginx</body></html>";
        let e = answer("HTTP/1.1 413 Request Entity Too Large\r\nContent-Type: text/html", page);
        assert_eq!(e.status, Some(413));
        assert!(e.message.contains("HTTP 413") && e.message.contains("413 Request Entity Too Large") && e.message.contains("text/html"), "{}", e.message);
        assert!(!e.message.contains("line 1 column 1"), "{}", e.message);
        let e = answer("HTTP/1.1 200 OK\r\nContent-Type: text/plain", "ok\u{1b}[2J thanks");
        assert_eq!(e.status, Some(200));
        assert!(e.message.contains("HTTP 200") && e.message.contains("ok") && !e.message.contains('\u{1b}'), "{}", e.message);
        // The directory's own refusal is still told in its words.
        let e = answer("HTTP/1.1 403 Forbidden\r\nContent-Type: application/json", r#"{"error":"logo not shown"}"#);
        assert_eq!((e.status, e.message.as_str()), (Some(403), "logo not shown"));
    }
}

#[cfg(test)]
mod redirect_tests {
    use super::*;
    use crate::sponsor_logo::review_tests::serve;
    use std::sync::atomic::Ordering;

    #[test]
    fn a_directory_answer_that_redirects_is_never_followed() {
        let (other, hits) = serve("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into());
        let (port, _) = serve(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{other}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let client = MasterClient::new(&format!("http://127.0.0.1:{port}"), ServerIdentity::generate().unwrap(), true).unwrap();
        let _ = client.request("/v1/servers/x/logo", "PUT", Some(&serde_json::json!({"png": "AAAA"})), 0);
        assert_eq!(hits.load(Ordering::SeqCst), 0, "the signed request goes nowhere else");
    }
}
