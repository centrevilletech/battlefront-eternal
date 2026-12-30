//! Server-side peer wrapper over `bfe_transport`.

use crate::net_metrics::NetMetrics;
use bfe_transport::connection::{Connection, Lane};
use bfe_transport::layout::close_code;
use bfe_transport::server::address_prefix;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;

/// Little-endian u32 magic `'BNI1'` (`0x31494e42`) for client entity-input datagrams
/// (`STATE_MAGICS` and `binary()`).
pub const INPUT_MAGIC: u32 = 0x3149_4e42; // 'BNI1'
/// Little-endian u32 magic `'BNA1'` (`0x31414e42`) for 10-byte client snapshot-ack keepalive datagrams
/// (`STATE_MAGICS` and `binary()`).
pub const ACK_MAGIC: u32 = 0x3141_4e42; // 'BNA1'
/// Little-endian u32 magic `'BNS1'` (`0x31534e42`) for server shared entity-snapshot delta datagrams
/// (`entityPacket`).
pub const SNAPSHOT_MAGIC: u32 = 0x3153_4e42; // 'BNS1'
/// Little-endian u32 magic `'BNO1'` (`0x314f4e42`) for server own-player correction datagrams
/// (`entityPacket`).
pub const OWN_MAGIC: u32 = 0x314f_4e42; // 'BNO1'

/// Maximum reliable `events` message size and unacknowledged buffer cap (`EVENTS_MESSAGE_BYTES = 262144`).
pub const EVENTS_MESSAGE_BYTES: usize = 262_144;
/// Maximum `state` lane JSON message size (`STATE_MESSAGE_BYTES = 32768`).
pub const STATE_MESSAGE_BYTES: usize = 32_768;

/// Congestion entry threshold in milliseconds (`CONGESTED_MS = 120`).
const CONGESTED_MS: f64 = 120.0;
/// Congestion recovery hysteresis threshold in milliseconds (`CLEAR_MS = 50`).
const CLEAR_MS: f64 = 50.0;
/// Unacknowledged byte backlog above which snapshots are skipped (`STATE_BACKLOG_BYTES = 32768`).
const STATE_BACKLOG_BYTES: usize = 32_768;
/// Maximum age in milliseconds for an outgoing snapshot publication (`STATE_STALE_MS = 100`).
const STATE_STALE_MS: u64 = 100;

/// Selected transport path metadata for a connected peer (`UdpPeer.path()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerPath {
    /// Path kind (`"direct"`, `"relay"` or `"tunnel"`).
    pub kind: &'static str,
    /// Address family (`"IPv4"` or `"IPv6"`).
    pub family: &'static str,
    /// Remote socket address on the active path.
    pub address: SocketAddr,
}

impl PeerPath {
    /// Tunnel agents may issue a different 127/8 alias to each player. These
    /// aliases are a single network for local moderation, including votes.
    pub(crate) fn network_prefix(&self) -> String {
        if self.kind == "tunnel" {
            return address_prefix(std::net::Ipv4Addr::LOCALHOST.into());
        }
        address_prefix(self.address.ip())
    }

    /// Constructs a direct UDP path descriptor for `address` (`UdpPeer.path()`).
    pub fn direct(address: SocketAddr) -> Self {
        let family = if address.is_ipv6() { "IPv6" } else { "IPv4" };
        Self {
            kind: "direct",
            family,
            address,
        }
    }
}

/// Per-peer outgoing `state` lane token bucket (`stateBytesPerSecond` budget).
///
/// Refills continuously at `rate` bytes/sec up to `burst = max(4096, rate * 0.25)` bytes.
#[derive(Clone, Debug)]
pub struct StateBudget {
    pub rate: f64,
    pub burst: f64,
    pub tokens: f64,
    pub at: f64,
    pub offered_bytes: u64,
    pub denied: u64,
}

impl StateBudget {
    /// Initializes a token bucket with `bytes_per_second` refill rate and a 250 ms burst window
    /// (at least 4096 bytes so a full-baseline multi-part snapshot is never starved on an idle link).
    pub fn new(bytes_per_second: usize, now_ms: f64) -> Self {
        let rate = bytes_per_second as f64;
        let burst = (rate * 0.25).max(4096.0);
        Self {
            rate,
            burst,
            tokens: burst,
            at: now_ms,
            offered_bytes: 0,
            denied: 0,
        }
    }

    /// Refills the bucket to `now_ms` and returns the currently available byte tokens.
    pub fn available(&mut self, now_ms: f64) -> f64 {
        let elapsed = ((now_ms - self.at).max(0.0)) / 1000.0;
        self.at = now_ms;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.burst);
        self.tokens
    }

    /// Counts `bytes` of state offered to this client.
    pub fn offer(&mut self, bytes: usize) {
        self.offered_bytes = self.offered_bytes.saturating_add(bytes as _);
    }

    /// Attempts to spend `bytes` (`1..=1100` MTU bound) from the token bucket at `now_ms`.
    pub fn take(&mut self, bytes: usize, now_ms: f64) -> bool {
        if !(1..=1100).contains(&bytes) {
            return false;
        }
        self.offered_bytes = self.offered_bytes.saturating_add(bytes as _);
        if self.available(now_ms) < bytes as f64 {
            self.denied = self.denied.saturating_add(1);
            return false;
        }
        self.tokens -= bytes as f64;
        true
    }
}

/// Validates incoming client `state` datagram magic and length bounds
/// (`receive("state", payload)` and `GameSession.binary`).
///
/// Checks `10 <= bytes.len() <= 1100` and requires either:
/// - `ACK_MAGIC` (`0x31414e42`, `'BNA1'`) with exact length `10`, or
/// - `INPUT_MAGIC` (`0x31494e42`, `'BNI1'`) with length `>= 16`.
pub fn valid_incoming_state_payload(bytes: &[u8]) -> bool {
    if bytes.len() < 10 || bytes.len() > 1100 {
        return false;
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    match magic {
        ACK_MAGIC => bytes.len() == 10,
        INPUT_MAGIC => bytes.len() >= 16,
        _ => false,
    }
}

/// Per-session server transport state (`export class UdpPeer`).
pub struct UdpPeerState {
    /// 64-character lowercase hex SHA-256 client identity (`session.id`).
    pub id: String,
    /// Sanitized player display name from the handshake hello (`playerName`).
    pub name: String,
    /// Local numeric session handle inside `bfe_transport::server::ServerEndpoint`.
    pub session_id: u32,
    /// Normalized remote IP string for operator status display.
    pub address: String,
    /// Network prefix key (IPv4 `/32` or IPv6 `/64`) for `maxPlayersPerAddress` accounting.
    pub prefix: String,
    /// Active network path (`direct`, `relay` or `tunnel`, `IPv4` or `IPv6`).
    pub path: PeerPath,
    /// Outgoing `state` lane bandwidth token bucket.
    pub state_budget: StateBudget,
    /// Sliding-window and lifetime byte/packet/drop metrics.
    pub metrics: NetMetrics,
    /// Timestamp (`now_ms`) when the connection backlog first exceeded `STATE_BACKLOG_BYTES`.
    pub congested_since: Option<f64>,
    /// Timestamp (`now_ms`) when a congested connection's backlog dropped back below `STATE_BACKLOG_BYTES`.
    pub clear_since: Option<f64>,
    /// Whether the peer is currently in the congested hysteresis state (`this.congested`).
    pub state_congested: bool,
    /// Count of outgoing snapshots dropped because `unix_now_ms - captured_at_unix_ms > STATE_STALE_MS`.
    pub state_stale_drops: u64,
    /// Count of outgoing snapshots dropped because `state_budget` had insufficient tokens.
    pub state_budget_drops: u64,
    /// Count of incoming `state` datagrams rejected by [`valid_incoming_state_payload`]
    /// or, after it, by the battle's complete input decoder.
    pub state_invalid_drops: u64,
    /// Last RTT sample recorded from `Connection.rtt`.
    pub last_rtt: Option<f64>,
    // New ACKs only. Never keep refreshing the fairness estimator with an old sample.
    last_ack_sample: Option<f64>,
    measured_path: Option<PeerPath>,
    measurement: Option<f64>,
    path_changed: bool,
}

impl UdpPeerState {
    pub(crate) fn drop_invalid_state(&mut self) {
        self.state_invalid_drops = self.state_invalid_drops.saturating_add(1);
        self.metrics.record_drop("state");
    }

    /// Constructs a new `UdpPeerState` for an admitted `BFE-UDP/1` session (`new UdpPeer`).
    pub fn new(
        id: String,
        name: String,
        session_id: u32,
        address: String,
        path: PeerPath,
        state_bytes_per_second: usize,
        now_ms: f64,
    ) -> Self {
        let prefix = path.network_prefix();
        Self {
            id,
            name,
            session_id,
            address,
            prefix,
            path,
            state_budget: StateBudget::new(state_bytes_per_second, now_ms),
            metrics: NetMetrics::new(),
            congested_since: None,
            clear_since: None,
            state_congested: false,
            state_stale_drops: 0,
            state_budget_drops: 0,
            state_invalid_drops: 0,
            last_rtt: None,
            last_ack_sample: None, measured_path: None, measurement: None, path_changed: false,
        }
    }

    /// Transfer one fresh timing observation to the authority. When there has been none for two seconds it gets the
    /// round trip measured last, or the handshake's: a player whose client reports nothing keeps his own measure.
    pub(crate) fn timing_sample(&mut self, now_ms: f64) -> (bool, Option<f64>) {
        // A client can stop sending game inputs while old transport data remains
        // queued. Do not let a stale sample start another observation window.
        let fresh = self.last_ack_sample.is_some_and(|at| (0.0..2000.0).contains(&(now_ms - at)));
        let last = if fresh { None } else { self.last_rtt };
        (std::mem::take(&mut self.path_changed), self.measurement.take().filter(|_| fresh).or(last))
    }

    /// Updates RTT/loss metrics and evaluates the `CONGESTED_MS` (120 ms) / `CLEAR_MS` (50 ms)
    /// congestion hysteresis state machine (`UdpPeer.stateBacklog`).
    pub fn update_congestion(&mut self, conn: &mut Connection, now_ms: f64) {
        if self.measured_path != Some(self.path) {
            self.measured_path = Some(self.path);
            self.path_changed = true;
            self.measurement = None;
            self.last_ack_sample = conn.rtt_sample_at;
        }
        if conn.rtt_sample_at != self.last_ack_sample {
            self.last_ack_sample = conn.rtt_sample_at;
            self.measurement = Some(conn.latest_rtt);
        }
        if conn.rtt.is_finite() && self.last_rtt != Some(conn.rtt) {
            self.last_rtt = Some(conn.rtt);
            self.metrics.record_rtt(conn.rtt);
        }
        self.metrics.record_loss(conn.recent_loss(now_ms));
        let backlog = conn.backlog();
        if backlog > STATE_BACKLOG_BYTES {
            self.clear_since = None;
            let since = *self.congested_since.get_or_insert(now_ms);
            if now_ms - since >= CONGESTED_MS {
                self.state_congested = true;
            }
        } else {
            self.congested_since = None;
            if self.state_congested {
                let since = *self.clear_since.get_or_insert(now_ms);
                if now_ms - since >= CLEAR_MS {
                    self.state_congested = false;
                    self.clear_since = None;
                }
            }
        }
    }

    /// Queues a message or binary datagram on `lane` (`UdpPeer.sendEncoded`, `UdpPeer.sendBinary`,
    /// and `GameSession.entityPacket` and `src/game-session.js`).
    #[allow(clippy::too_many_arguments)]
    pub fn send_lane(
        &mut self,
        conn: &mut Connection,
        lane: Lane,
        text: bool,
        payload: &[u8],
        captured_at_unix_ms: Option<u64>,
        unix_now_ms: u64,
        now_ms: f64,
        own: bool,
    ) -> bool {
        let lane_name = match lane {
            Lane::State => "state",
            Lane::Events => "events",
            Lane::Bulk => "bulk",
        };
        let limit = if lane == Lane::Events {
            EVENTS_MESSAGE_BYTES
        } else {
            STATE_MESSAGE_BYTES
        };
        if payload.is_empty() || payload.len() > limit {
            self.metrics.record_drop(lane_name);
            return false;
        }
        if lane == Lane::State {
            // The snapshot host keeps each client inside its byte budget by skipping whole
            // snapshots; this only counts what is offered. Stale or congested snapshot parts are
            // dropped, but never a player's own datagram.
            self.state_budget.offer(payload.len());
            if !own {
                if let Some(captured) = captured_at_unix_ms {
                    if unix_now_ms.saturating_sub(captured) > STATE_STALE_MS {
                        self.state_stale_drops = self.state_stale_drops.saturating_add(1);
                        self.metrics.record_drop("state");
                        return false;
                    }
                }
                self.update_congestion(conn, now_ms);
                if self.state_congested {
                    self.metrics.record_drop("state");
                    return false;
                }
            }
        } else if lane == Lane::Events && conn.backlog() > EVENTS_MESSAGE_BYTES {
            self.metrics.record_drop("events");
            conn.close(close_code::PROTOCOL as u64, b"events backlog");
            return false;
        }
        match conn.queue(lane, text, payload) {
            Ok(true) => {
                self.metrics
                    .record_out(payload.len(), lane_name, now_ms as u64);
                true
            }
            _ => {
                self.metrics.record_drop(lane_name);
                false
            }
        }
    }

    /// Builds the per-peer transport diagnostics JSON object (`UdpPeer.transportStats` in
    /// and `GameSession.transportDiagnostics`).
    pub fn stats(&mut self, conn: &mut Connection, now_ms: f64) -> Value {
        self.update_congestion(conn, now_ms);
        let snap = self.metrics.snapshot(now_ms as u64);
        let mut obj = snap.as_object().cloned().unwrap_or_default();
        obj.insert("transport".to_string(), Value::String("udp".to_string()));
        obj.insert(
            "path".to_string(),
            json!({
                "kind": self.path.kind,
                "family": self.path.family,
                "address": self.path.address.ip().to_string(),
                "port": self.path.address.port(),
            }),
        );
        obj.insert("stateCongested".to_string(), Value::Bool(self.state_congested));
        // Reliable bytes written but not yet sent or acknowledged (lost and owed again).
        obj.insert("backlogBytes".to_string(), json!(conn.backlog()));
        obj.insert("stateStaleDrops".to_string(), json!(self.state_stale_drops));
        obj.insert(
            "stateBudgetDrops".to_string(),
            json!(self.state_budget_drops),
        );
        obj.insert(
            "stateInvalidDrops".to_string(),
            json!(self.state_invalid_drops),
        );
        obj.insert(
            "stateBudget".to_string(),
            json!({
                "bytesPerSecond": self.state_budget.rate as u64,
                "burstBytes": self.state_budget.burst as u64,
                "availableBytes": self.state_budget.available(now_ms).floor() as i64,
                "offeredBytes": self.state_budget.offered_bytes,
                "denied": self.state_budget.denied,
            }),
        );
        obj.insert(
            "datagramsAcked".to_string(),
            json!(conn.stats.datagram_packets_acked),
        );
        obj.insert(
            "datagramsLost".to_string(),
            json!(conn.stats.datagram_packets_lost),
        );
        Value::Object(obj)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_samples_are_single_use_and_expire_while_idle() {
        let path = PeerPath::direct("127.0.0.1:9000".parse().unwrap());
        let mut peer = UdpPeerState::new("id".into(), "name".into(), 1, "127.0.0.1".into(), path, 0, 0.);
        peer.last_ack_sample = Some(500.);
        peer.path_changed = true;
        peer.measurement = Some(80.);
        assert_eq!(peer.timing_sample(501.), (true, Some(80.)));
        assert_eq!(peer.timing_sample(502.), (false, None));
        peer.measurement = Some(310.);
        assert_eq!(peer.timing_sample(2500.), (false, None));
    }

    // No sample at all, or none for two seconds: the authority gets the last measure, never its own default.
    #[test]
    fn a_player_without_new_samples_keeps_the_round_trip_measured_last() {
        let path = PeerPath::direct("127.0.0.1:9000".parse().unwrap());
        let mut peer = UdpPeerState::new("id".into(), "name".into(), 1, "127.0.0.1".into(), path, 0, 0.);
        let key = |own: u8| bfe_transport::crypto::Aead::new([own; 32]).unwrap();
        let keys = bfe_transport::handshake::Keys { send: key(1), receive: key(2), local: 1, remote: 2 };
        let mut link = Connection::new(keys, "127.0.0.1:9000".parse().unwrap(), 0., 20.);
        peer.update_congestion(&mut link, 100.);
        assert_eq!(peer.timing_sample(100.), (true, Some(20.)), "the handshake's before the first sample");
        (link.rtt, link.latest_rtt, link.rtt_sample_at) = (30., 34., Some(500.));
        peer.update_congestion(&mut link, 500.);
        assert_eq!(peer.timing_sample(500.), (false, Some(34.)));
        assert_eq!(peer.timing_sample(2400.), (false, None));
        for now in [2500., 3000., 60_000.] {
            peer.update_congestion(&mut link, now);
            assert_eq!(peer.timing_sample(now), (false, Some(30.)), "at {now}");
        }
    }
}
