//! Server-side game session framing, rate limits, liveness timeouts, and RPC dispatch.

use serde_json::{json, Value};

/// Sustained client input datagram refill rate (`export const INPUT_RATE_PER_SECOND = 75`).
pub const INPUT_RATE_PER_SECOND: f64 = 75.0;
/// Maximum client input token burst capacity (`export const INPUT_BURST = 360`).
pub const INPUT_BURST: f64 = 360.0;
/// Maximum client silence once started in the battle (`SESSION_SILENT_MS = 30000`).
pub const SESSION_SILENT_MS: f64 = 30_000.0;
/// Maximum client silence while loading / before sending `start` (`SESSION_JOIN_SILENT_MS = 180000`).
pub const SESSION_JOIN_SILENT_MS: f64 = 180_000.0;
/// Maximum size in bytes of an incoming JSON control frame on the `events` lane.
const CONTROL_MAX_BYTES: usize = 65_536;
// Leave room for an edge acknowledgement per tick alongside RPCs, records and chat.
const CONTROL_RATE: f64 = 80.;
const CONTROL_BURST: f64 = 128.;
const RESYNC_INTERVAL_MS: f64 = 500.;
/// Interval in milliseconds between server-initiated application `ping` messages on `events`.
const PING_INTERVAL_MS: f64 = 2_000.0;
/// Sustained rate of `entity-edge-ack` messages read as text on the `state` lane: a 60 Hz client
/// acknowledging on every frame fits. Clients up to Preview 395 send their acknowledgements there.
pub const STATE_ACK_RATE_PER_SECOND: f64 = 64.0;
/// Burst of `entity-edge-ack` messages read as text on the `state` lane.
pub const STATE_ACK_BURST: f64 = 64.0;
/// Largest text frame read on the `state` lane: one state datagram.
const STATE_TEXT_MAX_BYTES: usize = 1100;

/// Action emitted by [`GameSessionState`] for [`crate::udp_server::UdpGameServer`] and the world loop to execute.
#[derive(Clone, Debug)]
pub enum SessionAction {
    /// Queue a serialized JSON text message on the reliable `events` lane (`peer.send('events', ...)`).
    SendEvents(String),
    /// Close the peer's transport session with `code` and `reason` (`peer.close(...)`).
    Close { code: u16, reason: String },
    /// Client invoked the `start` RPC (`m.method === 'start'` in `GameSession.message`).
    ClientStart { call_id: Option<Value>, args: Value },
    /// Client sent a chat message (`m.type === 'chat'` in `GameSession.message`).
    ClientChat { text: String, team: bool },
    /// Client sent a 2005 versioned reliable record (`m.type === 'record'`).
    ClientRecord { kind: u8, revision: u16, body: Value },
    /// Client acknowledged reliable entity-edge outcomes (`entity-edge-ack` in `GameSession.message`).
    EdgeAck(Value),
    /// Request a full snapshot baseline reset for this client (`resync` in `GameSession.message`).
    ResyncState,
    /// Client pressed NEXT on the results, for the announced battle of this match token (`next-battle`).
    NextBattle(String),
    /// Forward a validated, rate-limited `BNI1` or `BNA1` binary datagram to the world host (`WorldRouter.input`).
    ForwardInput(Vec<u8>),
}

/// Per-player session state machine (`export class GameSession`).
pub struct GameSessionState {
    /// 64-character lowercase hex SHA-256 client identity (`this.id`).
    pub id: String,
    /// Available input datagram tokens (`this.inputTokens`, initialized to `INPUT_BURST = 360`).
    pub tokens: f64,
    /// Monotonic timestamp (`now_ms`) when `tokens` was last refilled (`this.inputRefilledAt`).
    pub last_refill_ms: f64,
    /// Monotonic timestamp (`now_ms`) when the last valid frame arrived from this client (`this.heardAt`).
    pub last_heard_ms: f64,
    /// Monotonic timestamp (`now_ms`) when the last `ping` was sent on `events`.
    pub last_ping_ms: f64,
    /// Whether the client has sent the `start` RPC to enter active gameplay (`this.started`).
    pub started: bool,
    /// Whether this session has been closed (`this.closed`).
    pub closed: bool,
    /// Smoothed application-layer RTT in milliseconds measured from `ping`/`pong`.
    pub rtt: Option<f64>,
    /// Total `state` input datagrams dropped by `take_input_token` (`transportCounters.inputsDropped`).
    pub dropped_inputs: u64,
    /// Previous congestion state used to detect `congested -> clear` transitions for baseline resync.
    pub was_congested: bool,
    /// Text frames on the `state` lane dropped: not an `entity-edge-ack`, or over its rate cap.
    pub dropped_state_text: u32,
    /// Reliable frames dropped before parsing.
    pub dropped_controls: u32,
    pub(crate) review: crate::review::Review,
    pub(crate) vote: crate::vote::Ballot,
    /// Last sample of the dedicated player's decisions.
    pub decisions: Option<bfe_sim::players::fair_play::Decisions>,
    /// Full state requests coalesced within the recovery interval.
    pub limited_resyncs: u32,
    control_tokens: f64,
    control_refill_ms: f64,
    next_resync_ms: f64,
    awaiting_pong: Option<f64>,
    // Token bucket of `entity-edge-ack` messages read on the `state` lane, and when it was refilled.
    state_ack_tokens: f64,
    state_ack_refill_ms: f64,
    // GameSession.message permits four accepted chat lines per five seconds.
    chat_times: [f64; 4],
    chat_at: usize,
}

fn refill_tokens(tokens: &mut f64, refill_ms: &mut f64, now_ms: f64, rate: f64, burst: f64) {
    let dt = (now_ms - *refill_ms).max(0.0) / 1000.0;
    *refill_ms = now_ms;
    *tokens = (*tokens + dt * rate).min(burst);
}

impl GameSessionState {
    /// Creates a new `GameSessionState` at `now_ms` with a full `INPUT_BURST` (360) token bucket
    /// (`new GameSession`).
    pub fn new(id: String, now_ms: f64) -> Self {
        Self {
            id,
            tokens: INPUT_BURST,
            last_refill_ms: now_ms,
            last_heard_ms: now_ms,
            last_ping_ms: now_ms,
            started: false,
            closed: false,
            rtt: None,
            dropped_inputs: 0,
            was_congested: false,
            dropped_state_text: 0,
            dropped_controls: 0,
            review: crate::review::Review::new(now_ms),
            vote: Default::default(),
            decisions: None,
            limited_resyncs: 0,
            control_tokens: CONTROL_BURST,
            control_refill_ms: now_ms,
            next_resync_ms: now_ms,
            awaiting_pong: None,
            state_ack_tokens: STATE_ACK_BURST,
            state_ack_refill_ms: now_ms,
            chat_times: [f64::NEG_INFINITY; 4],
            chat_at: 0,
        }
    }

    /// Refills and consumes one token from the `75/s` (`burst 360`) input rate limiter
    /// (`GameSession.admitInput(now)`).
    ///
    /// Returns `false` and increments `dropped_inputs` when the client exceeds the token budget.
    pub fn take_input_token(&mut self, now_ms: f64) -> bool {
        refill_tokens(
            &mut self.tokens,
            &mut self.last_refill_ms,
            now_ms,
            INPUT_RATE_PER_SECOND,
            INPUT_BURST,
        );
        if self.tokens < 1.0 {
            self.dropped_inputs = self.dropped_inputs.saturating_add(1);
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    /// Client requests and automatic recovery share the same budget.
    pub fn allow_resync(&mut self, now_ms: f64) -> bool {
        if now_ms < self.next_resync_ms {
            self.limited_resyncs = self.limited_resyncs.saturating_add(1);
            return false;
        }
        self.next_resync_ms = now_ms + RESYNC_INTERVAL_MS;
        true
    }

    /// Detects when a peer exits congestion (`was_congested && !congested`) so the world host can
    /// force a full snapshot resync after skipped delta frames.
    pub fn check_congestion_transition(&mut self, congested: bool) -> bool {
        if self.was_congested && !congested {
            self.was_congested = false;
            return true;
        }
        self.was_congested = congested;
        false
    }

    /// Evaluates periodic session timers at `now_ms` (`WorldRouter.checkLiveness`
    /// and `this.timer`):
    /// - Evicts the session if silent for longer than `SESSION_SILENT_MS` (30 s when `started`) or
    ///   `SESSION_JOIN_SILENT_MS` (180 s before `started`).
    /// - Emits a `{"type": "ping", "time": ...}` message every `PING_INTERVAL_MS` (2,000 ms).
    pub fn poll_timer(&mut self, now_ms: f64) -> Vec<SessionAction> {
        if self.closed {
            return Vec::new();
        }
        let silent_limit = if self.started {
            SESSION_SILENT_MS
        } else {
            SESSION_JOIN_SILENT_MS
        };
        if now_ms - self.last_heard_ms > silent_limit {
            self.closed = true;
            return vec![SessionAction::Close {
                code: 1,
                reason: "session silent".to_string(),
            }];
        }
        if now_ms - self.last_ping_ms >= PING_INTERVAL_MS {
            self.last_ping_ms = now_ms;
            let ping = json!({
                "type": "ping",
                "time": now_ms.round() as i64,
            });
            self.awaiting_pong = ping["time"].as_f64();
            return vec![SessionAction::SendEvents(ping.to_string())];
        }
        Vec::new()
    }

    /// Handles a validated binary datagram on the `state` lane (`GameSession.binary`).
    ///
    /// Applies `take_input_token(now_ms)` before copying `bytes` into `SessionAction::ForwardInput`.
    pub fn on_state_datagram(&mut self, bytes: &[u8], now_ms: f64) -> Option<SessionAction> {
        if self.closed {
            return None;
        }
        if !self.take_input_token(now_ms) {
            return None;
        }
        self.last_heard_ms = now_ms;
        Some(SessionAction::ForwardInput(bytes.to_vec()))
    }

    /// Handles a text frame on the unreliable `state` lane. The only text it carries is an
    /// `entity-edge-ack` from a client up to Preview 395 (later clients send it on `events`), read
    /// under its own rate cap. Anything else, and an acknowledgement over the cap, is dropped and
    /// counted, never closed: on this lane a lost acknowledgement costs one more resend of results.
    pub fn on_state_text(&mut self, raw: &[u8], now_ms: f64) -> Option<SessionAction> {
        if self.closed {
            return None;
        }
        let ack = (raw.len() <= STATE_TEXT_MAX_BYTES)
            .then(|| serde_json::from_slice::<Value>(raw).ok())
            .flatten()
            .filter(|msg| matches!(msg.get("type").and_then(Value::as_str), Some("entity-edge-ack" | "edge-ack")));
        refill_tokens(
            &mut self.state_ack_tokens,
            &mut self.state_ack_refill_ms,
            now_ms,
            STATE_ACK_RATE_PER_SECOND,
            STATE_ACK_BURST,
        );
        let Some(ack) = ack.filter(|_| self.state_ack_tokens >= 1.0) else {
            self.dropped_state_text = self.dropped_state_text.saturating_add(1);
            return None;
        };
        self.state_ack_tokens -= 1.0;
        self.last_heard_ms = now_ms;
        Some(SessionAction::EdgeAck(ack))
    }

    /// Parses and dispatches a JSON message on the reliable `events` lane
    /// (`GameSession.message` and `UdpPeer.receive`).
    ///
    /// Oversized frames (`> 65,536` bytes) or malformed JSON close the session immediately with
    /// protocol close code `2` (`"invalid-message"`).
    pub fn on_events_message(&mut self, raw: &[u8], now_ms: f64) -> Vec<SessionAction> {
        if self.closed {
            return Vec::new();
        }
        if raw.len() > CONTROL_MAX_BYTES {
            self.closed = true;
            return vec![SessionAction::Close {
                code: 2,
                reason: "oversized control frame".to_string(),
            }];
        }
        refill_tokens(&mut self.control_tokens, &mut self.control_refill_ms, now_ms, CONTROL_RATE, CONTROL_BURST);
        if self.control_tokens < 1. {
            self.dropped_controls = self.dropped_controls.saturating_add(1);
            return Vec::new();
        }
        self.control_tokens -= 1.;
        let Ok(msg) = serde_json::from_slice::<Value>(raw) else {
            self.closed = true;
            return vec![SessionAction::Close {
                code: 2,
                reason: "invalid json".to_string(),
            }];
        };
        let Some(obj) = msg.as_object() else {
            self.closed = true;
            return vec![SessionAction::Close {
                code: 2,
                reason: "invalid json".to_string(),
            }];
        };
        self.last_heard_ms = now_ms;
        let msg_type = obj.get("type").and_then(Value::as_str).unwrap_or_default();
        match msg_type {
            "ping" => {
                let time = obj.get("time").cloned().unwrap_or(Value::Null);
                vec![SessionAction::SendEvents(
                    json!({"type": "pong", "time": time}).to_string(),
                )]
            }
            "pong" => {
                if let Some(t) = obj.get("time").and_then(Value::as_f64) {
                    if self.awaiting_pong == Some(t) {
                        self.awaiting_pong = None;
                        let d = now_ms - self.last_ping_ms;
                        if (0.0..60_000.0).contains(&d) {
                            self.rtt = Some(match self.rtt {
                                None => d,
                                Some(prev) => prev * 0.8 + d * 0.2,
                            });
                        }
                    }
                }
                Vec::new()
            }
            "resync" if self.started && self.allow_resync(now_ms) => vec![SessionAction::ResyncState],
            "edge-ack" | "entity-edge-ack" => vec![SessionAction::EdgeAck(msg)],
            "next-battle" => match obj.get("match").and_then(Value::as_str) {
                Some(token) if self.started && bfe_sim::wire::revisions::match_token(token) => {
                    vec![SessionAction::NextBattle(token.to_owned())]
                }
                _ => Vec::new(),
            },
            "record" => {
                let Ok((kind, revision, body)) = bfe_sim::wire::revisions::read_record(&msg) else {
                    return Vec::new();
                };
                vec![SessionAction::ClientRecord {
                    kind,
                    revision,
                    body: body.clone(),
                }]
            }
            "map-vote" if raw.len() <= 256 => {
                if let Some(cast) = obj.get("vote").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                    self.vote.cast(cast, now_ms);
                }
                Vec::new()
            }
            "chat" | "player-report" | "player-command" => {
                let Some(text) = obj.get("text").and_then(Value::as_str) else {
                    return Vec::new();
                };
                if text.encode_utf16().count() > 240
                    || now_ms - self.chat_times[self.chat_at] < 5000.0
                {
                    return Vec::new();
                }
                let text: String = text
                    .chars()
                    .filter(|c| (*c as u32) > 31 && *c != '\u{7f}')
                    .collect();
                let text = text.trim().to_owned();
                if text.is_empty() {
                    return Vec::new();
                }
                if msg_type == "player-command" && bfe_online::text::player_command(&text).is_none() {
                    return Vec::new();
                }
                if msg_type == "player-report" && !text.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case("/report")) {
                    return Vec::new();
                }
                self.chat_times[self.chat_at] = now_ms;
                self.chat_at = (self.chat_at + 1) % self.chat_times.len();
                vec![SessionAction::ClientChat {
                    text,
                    team: obj.get("team").and_then(Value::as_bool) == Some(true),
                }]
            }
            "call" | "rpc" => {
                let call_id = obj.get("id").cloned();
                let method = obj
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let args = obj
                    .get("args")
                    .or_else(|| obj.get("fields"))
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Default::default()));
                match method {
                    "start" if self.started => vec![SessionAction::SendEvents(
                        json!({"type":"reply","id":call_id,"ok":true,"result":{"ok":true}}).to_string(),
                    )],
                    "start" => {
                        self.started = true;
                        vec![SessionAction::ClientStart { call_id, args }]
                    }
                    _ => vec![SessionAction::SendEvents(
                        json!({
                            "type": "reply",
                            "id": call_id,
                            "ok": false,
                            "error": "unknown method",
                        })
                        .to_string(),
                    )],
                }
            }
            _ => Vec::new(),
        }
    }
}

/// Operator evidence contains counters only, without any secret or raw input.
pub fn decision_summary(d: bfe_sim::players::fair_play::Decisions) -> Value {
    json!({
        "accepted":d.accepted, "rejected":d.rejected, "presses":d.presses, "late":d.late,
        "future":d.future, "outsideLife":d.stale_life,
        "requestedP50Ticks":d.p50_ticks, "requestedP99Ticks":d.p99_ticks,
        "views":d.views, "limitedViews":d.limited_views, "divergentAim":d.divergent_aim,
        "rewindTicks":d.budget, "enforcing":d.enforcing,
    })
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    #[test]
    fn browser_events_chat_is_sanitized_rate_limited_and_keeps_team() {
        let mut session = GameSessionState::new("peer".into(), 0.0);
        for index in 0..4 {
            let actions = session.on_events_message(
                br#"{"type":"chat","text":" hi\u0007 there ","team":true}"#,
                index as f64,
            );
            assert!(
                matches!(&actions[..], [SessionAction::ClientChat { text, team: true }] if text == "hi there")
            );
        }
        assert!(session
            .on_events_message(br#"{"type":"chat","text":"fifth","team":false}"#, 100.0)
            .is_empty());
        assert!(matches!(
            &session.on_events_message(br#"{"type":"chat","text":"later","team":false}"#, 5000.0)[..],
            [SessionAction::ClientChat { team: false, .. }]
        ));
        let too_long =
            serde_json::to_vec(&json!({"type":"chat","text":"😀".repeat(121),"team":false}))
                .unwrap();
        assert!(session.on_events_message(&too_long, 6000.0).is_empty());
        assert!(session
            .on_events_message(br#"{"type":"chat","text":" \u0007 ","team":false}"#, 6000.0)
            .is_empty());
    }

    #[test]
    fn events_lane_validates_client_records() {
        let mut session = GameSessionState::new("peer".into(), 0.0);
        let actions = session.on_events_message(
            br#"{"type":"record","kind":31,"revision":1,"body":{}}"#,
            100.0,
        );
        assert!(matches!(
            &actions[..],
            [SessionAction::ClientRecord { kind: 31, revision: 1, body }]
                if body.as_object().is_some_and(|o| o.is_empty())
        ));
        for bad in [
            &br#"{"type":"record","kind":31,"revision":0,"body":{}}"#[..],
            &br#"{"type":"record","kind":31,"revision":1}"#[..],
            &br#"{"type":"record","kind":300,"revision":1,"body":{}}"#[..],
        ] {
            assert!(session.on_events_message(bad, 200.0).is_empty(), "{bad:?}");
        }
    }

    // A released client's `entity-edge-ack`, text on the state lane, is read under its own cap
    // (64 a second, burst 64); any other text there is dropped, and nothing closes the session.
    #[test]
    fn state_lane_text_is_an_edge_ack_under_its_own_cap() {
        let mut session = GameSessionState::new("peer".into(), 0.0);
        let ack = br#"{"type":"entity-edge-ack","epoch":1,"generation":1,"ids":[4]}"#;
        let read = |session: &mut GameSessionState, raw: &[u8], now: f64| {
            matches!(session.on_state_text(raw, now), Some(SessionAction::EdgeAck(m)) if m["ids"][0] == 4)
        };
        assert_eq!((0..70).filter(|_| read(&mut session, ack, 0.0)).count(), 64);
        assert!(read(&mut session, ack, 1000.0 / 64.0), "a token back after a 64th of a second");
        assert!(!read(&mut session, ack, 1000.0 / 64.0));
        assert!(read(&mut session, ack, 1000.0 + 1000.0 / 64.0), "a full bucket after a second");
        for other in [&br#"{"type":"chat","text":"hi","team":false}"#[..], b"not json", &[b' '; 1101][..]] {
            assert!(!read(&mut session, other, 5000.0));
        }
        assert_eq!(session.dropped_state_text, 6 + 1 + 3);
        assert!(!session.closed);
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn next_uses_a_started_sessions_control_budget_and_a_match_token() {
        let mut session = GameSessionState::new("peer".into(), 0.);
        let press = |token: &str| serde_json::to_vec(&json!({"type":"next-battle","match":token})).unwrap();
        let valid = press(&"a".repeat(32));
        assert!(session.on_events_message(&valid, 0.).is_empty());
        session.started = true;
        for token in ["", "short", &"g".repeat(32), &"a".repeat(60_000)] {
            assert!(session.on_events_message(&press(token), 0.).is_empty());
        }
        assert!(matches!(&session.on_events_message(&valid, 0.)[..], [SessionAction::NextBattle(_)]));
        for _ in 0..128 { session.on_events_message(&valid, 0.); }
        assert!(session.on_events_message(&valid, 0.).is_empty());
        assert!(matches!(&session.on_events_message(&valid, 1000.)[..], [SessionAction::NextBattle(_)]));
    }

    #[test]
    fn retries_reply_once_per_call_but_start_the_world_only_once() {
        let mut s = GameSessionState::new("peer".into(), 0.);
        let start = br#"{"type":"call","method":"start","id":11}"#;
        assert!(matches!(s.on_events_message(start, 0.).as_slice(), [SessionAction::ClientStart { .. }]));
        let retry = s.on_events_message(start, 1.);
        let [SessionAction::SendEvents(reply)] = retry.as_slice() else { panic!() };
        assert_eq!(serde_json::from_str::<Value>(reply).unwrap(), json!({"type":"reply","id":11,"ok":true,"result":{"ok":true}}));
        let reset = br#"{"type":"resync"}"#;
        assert!(matches!(s.on_events_message(reset, 2.).as_slice(), [SessionAction::ResyncState]));
        assert!(!s.allow_resync(3.));
        assert!(s.on_events_message(reset, 501.).is_empty());
        assert!(s.allow_resync(502.));
    }

    #[test]
    fn controls_allow_steady_acknowledgements_and_shed_bursts_before_decode() {
        let mut s = GameSessionState::new("peer".into(), 0.);
        let ack = br#"{"type":"edge-ack"}"#;
        for i in 0..3600 {
            assert!(matches!(s.on_events_message(ack, f64::from(i) * 1000. / 60.).as_slice(), [SessionAction::EdgeAck(_)]));
        }
        for _ in 0..128 { assert_eq!(s.on_events_message(ack, 61_000.).len(), 1); }
        assert!(s.on_events_message(b"bad", 61_000.).is_empty());
        assert_eq!(s.dropped_controls, 1);
        assert!(!s.closed);
        assert!(s.take_input_token(61_000.));
        assert_eq!(s.on_events_message(ack, 61_020.).len(), 1);
    }

    #[test]
    fn only_one_matching_echo_per_server_ping_is_counted() {
        let mut s = GameSessionState::new("peer".into(), 0.);
        s.poll_timer(2000.25);
        s.on_events_message(br#"{"type":"pong","time":0}"#, 2002.);
        assert_eq!(s.rtt, None);
        for t in [2030.25, 3100.] { s.on_events_message(br#"{"type":"pong","time":2000}"#, t); }
        assert_eq!(s.rtt, Some(30.));
    }
}
