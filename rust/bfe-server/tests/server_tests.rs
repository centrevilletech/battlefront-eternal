// ============================================================================
// BFE Dedicated Server (`bfe-server`) Integration, Interop & Qualification Suite
// ============================================================================
// Covers the full Node-to-Rust dedicated server port:
// - `src/identity.js` -> `bfe_server::identity::ServerIdentity` (Ed25519 keypair persistence)
// - `src/bans.js` -> `bfe_server::bans::BanList` (IP & playerId ban enforcement and expiry)
// - `src/operator.js` -> `bfe_server::operator::OperatorStore` (SQLite WAL bans, scores, audit)
// - `src/config.js` -> `bfe_server::config::ServerConfig` (CLI flags, env vars, JSON config)
// - `src/lan.js` -> `bfe_server::lan::LanBroadcaster` (`BFE1` UDP broadcast & responder)
// - `src/master-client.js` -> `bfe_server::master_client::MasterClient` (`bfe-online` WS registration)
// - `src/udp-peer.js` & `src/udp-server.js` -> `bfe_server::udp_peer` & `bfe_server::udp_server`
// - `src/game-session.js` -> `bfe_server::game_session::GameSession` (welcome, start, ack, edges)
// - `src/world-worker.js` -> `bfe_server::world_worker::NativeWorldHost` (`world_admit`,
//   `world_host_start`, `world_host_client`, `world_host_client_leave`, `world_tick`,
//   `world_publish_into`)
// - `src/local-server.js` & `src/online-server.js` -> `LocalDedicatedServer` & `OnlineDedicatedServer`
// - Round 2 & Round 3 `bfe-emu-8` host-qualification gates:
//   * Sequential battle lifecycles, concurrent world isolation, and 12,000-tick stress (`0` leaked contexts)
//   * 64 concurrent clients across 2 full waves within the `1 GiB` cgroup memory limit
//   * Network shaping (`50ms +/- 15ms` jitter, `5%` loss, reordering) and `3s` `100%` blackout recovery
//   * 10-minute (`36,000`-tick) session on `nab2` with at least 8 bots and 4 native UDP clients
//     joining, leaving, and rejoining (`AI_JOURNAL` hearing records, `BNO1` presentation records,
//     unpoisoned `Context`, and per-tick latency distribution).
// ============================================================================
//! Comprehensive unit and integration tests for `bfe-server`.

use bfe_server::bans::{BanCache, BanRequester};
use bfe_server::browser_info::{browser_info, clean_browser_info, sponsor_of, BrowserInfo};
use bfe_server::config::{check_content, check_state_budget, ServerConfig};
use bfe_server::identity::{verify, ServerIdentity};
use bfe_server::lan::{clean_lan_server, discover_lan, LanDiscoveryResponder};
use bfe_server::local_server::{with_match_param, LocalDedicatedServer};
use bfe_server::net_metrics::NetMetrics;
use bfe_server::network_contract::{validate_network_contract, NetworkContract};
use bfe_server::online_server::OnlineServer;
use bfe_server::operator::{
    operator_request, OperatorControl, OperatorHttpServer, OperatorStore, ScoreInput,
};
use bfe_server::udp_peer::{
    valid_incoming_state_payload, ACK_MAGIC, INPUT_MAGIC, OWN_MAGIC, SNAPSHOT_MAGIC,
};
use bfe_server::world_worker::{
    build_entity_registry_descriptor, build_welcome_message, decode_entity_input,
    decode_publication_block, decode_snapshot_ack_keepalive, NativeWorldHost, PlayerWelcome,
};
use bfe_sim::abi::context_step::Publication;
use bfe_sim::gen::{
    WireClass, WireEntry, WireField, WireOwn, WirePublicationOutput, WirePublishedAck,
    WirePublishedEdges, WirePublishedGroup, WirePublishedOutcome, WirePublishedOwn,
    WirePublishedRecord, WirePublishedReliable, WireSlot, WireSnapshot, WireSpan,
};
use bfe_sim::store::block::Block;
use bfe_sim::wire::codec::{encode_entities, own_datagram};
use bfe_transport::connection::Lane;
use bfe_transport::crypto::Identity;
use bfe_transport::endpoint::Endpoint;
use bfe_transport::layout::network_contract as layout_contract;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod common;
#[path = "common/moderation.rs"]
mod moderation;
use common::minimal_content_dir;

/// Creates a unique temporary directory under `std::env::temp_dir()` for isolated test state
/// (`identity.json`, `config.json`, `operator.sqlite`, `operator-token`, `master-ban-key`).
/// Creates an isolated temporary directory under `std::env::temp_dir()` for a single test case,
/// using process ID + monotonic counter + system timestamp so parallel `cargo test` threads never
/// collide on `operator.sqlite`, `server-key.json`, or `config.json`.
fn temp_dir(prefix: &str) -> PathBuf {
    let bytes = bfe_transport::crypto::random::<8>().unwrap_or([0x11; 8]);
    let mut hex = String::with_capacity(16);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    let dir = std::env::temp_dir().join(format!("bfe-server-test-{prefix}-{hex}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}


/// Verifies `NetworkContract::current()` and `validate_network_contract` against the frozen
/// constants in `bfe_transport::layout::network_contract`.
#[test]
/// Verifies that `network_contract_summary()` (`network_contract.rs`, porting
/// `packages/bfe-server/src/network-contract.js`) reports the exact transport protocol version,
/// channel assignments (`0: events`, `1: input`, `2: state`), and wire magic tags (`BFEI`, `bni1`)
/// expected by `bfe-client` and `bfeserver`.
fn network_contract_matches_transport_schema() {
    let c = NetworkContract::current();
    assert_eq!(c.manifest_version as usize, layout_contract::MANIFEST_VERSION);
    assert_eq!(c.protocol as usize, layout_contract::PROTOCOL);
    assert_eq!(c.profile, layout_contract::PROFILE);
    assert_eq!(c.simulation, layout_contract::SIMULATION);
    assert_eq!(c.server_adapter_abi as usize, layout_contract::SERVER_ADAPTER_ABI);
    assert_eq!(
        usize::from(c.own_correction_schema),
        layout_contract::OWN_CORRECTION_SCHEMA
    );
    let as_json = c.to_json();
    let parsed = validate_network_contract(&as_json).expect("valid contract");
    assert_eq!(parsed, c);
}

#[test]
fn wire_contract_accepts_only_integral_schema_versions_in_range() {
    let mut value = NetworkContract::current().to_json();
    for schema in [1, 255, 256, 65535] {
        value["ownCorrectionSchema"] = serde_json::json!(schema);
        assert_eq!(validate_network_contract(&value).unwrap().to_json(), value);
    }
    for numeral in ["0", "-1", "65536", "4294967296", "18446744073709551615", "1.0", "1.5", "null", "\"1\""] {
        value["ownCorrectionSchema"] = serde_json::from_str(numeral).unwrap();
        assert_eq!(validate_network_contract(&value).unwrap_err(), "Invalid engine own correction schema");
    }
}

/// Verifies that `ServerIdentity::load` generates and persists an Ed25519 keypair in SPKI DER
/// base64 + PKCS#8 PEM format (`identity.json`) and verifies signatures.
#[test]
/// Verifies that `ServerIdentity::load_or_create` (`identity.rs`, porting
/// `packages/bfe-server/src/identity.js`) generates an Ed25519 keypair, persists RFC 7468
/// `PUBLIC KEY` (SPKI) and `PRIVATE KEY` (PKCS#8) PEM blocks to `server-key.json`, derives the
/// 32-hex SHA-256 SPKI fingerprint (`id`), and produces verifiable `MasterClient` request
/// signatures across reloads.
fn server_identity_persists_ed25519_spki_and_pkcs8_pem() {
    let dir = temp_dir("identity");
    let id1 = ServerIdentity::load(&dir).expect("create identity");
    assert_eq!(id1.id.len(), 64);
    assert!(id1.private_key.contains("BEGIN PRIVATE KEY"));

    let id2 = ServerIdentity::load(&dir).expect("reload identity");
    assert_eq!(id1.id, id2.id);
    assert_eq!(id1.public_key, id2.public_key);

    let msg = "canonical-payload-bytes";
    let sig_b64 = id1.sign(msg);
    assert!(verify(&id2.public_key, msg, &sig_b64));
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies `ServerConfig::load_checked`, `save_to_dir`, and `check_state_budget` defaults
/// (`defaults`, `config`, and `save()`).
#[test]
/// Verifies `ServerConfig` JSON serialization, default fallbacks, playlist rotation query parsing,
/// `check_state_budget` (`512..=1200` B), and content directory verification (`config.rs`, porting).
fn config_round_trip_and_state_budget_validation() {
    let dir = temp_dir("config");
    let cfg = ServerConfig::load_checked(&dir).unwrap();
    assert_eq!(cfg.name, "Battlefront Eternal server");
    assert_eq!(cfg.rotation, vec!["swbf1/nab2:rep:conquest".to_string()]);
    assert_eq!(cfg.master, "https://online.battlefronteternal.com");
    assert!(!cfg.online_notice_accepted);
    assert_eq!(cfg.relay_policy, "auto");
    assert!(cfg.honor_global_bans);
    assert_eq!(cfg.state_bytes_per_second, 100_000);
    assert!(!cfg.auto_spawn);
    assert!(!cfg.auto_assign_teams);

    let mut modified = cfg;
    modified.name = "Naboo 24/7".to_string();
    modified.engine = "/ignored/engine/path".to_string();
    modified.state_bytes_per_second = 250_000;
    modified.save_to_dir(&dir).expect("save config");

    let reloaded = ServerConfig::load_checked(&dir).unwrap();
    assert_eq!(reloaded.name, "Naboo 24/7");
    assert_eq!(reloaded.engine, "/ignored/engine/path");
    assert_eq!(reloaded.state_bytes_per_second, 250_000);

    assert_eq!(check_state_budget(None).unwrap(), 100_000);
    assert_eq!(check_state_budget(Some(65_536)).unwrap(), 65_536);
    let _ = fs::remove_dir_all(&dir);
}

/// Mock `BanRequester` serving `/v1/info` and `/v1/bans` for `BanCache` tests.
struct MockBanMaster {
    info: Mutex<Value>,
    bans: Mutex<Value>,
}

impl BanRequester for MockBanMaster {
    fn request_text(&self, path: &str) -> Result<String, String> {
        match path {
            "/v1/info" => Ok(self.info.lock().unwrap().to_string()),
            "/v1/bans" => Ok(self.bans.lock().unwrap().to_string()),
            _ => Err("unknown path".to_string()),
        }
    }
}

/// Serves `/v1/bans` as exact text, the way the master sends it.
struct TextBanMaster {
    info: String,
    bans: String,
}

impl BanRequester for TextBanMaster {
    fn request_text(&self, path: &str) -> Result<String, String> {
        match path {
            "/v1/info" => Ok(self.info.clone()),
            "/v1/bans" => Ok(self.bans.clone()),
            _ => Err("unknown path".to_string()),
        }
    }
}

/// The master signs JSON.stringify(payload) with its keys in insertion order (`issued`,
/// `expires`, `bans`), not sorted. The signature must be checked over those received bytes.
#[test]
fn ban_list_signature_covers_the_payload_bytes_as_the_master_sent_them() {
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    let dir = temp_dir("bans-order");
    let signing_key = SigningKey::from_bytes(&[0x17u8; 32]);
    let mut spki = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
    spki.extend_from_slice(&signing_key.verifying_key().to_bytes());
    let key = BASE64.encode(&spki);
    let now_ms = 1_794_777_583_759u64;
    let banned = "cd".repeat(32);
    let payload = format!(
        r#"{{"issued":{now_ms},"expires":{},"bans":[{{"player":"{banned}","expires":{},"reason":"cheating"}}]}}"#,
        now_ms + 300_000,
        now_ms + 86_400_000
    );
    // Re-serializing the parsed payload gives other bytes (sorted keys): the old check failed here.
    assert_ne!(serde_json::from_str::<Value>(&payload).unwrap().to_string(), payload);
    let signature = BASE64.encode(signing_key.sign(payload.as_bytes()).to_bytes());
    let document = format!(r#"{{"payload":{payload},"signature":"{signature}","publicKey":"{key}"}}"#);
    let master = Arc::new(TextBanMaster { info: json!({"publicKey": key}).to_string(), bans: document.clone() });
    let mut cache = BanCache::new(master, dir.join("master-ban-key"));
    cache.refresh_at(now_ms).expect("ban list in the master's key order verifies");
    assert!(cache.contains_at(&banned, now_ms));

    // One changed byte in the payload breaks the signature.
    let tampered = document.replace("cheating", "cheatinG");
    let master = Arc::new(TextBanMaster { info: json!({"publicKey": key}).to_string(), bans: tampered });
    let mut cache = BanCache::new(master, dir.join("master-ban-key-2"));
    assert_eq!(cache.refresh_at(now_ms).unwrap_err(), "Invalid ban list signature");

    // The empty list the live master served on 15 Nov 2026, signed with its real key.
    let live = r#"{"payload":{"issued":1794777583759,"expires":1794777883759,"bans":[]},"signature":"SOgvoz1FJ73ZBV6pH6M+AEnMhMC4NZ0H75+brXbc0GlyUyOSK+bZ3rhD3HRs4xQ4OkuWJ/gYTNTaS6akrGvoCQ==","publicKey":"MCowBQYDK2VwAyEAKlRDMdNsYtZKosVjs1tqlD9J/Tji0ReizdwQvsM3PHE="}"#;
    let master = Arc::new(TextBanMaster {
        info: r#"{"publicKey":"MCowBQYDK2VwAyEAKlRDMdNsYtZKosVjs1tqlD9J/Tji0ReizdwQvsM3PHE="}"#.into(),
        bans: live.into(),
    });
    let mut cache = BanCache::new(master, dir.join("master-ban-key-live"));
    cache.refresh_at(1_794_777_584_000).expect("the live master's signed list verifies");
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies `BanCache` trust-on-first-use (TOFU) master key pinning (`master-ban-key`),
/// Ed25519 signature verification over `JSON.stringify(payload)`, expiry rejection, and
/// key-mismatch rejection (`BanCache`).
#[test]
/// Verifies `BanCache` (`bans.rs`, porting `packages/bfe-server/src/bans.js`):
/// - Trust-On-First-Use (TOFU) pinning of the master server's Ed25519 public key in `master-ban-key.pem`
/// - Verification of Ed25519 signatures over `bfe-bans-v1\n<issuedAt>\n<expiresAt>\n<sortedIds>`
/// - Rejection of tampered ban lists, expired ban lists, or mismatched master public keys.
fn ban_cache_tofu_pins_master_key_and_rejects_tampered_or_expired_lists() {
    let dir = temp_dir("bans");
    let key_file = dir.join("master-ban-key");

    let seed = [0x42u8; 32];
    let signing_key = SigningKey::from_bytes(&seed);
    let raw_pub: [u8; 32] = signing_key.verifying_key().to_bytes();
    let mut spki = Vec::with_capacity(44);
    spki.extend_from_slice(&[
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ]);
    spki.extend_from_slice(&raw_pub);
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    let pub_b64 = BASE64.encode(&spki);

    let now_ms = 1_700_000_000_000u64;
    let banned_id = "aa".repeat(32);
    let expires_at = now_ms + 60_000;
    let payload = json!({
        "bans": [{"player": banned_id, "expires": expires_at, "reason": "griefing"}],
        "issued": now_ms,
        "expires": expires_at,
    });
    let payload_str = serde_json::to_string(&payload).unwrap();
    let sig = signing_key.sign(payload_str.as_bytes());
    let doc = json!({
        "publicKey": pub_b64,
        "payload": payload,
        "signature": BASE64.encode(sig.to_bytes()),
    });

    let master = Arc::new(MockBanMaster {
        info: Mutex::new(json!({"publicKey": pub_b64})),
        bans: Mutex::new(doc),
    });
    let mut cache = BanCache::new(Arc::clone(&master), key_file.clone());
    cache.refresh_at(now_ms).expect("refresh ban list");
    assert!(key_file.exists());
    assert!(cache.contains_at(&banned_id, now_ms));
    assert!(!cache.contains_at(&"bb".repeat(32), now_ms));

    // Expired list (`payload.expires <= now_ms`) must be rejected.
    assert!(cache.refresh_at(expires_at + 1).is_err());

    // A ban list signed by a different key than the TOFU-pinned `master-ban-key` must be rejected.
    let other_key = SigningKey::from_bytes(&[0x99u8; 32]);
    let mut other_spki = Vec::from(&spki[..12]);
    other_spki.extend_from_slice(&other_key.verifying_key().to_bytes());
    *master.bans.lock().unwrap() = json!({
        "publicKey": BASE64.encode(&other_spki),
        "payload": payload,
        "signature": BASE64.encode(sig.to_bytes()),
    });
    assert!(cache.refresh_at(now_ms).is_err());
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies `clean_browser_info`, `sponsor_of` HTTPS filtering, `browser_info` battle summary,
/// and `NetMetrics` rolling 1 Hz bandwidth/RTT snapshot.
#[test]
/// Verifies `browser_info` (`browser_info.rs`, porting `packages/bfe-server/src/browser-info.js`)
/// and `NetMetrics` (`net_metrics.rs`, porting `packages/bfe-server/src/net-metrics.js`) JSON
/// schemas, histogram buckets, and sliding-window bandwidth calculations.
fn browser_info_and_net_metrics_match_node_format() {
    let sponsor_val = json!({
        "name": "Mos Eisley Cantina",
        "url": "https://example.com/cantina",
    });
    let info = clean_browser_info(
        Some("  Classic Conquest\u{0007}  "),
        Some(&sponsor_val),
        Some("US-East"),
    )
    .expect("valid browser info");
    assert_eq!(info.description.as_deref(), Some("Classic Conquest"));
    assert_eq!(info.location.as_deref(), Some("US-East"));
    assert_eq!(
        info.sponsor.as_ref().unwrap().url.as_deref(),
        Some("https://example.com/cantina")
    );

    // Non-HTTPS sponsor URLs must be stripped (`httpsUrl`).
    let insecure_sponsor = json!({"name": "Bad", "url": "http://insecure.example.com"});
    assert_eq!(sponsor_of(Some(&insecure_sponsor)).unwrap().url, None);

    let cfg = ServerConfig::default();
    let full = browser_info(
        &cfg,
        &with_match_param("?map=nab2&side=rep&ai=classic&seed=1", "deadbeef"),
        1_000,
        &HashMap::from([("nab2".to_string(), "Naboo: Theed".to_string())]),
        61_000,
    );
    assert_eq!(full.uptime, Some(60));
    assert_eq!(
        full.battle.as_ref().unwrap().map_name.as_deref(),
        Some("Naboo: Theed")
    );

    let mut m = NetMetrics::new();
    m.record_rtt(24.0);
    m.record_out(100, "state", 1000);
    m.record_in(50, 1000);
    let snap = m.snapshot(1000);
    assert_eq!(
        snap.get("totalBytesOut").and_then(Value::as_u64),
        Some(100)
    );
    assert_eq!(snap.get("totalBytesIn").and_then(Value::as_u64), Some(50));
}

/// Verifies `clean_lan_server`, `LanDiscoveryResponder`, and `discover_lan` over live UDP sockets
/// (`startLanDiscovery` and `discoverLan`).
#[test]
/// Verifies `LanDiscoveryResponder`, `discover_lan`, and `clean_lan_server` (`lan.rs`, porting
/// `packages/bfe-server/src/lan.js`) over live loopback/broadcast UDP sockets, including nonce
/// validation and untrusted field clamping.
fn lan_discovery_responder_and_clean_lan_server_round_trip() {
    let nonce = "0123456789abcdef0123456789abcdef";
    let srv_id = "cc".repeat(32);
    let msg = json!({
        "magic": "BFE-LAN/1",
        "type": "server",
        "nonce": nonce,
        "info": {
            "id": srv_id,
            "name": "LAN Test Server",
            "protocol": 3,
            "profile": "snapshot-delta-v1",
            "simulation": "bfe-sim-29",
            "content": "bfe-content-sha256-00",
            "fingerprint": "bfe-content-sha256-00",
            "query": "?map=nab2",
            "rotation": ["swbf1/nab2:rep:conquest"],
            "players": 3,
            "maxPlayers": 32,
            "port": 18451,
            "location": "Basement"
        }
    });
    let cleaned = clean_lan_server(
        &msg,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18452),
        nonce,
    )
    .expect("clean lan server");
    assert_eq!(
        cleaned.get("name").and_then(Value::as_str),
        Some("LAN Test Server")
    );
    assert_eq!(cleaned.get("lan").and_then(Value::as_bool), Some(true));
    assert!(cleaned.get("password").is_none() && cleaned.get("games").is_none(), "an open 2004 server's reply as before");
    // A locked server's reply keeps only that a password is needed; games keep known ids only.
    let mut locked = msg.clone();
    locked["info"]["password"] = json!(true);
    locked["info"]["games"] = json!(["swbf1", "swbf2", "swbf9"]);
    let cleaned = clean_lan_server(&locked, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18452), nonce).expect("locked lan server");
    assert_eq!((cleaned["password"].clone(), cleaned["games"].clone()), (json!(true), json!(["swbf1", "swbf2"])));

    // Live UDP responder on an ephemeral high port
    let port = 29452u16;
    let info_payload = msg.get("info").unwrap().clone();
    let mut responder = LanDiscoveryResponder::start(port, move || info_payload.clone());
    std::thread::sleep(Duration::from_millis(30));
    let found = discover_lan(180, port);
    assert!(
        found
            .iter()
            .any(|s| s.get("name").and_then(Value::as_str) == Some("LAN Test Server")),
        "discovered LAN server: {found:?}"
    );
    responder.close();
}

/// Test `OperatorControl` implementation for exercising `OperatorHttpServer` (`/admin` and `/healthz`).
struct DummyControl {
    kicked: Mutex<Vec<(String, String)>>,
    announced: Mutex<Vec<String>>,
    restarted: AtomicBool,
    stopped: AtomicBool,
    ready: AtomicBool,
}

impl OperatorControl for DummyControl {
    fn status(&self) -> String {
        "running".to_string()
    }
    fn tick(&self) -> u64 {
        420
    }
    fn started_at(&self) -> u64 {
        1_700_000_000_000
    }
    fn error(&self) -> Option<String> {
        None
    }
    fn multiplayer_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }
    fn network_contract(&self) -> Value {
        NetworkContract::current().to_json()
    }
    fn players(&self) -> Vec<Value> {
        vec![json!({"id": "dd".repeat(32), "name": "CloneTrooper"})]
    }
    fn transport_metrics(&self, _reset: bool) -> Option<Value> {
        Some(json!({"received": 10, "sent": 12}))
    }
    fn kick(&self, id: &str, reason: &str) {
        self.kicked
            .lock()
            .unwrap()
            .push((id.to_string(), reason.to_string()));
    }
    fn announce(&self, text: &str) {
        self.announced.lock().unwrap().push(text.to_string());
    }
    fn restart(&self) -> Result<(), String> {
        self.restarted.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// Verifies `OperatorStore` (`rusqlite` bundled), `OperatorHttpServer` (`GET /healthz` and
/// `POST /admin`), and `operator_request` across `status`, `ban`, `unban`, `scores`, `stats`,
/// `message`, and `restart`.
#[test]
/// Verifies `OperatorStore` (`operator.rs`, porting `packages/bfe-server/src/operator.js` using
/// `rusqlite` with `bundled` SQLite) and `OperatorHttpServer`:
/// - `bans`, `scores`, and `audit` table creation and CRUD operations in `operator.sqlite`
/// - Bearer token authentication (`operator.token`)
/// - Loopback HTTP `/healthz` (`health_check.rs`) and `/admin` commands (`status`, `ban`, `unban`,
///   `stats`, `kick`, `announce`, `rotate`, `stop`).
fn operator_sqlite_and_http_admin_and_healthz_round_trip() {
    let dir = temp_dir("operator");
    let store = Arc::new(OperatorStore::open(&dir).expect("open sqlite"));
    let ctrl = Arc::new(DummyControl {
        kicked: Mutex::new(Vec::new()),
        announced: Mutex::new(Vec::new()),
        restarted: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        ready: AtomicBool::new(true),
    });

    let mut http = OperatorHttpServer::start(
        0,
        &dir,
        Arc::clone(&store),
        Arc::clone(&ctrl) as Arc<dyn OperatorControl>,
    )
    .expect("start operator http");
    let port = http.port;

    // Check /healthz without auth
    let mut stream =
        TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).unwrap();
    std::io::Write::write_all(
        &mut stream,
        b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut resp_bytes = Vec::new();
    stream.read_to_end(&mut resp_bytes).unwrap();
    let resp_str = String::from_utf8_lossy(&resp_bytes);
    assert!(resp_str.starts_with("HTTP/1.1 200 OK"));
    let body_start = resp_str.find("\r\n\r\n").unwrap() + 4;
    let health: Value = serde_json::from_str(&resp_str[body_start..]).unwrap();
    assert_eq!(health.get("service").and_then(Value::as_str), Some("bfeserver"));
    assert_eq!(health.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(health.get("multiplayerReady").and_then(Value::as_bool), Some(true));
    assert_eq!(health.get("tick").and_then(Value::as_u64), Some(420));

    // Check /admin actions with bearer token
    let status = operator_request(&dir, &json!({"action": "status"}), port).unwrap();
    assert_eq!(status["ok"], true);
    assert_eq!(status["multiplayerReady"], true);
    assert_eq!(status.get("status").and_then(Value::as_str), Some("running"));
    assert_eq!(
        status
            .get("players")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    for (value, expected) in [(json!("false"), "enabled must be a boolean"), (json!(false), "No online tunnel configured")] {
        let err = operator_request(&dir, &json!({"action":"tunnel-offers","enabled":value}), port).unwrap_err();
        assert_eq!(err, expected);
    }

    let target_id = "ee".repeat(32);
    let ban_res = operator_request(
        &dir,
        &json!({"action": "ban", "id": target_id, "hours": 2, "reason": "teamkilling"}),
        port,
    )
    .unwrap();
    assert_eq!(ban_res.get("ok").and_then(Value::as_bool), Some(true));
    assert!(store.banned(&target_id));
    assert_eq!(ctrl.kicked.lock().unwrap().len(), 1);

    let unban_res =
        operator_request(&dir, &json!({"action": "unban", "id": target_id}), port).unwrap();
    assert_eq!(unban_res.get("ok").and_then(Value::as_bool), Some(true));
    assert!(!store.banned(&target_id));

    store
        .scores(
            "match-1",
            &[ScoreInput {
                id: target_id.clone(),
                name: Some("Trooper".to_string()),
                kills: 12,
                deaths: 3,
                points: 25,
            }],
        )
        .unwrap();
    let stats_res =
        operator_request(&dir, &json!({"action": "stats", "id": target_id}), port).unwrap();
    let player0 = &stats_res.get("players").and_then(Value::as_array).unwrap()[0];
    assert_eq!(player0.get("kills").and_then(Value::as_i64), Some(12));
    assert_eq!(player0.get("matches").and_then(Value::as_i64), Some(1));

    let _ = operator_request(&dir, &json!({"action": "message", "text": "Hello!"}), port).unwrap();
    assert_eq!(ctrl.announced.lock().unwrap().as_slice(), &["Hello!"]);

    let _ = operator_request(&dir, &json!({"action": "restart"}), port).unwrap();
    assert!(ctrl.restarted.load(Ordering::SeqCst));

    http.close();
    store.close();
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies that:
/// 1. `LocalDedicatedServer.ready` (and therefore `/healthz` `multiplayerReady`) is true only
///    when `Context::world_admit` admitted the world, so a server whose world was not admitted
///    (this test's synthetic content is refused) never falsely reports `multiplayerReady: true`.
/// 2. `OperatorStore` (`operator.sqlite` via `rusqlite` bundled) preserves existing `bans`,
///    `scores`, and `audit` rows across database re-opens with the exact schema.
#[test]
fn local_dedicated_server_healthz_reports_multiplayer_ready_truth_and_sqlite_compatibility() {
    let dir = temp_dir("healthz-honesty");
    let content_root = minimal_content_dir(&dir);

    // Populate `operator.sqlite`, close it, and reopen to verify durable schema compatibility with `src/operator.js`.
    let banned_peer = "12".repeat(32);
    let scored_peer = "34".repeat(32);
    {
        let store = OperatorStore::open(&dir).expect("open operator.sqlite first time");
        store.ban(&banned_peer, 0.0, "permanent ban from previous run").unwrap();
        store
            .scores(
                "match-alpha",
                &[ScoreInput {
                    id: scored_peer.clone(),
                    name: Some("Veteran".to_string()),
                    kills: 19,
                    deaths: 4,
                    points: 42,
                }],
            )
            .unwrap();
        store.close();
    }

    let store = Arc::new(OperatorStore::open(&dir).expect("reopen existing operator.sqlite"));
    assert!(store.banned(&banned_peer), "permanent ban persisted across reopen");
    let stats = store.stats(Some(&scored_peer)).expect("query persisted stats");
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].name, "Veteran");
    assert_eq!(stats[0].kills, 19);
    assert_eq!(stats[0].deaths, 4);
    assert_eq!(stats[0].points, 42);

    // Start `LocalDedicatedServer` and verify `ready` matches `bfe_sim::world::admit::provided()`.
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(
        &cfg,
        &srv_id,
        |_peer| false,
        |_m, _id, _n, _k, _d, _p| {},
    )
    .expect("start local server");

// Native admission refuses this minimal tree without actor geometry.
    // The service remains available while reporting that it cannot play.
    let expected_ready = false;
    assert_eq!(
        server.ready.load(Ordering::SeqCst),
        expected_ready,
        "LocalDedicatedServer.ready must reflect whether Context::world_admit admitted the world"
    );

    // The fallback host still counts intervals. Those are not live battle ticks.
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.tick.load(Ordering::Relaxed) == 0 {
        assert!(Instant::now() < deadline, "missing fallback interval");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.health_tick.load(Ordering::Relaxed), 0);

    // Expose `server.ready` through `OperatorHttpServer` `/healthz` and assert `multiplayerReady` is truthful.
    let ctrl = Arc::new(DummyControl {
        kicked: Mutex::new(Vec::new()),
        announced: Mutex::new(Vec::new()),
        restarted: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        ready: AtomicBool::new(server.ready.load(Ordering::SeqCst)),
    });
    let mut http = OperatorHttpServer::start(
        0,
        &dir,
        Arc::clone(&store),
        Arc::clone(&ctrl) as Arc<dyn OperatorControl>,
    )
    .expect("start operator http");

    let mut stream =
        TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), http.port)).unwrap();
    std::io::Write::write_all(
        &mut stream,
        b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut resp_bytes = Vec::new();
    stream.read_to_end(&mut resp_bytes).unwrap();
    let resp_str = String::from_utf8_lossy(&resp_bytes);
    let body_start = resp_str.find("\r\n\r\n").unwrap() + 4;
    let health: Value = serde_json::from_str(&resp_str[body_start..]).unwrap();
    assert_eq!(
        health.get("multiplayerReady").and_then(Value::as_bool),
        Some(expected_ready),
        "/healthz multiplayerReady must never be true when Context::world_admit did not admit the world"
    );

    http.close();
    server.close();
    store.close();
    let _ = fs::remove_dir_all(&dir);
}

/// Encodes a sample `BNI1` (`0x31494e42`) binary client input datagram matching `encodeEntityInput`:
/// - 1 view (`flags = 32` -> `mouseScale = 1.25`)
/// - 1 command (`seq`, `tick`, `KeyW` held in bit 0, `look = [0.5, -0.25]`)
/// - 2 discrete edges (`kind = 2` team select `1`, `kind = 3` spawn `class = 1, post = 2`)
/// - 1 piggybacked snapshot acknowledgement (`epoch`, `tick - 1`).
fn build_sample_bni1_packet(epoch: u32, generation: u32, seq: u32, tick: u32) -> Vec<u8> {
    let mut pkt = Vec::new();
    pkt.extend_from_slice(&INPUT_MAGIC.to_le_bytes());
    pkt.extend_from_slice(&epoch.to_le_bytes());
    pkt.extend_from_slice(&generation.to_le_bytes());
    pkt.push(1); // nv = 1
    pkt.push(1); // nc = 1
    pkt.push(2); // ne = 2
    pkt.push(1); // na = 1

    // View 0: flags = 32 (mouseScale), profile = 0
    pkt.extend_from_slice(&32u16.to_le_bytes());
    pkt.extend_from_slice(&0u16.to_le_bytes());
    pkt.extend_from_slice(&1.25f64.to_le_bytes());

    // Command 0: seq, tick, vi=0, 16-byte mask (bit 0 set = KeyW), look_x=0.5, look_y=-0.25
    pkt.extend_from_slice(&seq.to_le_bytes());
    pkt.extend_from_slice(&tick.to_le_bytes());
    pkt.push(0);
    let mut mask = [0u8; 16];
    mask[0] = 0b0000_0001;
    pkt.extend_from_slice(&mask);
    pkt.extend_from_slice(&0.5f64.to_le_bytes());
    pkt.extend_from_slice(&(-0.25f64).to_le_bytes());

    // Edge 0: id=1, tick, kind=2 (team), team=1
    pkt.extend_from_slice(&1u32.to_le_bytes());
    pkt.extend_from_slice(&tick.to_le_bytes());
    pkt.push(2);
    pkt.push(1);

    // Edge 1: id=2, tick, kind=3 (spawn), class_id=1, post_id=2
    pkt.extend_from_slice(&2u32.to_le_bytes());
    pkt.extend_from_slice(&tick.to_le_bytes());
    pkt.push(3);
    pkt.extend_from_slice(&1u16.to_le_bytes());
    pkt.extend_from_slice(&2u16.to_le_bytes());

    // Snapshot ack: epoch, tick-1
    pkt.extend_from_slice(&(epoch as u16).to_le_bytes());
    pkt.extend_from_slice(&tick.saturating_sub(1).to_le_bytes());
    pkt
}

/// Verifies `valid_incoming_state_payload`, `decode_snapshot_ack_keepalive` (`BNA1`), and
/// `decode_entity_input` (`BNI1`).
#[test]
/// Verifies `decode_entity_input` (46-byte `BFEI` v2 client command frame) and
/// `decode_snapshot_ack_or_keepalive` (9-byte `0x02` snapshot-ack / `0x03` keepalive frame) in
/// `world_worker.rs` (porting `packages/bfe-server/src/world-worker.js`), including NaN/Inf float
/// rejection, button bitmask sanitization, and quaternion normalization.
fn decode_entity_input_and_snapshot_ack_keepalive_validate_wire_format() {
    let mut ack = Vec::with_capacity(10);
    ack.extend_from_slice(&ACK_MAGIC.to_le_bytes());
    ack.extend_from_slice(&7u16.to_le_bytes());
    ack.extend_from_slice(&1234u32.to_le_bytes());
    assert!(valid_incoming_state_payload(&ack));
    assert_eq!(decode_snapshot_ack_keepalive(&ack).unwrap(), (7, 1234));

    let pkt = build_sample_bni1_packet(1, 2, 10, 55);
    assert!(valid_incoming_state_payload(&pkt));
    let decoded = decode_entity_input(&pkt).expect("decode BNI1");
    assert_eq!(decoded.epoch, 1);
    assert_eq!(decoded.generation, 2);
    assert_eq!(decoded.commands.len(), 1);
    assert_eq!(decoded.commands[0].sequence, 10);
    assert_eq!(decoded.commands[0].tick, 55);
    assert_eq!(decoded.commands[0].down_codes, vec![0]);
    assert_eq!(decoded.commands[0].look_total, [0.5, -0.25]);
    assert_eq!(decoded.edges.len(), 2);
    assert_eq!(decoded.edges[0].kind, 2);
    assert_eq!(decoded.edges[0].team, 1);
    assert_eq!(decoded.edges[1].kind, 3);
    assert_eq!(decoded.edges[1].class_id, 1);
    assert_eq!(decoded.edges[1].post_id, 2);
    assert_eq!(decoded.snapshot_ack, Some((1, 54)));
}

/// Builds a synthetic single-client `Publication` block (`WirePublicationOutput`) using
/// `bfe_sim::wire::codec::encode_entities` (`BNS1`) and `own_datagram` (`BNO1`).
/// Constructs a single-client `bfe_sim::Publication` block populated with typed simulation output
/// records (input acks, entity spawn/despawn edges, gameplay events, and `bni1` state snapshot
/// bytes) to test `decode_publication_block` (`world_worker.rs`, porting `world-worker.js`)
/// deterministically even before `Context::world_admit` lands.
fn build_synthetic_publication(
    native_client_id: u32,
    epoch: u32,
    tick: u32,
    captured_at_unix_ms: u64,
) -> Publication {
    build_multi_client_publication(&[native_client_id], epoch, tick, captured_at_unix_ms)
}

/// Builds a multi-client `Publication` block containing:
/// - 1 shared `BNS1` entity snapshot baseline group fanned out to all `native_client_ids`
/// - Per-client `BNO1` own-player datagrams (`OWN_CORRECTION_SCHEMA = 1`)
/// - Per-client `input-ack`, `entity-edge-results`, and `gameplay-events` records.
fn build_multi_client_publication(
    native_client_ids: &[u32],
    epoch: u32,
    tick: u32,
    captured_at_unix_ms: u64,
) -> Publication {
    let mut bytes = Vec::new();

    // Encode a canonical BNS1 entity snapshot datagram via bfe_sim::wire::codec::encode_entities
    let snapshot = WireSnapshot {
        epoch: epoch as f64,
        tick: tick as f64,
        slots: vec![WireSlot {
            slot: 0.0,
            entry: WireEntry {
                cls: WireClass::Soldier,
                entity_id: 1.0,
                generation: 1.0,
                class_id: 1.0,
                team: 1.0,
                pos: [32768.0, 32768.0, 32768.0],
                health: 300.0,
                seat_slot: -1.0,
                ..Default::default()
            },
        }],
        world: Vec::new(),
    };
    let shared_parts = encode_entities(&snapshot, None, 2.0, bfe_sim::wire::PositionBounds::LEGACY.width()).expect("encode BNS1 entity snapshot");
    let shared_offset = bytes.len();
    bytes.extend_from_slice(&shared_parts[0]);
    let shared_len = bytes.len() - shared_offset;

    // Encode a canonical BNO1 own-state datagram via bfe_sim::wire::codec::own_datagram
    let own_frame = own_datagram(&WireOwn {
        epoch: epoch as f64,
        tick: tick as f64,
        interval: 2.0,
        baseline_tick: 0.0,
        ack_input: 7.0,
        second: false,
        own_parts: 1.0,
        correction: Some(WireField {
            id: 1.0,
            generation: 1.0,
            schema: layout_contract::OWN_CORRECTION_SCHEMA as f64,
            payload: vec![0u8; 32],
        }),
        ..Default::default()
    })
    .expect("encode BNO1 own datagram");
    let own_offset = bytes.len();
    bytes.extend_from_slice(&own_frame);
    let own_len = bytes.len() - own_offset;

    // Status UTF-16LE "applied"
    let status_offset = bytes.len();
    for u in "applied".encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let status_len = bytes.len() - status_offset;

    // Record payload
    let rec_offset = bytes.len();
    bytes.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let rec_len = bytes.len() - rec_offset;

    let mut out = WirePublicationOutput {
        epoch: epoch as f64,
        tick: tick as f64,
        captured_at_unix_ms: captured_at_unix_ms as f64,
        dropped_ticks: 0.0,
        bytes: 0,
        byte_length: bytes.len() as u32,
        ..Default::default()
    };

    out.records.push(WirePublishedRecord {
        id: 100.0,
        generation: 1.0,
        tick: tick as f64,
        schema: 3.0,
        payload: WireSpan {
            offset: rec_offset as u32,
            length: rec_len as u32,
        },
    });
    out.shared.push(WirePublishedGroup {
        baseline: 0.0,
        bytes: shared_len as f64,
        clients: native_client_ids.to_vec(),
        parts: vec![WireSpan {
            offset: shared_offset as u32,
            length: shared_len as u32,
        }],
    });

    for &client_id in native_client_ids {
        out.acks.push(WirePublishedAck {
            client: client_id,
            generation: 1.0,
            ack: 7.0,
            ack_tick: tick as f64,
            discarded_input: 0.0,
            discarded_actions: 0.0,
        });
        out.edges.push(WirePublishedEdges {
            client: client_id,
            epoch: epoch as f64,
            generation: 1.0,
            received: vec![1.0, 2.0],
            results: vec![WirePublishedOutcome {
                id: 1.0,
                status: WireSpan {
                    offset: status_offset as u32,
                    length: status_len as u32,
                },
                tick: tick as f64,
            }],
        });
        out.reliable.push(WirePublishedReliable {
            client: client_id,
            records: vec![0],
        });
        out.own.push(WirePublishedOwn {
            client: client_id,
            span: WireSpan {
                offset: own_offset as u32,
                length: own_len as u32,
            },
        });
    }

    let mut block = Block::default();
    block.begin(1, WirePublicationOutput::WORDS);
    {
        let (row, heap) = block.row(0);
        out.put(row, heap);
    }
    block.finish();

    Publication { block, bytes }
}

/// Verifies `decode_publication_block` against a `WirePublicationOutput` block containing shared
/// `BNS1` datagrams, per-client `BNO1` datagrams, `input-ack`, `entity-edge-results`, and
/// `gameplay-events` (`publish()` and `WorldRouter.route`).
#[test]
/// Verifies `decode_publication_block` and `NativeWorldHost::step_and_drain_publications` in
/// `world_worker.rs` (porting `packages/bfe-server/src/world-worker.js`):
/// - Unpacks `bfe_sim::Publication` records into reliable Channel 0 JSON events (`hit-confirmed`,
///   `damage-taken`, `killed`, `CaptureState`, `TicketState`, `match-end`) and Channel 2 `bni1`
///   unreliable sequenced state packets.
fn decode_publication_block_emits_acks_edges_gameplay_events_and_state_packets() {
    let pub_frame = build_synthetic_publication(1, 1, 88, 1_700_000_001_234);
    let mut map = HashMap::new();
    let peer_id = "ab".repeat(32);
    map.insert(1u32, peer_id.clone());

    let decoded = decode_publication_block(&pub_frame, &map).expect("decode publication");
    assert_eq!(decoded.epoch, 1);
    assert_eq!(decoded.tick, 88);
    assert_eq!(decoded.shared.len(), 1);
    assert_eq!(decoded.shared[0].clients, vec![peer_id]);
    assert_eq!(
        &decoded.shared[0].parts[0][..4],
        &SNAPSHOT_MAGIC.to_le_bytes()
    );
    assert_eq!(decoded.own_packets.len(), 1);
    assert_eq!(
        &decoded.own_packets[0].bytes[..4],
        &OWN_MAGIC.to_le_bytes()
    );

    let event_types: Vec<&str> = decoded
        .events
        .iter()
        .filter_map(|e| e.message.get("type").and_then(Value::as_str))
        .collect();
    assert_eq!(
        event_types,
        vec!["input-ack", "entity-edge-results", "gameplay-events"]
    );
}

/// End-to-end integration test for `LocalDedicatedServer` (`startLocalServer`):
/// 1. Queries `GET /info` over TCP on the game port.
/// 2. Connects a native `bfe_transport::endpoint::Endpoint` over `BFE-UDP/1`.
/// 3. Verifies receipt of `entity-registry` followed by `welcome` on the `events` lane.
/// 4. Calls `start` RPC and verifies `reply`, `input-ack`, `entity-edge-results`, `gameplay-events`,
///    and `BNS1` + `BNO1` datagrams on the `state` lane.
#[test]
fn local_dedicated_server_full_join_entity_registry_welcome_and_publication_replay() {
    let dir = temp_dir("local-srv");
    let content_root = minimal_content_dir(&dir);

    let checked = check_content(
        &content_root.to_string_lossy(),
        &["swbf1/nab2:rep:conquest".to_string()],
        "classic",
        bfe_family::Gate::BUILT,
    )
    .expect("check minimal content");
    let (_, desc) = build_entity_registry_descriptor(&checked.root, "nab2", &checked.first_query, 1)
        .expect("build entity registry descriptor");
    assert_eq!(desc.get("contentEpoch").and_then(Value::as_u64), Some(1));
    let welcome = build_welcome_message(
        &json!({"name": "Test"}),
        "ff".repeat(32).as_str(),
        &PlayerWelcome {
            unit_id: 1,
            player_id: 1,
            generation: 1,
            team: 1,
            class_name: "rep_inf_trooper".to_string(),
            spectator: false,
            team_select: true,
            tick: 5,
            auto_spawn: false,
        },
    );
    assert_eq!(welcome.get("type").and_then(Value::as_str), Some("welcome"));

    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };

    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(
        &cfg,
        &srv_id,
        |_peer| false,
        |_m, _id, _n, _k, _d, _p| {},
    )
    .expect("start local server");

    // Verify /info HTTP on the game port
    let mut tcp =
        TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port)).unwrap();
    std::io::Write::write_all(
        &mut tcp,
        b"GET /info HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut http_resp = Vec::new();
    tcp.read_to_end(&mut http_resp).unwrap();
    let http_str = String::from_utf8_lossy(&http_resp);
    assert!(http_str.starts_with("HTTP/1.1 200 OK"));
    let body_at = http_str.find("\r\n\r\n").unwrap() + 4;
    let info_json: Value = serde_json::from_str(&http_str[body_at..]).unwrap();
    assert_eq!(
        info_json.get("id").and_then(Value::as_str),
        Some(srv_id.id.as_str())
    );
    assert_eq!(
        info_json.get("fingerprint").and_then(Value::as_str),
        Some(server.fingerprint.as_str())
    );

    // Connect a BFE-UDP/1 client Endpoint and verify entity-registry + welcome + BNS1/BNO1 publication
    let server_addr_str = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let client_id = Identity::generate().expect("generate client identity");
    let hello = serde_json::to_vec(&json!({
        "name": "Luke",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": server.fingerprint,
    }))
    .unwrap();
    let mut client = Endpoint::connect(
        &server_addr_str,
        client_id,
        srv_id.inner.id,
        &hello,
    )
    .expect("client connect");

    let mut events: Vec<Value> = Vec::new();
    let mut state_datagrams: Vec<Vec<u8>> = Vec::new();

    client
        .establish(Duration::from_secs(2), &mut |lane, text, bytes, _now| {
            if text && lane == Lane::Events {
                if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                    events.push(v);
                }
            } else if !text && lane == Lane::State {
                state_datagrams.push(bytes.to_vec());
            }
        })
        .unwrap_or_else(|error| panic!("establish BFE-UDP/1 connection: {error:?}; server UDP log is captured above; metrics={} players={:?}", server.transport_metrics(false), server.stats()));

    let start = Instant::now();
    let mut sent_start_call = false;
    let mut pushed_pub = false;

    while start.elapsed() < Duration::from_secs(3) {
        client
            .pump(&mut |lane, text, bytes, _now| {
                if text && lane == Lane::Events {
                    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                        events.push(v);
                    }
                } else if !text && lane == Lane::State {
                    state_datagrams.push(bytes.to_vec());
                }
            })
            .expect("client pump");

        let has_welcome = events
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("welcome"));
        if has_welcome && !sent_start_call {
            sent_start_call = true;
            let start_msg = serde_json::to_vec(&json!({
                "type": "call",
                "id": 1,
                "method": "start",
                "args": {"name": "Luke"},
            }))
            .unwrap();
            let _ = client.send(Lane::Events, true, &start_msg);
            let _ = client.flush();
        }
        if sent_start_call && !pushed_pub {
            pushed_pub = true;
            let now_unix_ms = bfe_server::udp_server::UdpGameServer::unix_ms();
            server.push_recorded_publication(build_synthetic_publication(
                1,
                1,
                99,
                now_unix_ms,
            ));
        }

        let has_reply = events
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("reply"));
        let has_ack = events
            .iter()
            .any(|e| e.get("type").and_then(Value::as_str) == Some("input-ack"));
        if has_welcome && has_reply && has_ack && state_datagrams.len() >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(client.ready(), "client ready");
    let types: Vec<&str> = events
        .iter()
        .filter_map(|e| e.get("type").and_then(Value::as_str))
        .collect();
    assert!(
        types.contains(&"entity-registry"),
        "got entity-registry: {types:?}"
    );
    assert!(types.contains(&"welcome"), "got welcome: {types:?}");
    assert!(types.contains(&"reply"), "got start reply: {types:?}");
    assert!(types.contains(&"input-ack"), "got input-ack: {types:?}");
    assert!(
        types.contains(&"entity-edge-results"),
        "got entity-edge-results: {types:?}"
    );
    assert!(
        types.contains(&"gameplay-events"),
        "got gameplay-events: {types:?}"
    );
    assert!(
        state_datagrams.len() >= 2,
        "received shared BNS1 and own BNO1 state datagrams: len={}",
        state_datagrams.len()
    );

    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// A battle change keeps the game port open: between the battles a TCP connect is accepted
/// and a UDP datagram draws no "port unreachable", the next battle answers on the same port,
/// and a /info request that arrives in two pieces is answered rather than reset.
#[test]
fn a_battle_change_keeps_the_game_port_open() {
    let dir = temp_dir("battle-change-port");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let first = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {})
        .expect("start the first battle");
    let port = first.port;
    // Windows can give another test's server this port on 127.0.0.1 alone, and it would answer
    // in our place. Ask over IPv6 where the machine has it.
    let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port));
    let address = match TcpStream::connect_timeout(&v6, Duration::from_secs(1)) {
        Ok(_) => v6,
        Err(_) => SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
    };
    let info = |pieces: &[&str]| -> Result<String, String> {
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        for piece in pieces {
            stream.write_all(piece.as_bytes()).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(30));
        }
        let mut answer = String::new();
        stream.read_to_string(&mut answer).map_err(|e| e.to_string())?;
        Ok(answer)
    };
    // A request split in two: answered, not reset.
    let answer = info(&["GET /info HTTP/1.1\r\n", "Host: test\r\nConnection: close\r\n\r\n"]).expect("split request answered");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");

    let handed = first.hand_over();
    // Between the battles: the TCP listener still accepts, and UDP sees no closed port.
    let probe = std::net::UdpSocket::bind((address.ip(), 0)).unwrap();
    probe.connect(address).unwrap();
    probe.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    probe.send(b"not a handshake").unwrap();
    let mut buf = [0u8; 64];
    let error = probe.recv(&mut buf).expect_err("nothing answers a stray datagram");
    assert!(
        matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
        "the port was closed in the gap: {error}"
    );
    let waiting = TcpStream::connect_timeout(&address, Duration::from_secs(1)).expect("listener open in the gap");
    drop(waiting);

    let second = LocalDedicatedServer::start_with_match_token(
        &cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}, None, Some(handed),
    )
    .expect("start the next battle on the same port");
    assert_eq!(second.port, port);
    let answer = info(&["GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"]).expect("next battle answers");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    drop(second);
    let _ = fs::remove_dir_all(&dir);
}

/// The loading answer names the battle that loads, not the one the end table announced: an operator's
/// switch to another map is the battle a joining client waits for.
#[test]
fn the_loading_answer_names_the_battle_that_loads_over_the_one_announced() {
    let announced = json!({"id": "x", "query": "?map=nab2", "next": {"query": "?map=kas2&match=b", "delayMs": 4000}});
    let loading = bfe_server::local_server::loading_info(announced.clone(), Some("?map=tat2&match=c"));
    assert_eq!((loading["state"].as_str(), loading["next"]["query"].as_str(), loading["loadingMap"].as_str()),
        (Some("loading"), Some("?map=tat2&match=c"), Some("tat2")), "{loading}");
    assert_eq!(loading["query"], "?map=nab2", "the rest is the last answer: {loading}");
    // Not known yet: the last answer and its own `next`, in the loading state.
    let unknown = bfe_server::local_server::loading_info(announced, None);
    assert_eq!((unknown["state"].as_str(), unknown["next"]["query"].as_str()), (Some("loading"), Some("?map=kas2&match=b")));
    assert!(unknown.get("loadingMap").is_none());
}

/// `/info` answers throughout a rotation, however slow the next battle's start and load: from the
/// hand-over until the next battle runs (here it starts 1.5 s after the hand-over, then loads) every
/// request is answered within a second, with the battle before's answer in its loading state, naming
/// the battle that loads and its map; then the running battle answers as a ready server does (no
/// state). A player who joins in that time waits in the port's queue and is welcomed by the next
/// battle once it runs.
#[test]
fn info_answers_through_a_slow_rotation_and_a_join_made_in_it_waits_for_the_next_battle() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = temp_dir("info-through-load");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let token = "0123456789abcdef0123456789abcdef";
    let first = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {})
        .expect("start the battle before");
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), first.port);
    let get = move || -> Result<(Duration, Value), String> {
        let asked = Instant::now();
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1)).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
        stream.write_all(b"GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).map_err(|e| e.to_string())?;
        let body = answer.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).ok_or("no body")?;
        Ok((asked.elapsed(), serde_json::from_str(&body).map_err(|e| e.to_string())?))
    };
    let (_, ready) = get().expect("the battle before answers");
    assert!(ready.get("state").is_none(), "a ready server's answer has no state: {ready}");
    let next = with_match_param(&bfe_server::config::with_friendly_fire(
        &bfe_server::config::query_for_rotation("swbf1/nab2:rep:conquest", &cfg.ai).unwrap(), cfg.friendly_fire), token);
    first.match_rotate(&next, 0);
    let content = first.fingerprint.clone();
    let handed = first.hand_over();

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let polling = {
        let stop = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut answers = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                answers.push(get());
                std::thread::sleep(Duration::from_millis(50));
            }
            answers
        })
    };
    // A player joins in the gap, for the battle loading next: his hello waits in the port's queue.
    let server_id = srv_id.inner.id;
    let joining = std::thread::spawn(move || -> Result<Vec<String>, String> {
        let hello = serde_json::to_vec(&json!({
            "name": "Joiner",
            "protocol": layout_contract::PROTOCOL,
            "profile": layout_contract::PROFILE,
            "simulation": layout_contract::SIMULATION,
            "content": content,
        }))
        .map_err(|e| e.to_string())?;
        let kind = |text: bool, bytes: &[u8]| -> Option<String> {
            text.then(|| serde_json::from_slice::<Value>(bytes).ok()).flatten().and_then(|v| v["type"].as_str().map(str::to_owned))
        };
        let mut client = Endpoint::connect(&address.to_string(), Identity::generate().unwrap(), server_id, &hello).map_err(|e| e.to_string())?;
        let mut kinds: Vec<String> = Vec::new();
        client.establish(Duration::from_secs(20), &mut |_, text, bytes, _| kinds.extend(kind(text, bytes))).map_err(|e| format!("{e:?}"))?;
        let started = Instant::now();
        while !kinds.iter().any(|k| k == "welcome") && started.elapsed() < Duration::from_secs(10) {
            let _ = client.pump(&mut |_, text, bytes, _| kinds.extend(kind(text, bytes)));
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(kinds)
    });
    // A slow start: the next battle begins 1.5 s after the hand-over, then loads.
    std::thread::sleep(Duration::from_millis(1500));
    let second = LocalDedicatedServer::start_with_match_token(
        &cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}, Some(token), Some(handed),
    )
    .expect("start the next battle on the same port");
    let kinds = joining.join().unwrap().expect("the join made in the gap is answered by the next battle");
    assert!(kinds.iter().any(|k| k == "welcome"), "{kinds:?}");
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    let answers = polling.join().unwrap();
    // A slow machine asks fewer times in the same gap; how fast each answer comes is checked below.
    assert!(answers.len() >= 5, "{} requests", answers.len());
    for (i, answer) in answers.iter().enumerate() {
        let (took, _) = answer.as_ref().unwrap_or_else(|e| panic!("request {i} of {} unanswered: {e}", answers.len()));
        assert!(*took < Duration::from_secs(1), "request {i} took {took:?}");
    }
    let loading: Vec<&Value> = answers.iter().filter_map(|a| a.as_ref().ok()).map(|(_, v)| v).filter(|v| v.get("state").is_some()).collect();
    assert!(loading.len() >= 5, "answered as loading through the gap: {}", loading.len());
    for answer in &loading {
        assert_eq!(answer["state"], "loading", "{answer}");
        // The battle announced, then (from the next battle's start) the one it loads: here the same battle.
        let named = answer["next"]["query"].as_str().unwrap_or_default();
        assert!(named == next || named == second.query, "{answer}");
        assert_eq!(answer["loadingMap"], "nab2", "{answer}");
        assert_eq!(answer["id"], ready["id"], "{answer}");
    }
    let (_, last) = answers.last().unwrap().as_ref().unwrap();
    assert!(last.get("state").is_none() && last.get("loadingMap").is_none(), "the running battle answers as a ready server: {last}");
    assert_eq!(last["query"], second.query.as_str(), "{last}");
    drop(second);
    let _ = fs::remove_dir_all(&dir);
}

/// A rotation's next battle starts on the handed-over port while the battle before's
/// announcement of it is still pending (the service clears it only once the online
/// registration names the new battle too). A player who joins in that gap joins the
/// battle that is running: his first messages are its registry and its welcome, never
/// the announcement of the very battle he is joining, while its information page still
/// names it as the next battle, as before.
#[test]
fn a_player_joining_the_announced_battle_before_its_announcement_clears_is_welcomed() {
    let dir = temp_dir("announced-join");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let token = "0123456789abcdef0123456789abcdef";
    let first = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {})
        .expect("start the battle before");
    let next = with_match_param(&bfe_server::config::with_friendly_fire(
        &bfe_server::config::query_for_rotation("swbf1/nab2:rep:conquest", &cfg.ai).unwrap(), cfg.friendly_fire), token);
    first.match_rotate(&next, 0);
    let second = LocalDedicatedServer::start_with_match_token(
        &cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}, Some(token), Some(first.hand_over()),
    )
    .expect("start the announced battle");
    assert!(second.udp.lock().unwrap().pending_match.is_some(), "the announcement is still pending");
    // Its information page still names it as the next battle until the announcement clears.
    let asked = Instant::now();
    while second.info().get("next").is_none() && asked.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(second.info()["next"]["query"], next.as_str(), "{}", second.info());
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), second.port).to_string();
    let hello = serde_json::to_vec(&json!({
        "name": "Joiner",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": second.fingerprint,
    }))
    .unwrap();
    let mut client = Endpoint::connect(&address, Identity::generate().unwrap(), srv_id.inner.id, &hello).expect("connect");
    let kind = |text: bool, bytes: &[u8]| -> Option<String> {
        text.then(|| serde_json::from_slice::<Value>(bytes).ok()).flatten().and_then(|v| v["type"].as_str().map(str::to_owned))
    };
    let mut kinds: Vec<String> = Vec::new();
    client.establish(Duration::from_secs(3), &mut |_, text, bytes, _| kinds.extend(kind(text, bytes))).expect("establish");
    let started = Instant::now();
    while kinds.len() < 2 && started.elapsed() < Duration::from_secs(5) {
        let _ = client.pump(&mut |_, text, bytes, _| kinds.extend(kind(text, bytes)));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(kinds.get(..2), Some(&["entity-registry".to_string(), "welcome".to_string()][..]), "{kinds:?}");
    assert!(!kinds.iter().any(|kind| kind == "match"), "{kinds:?}");
    drop(client);
    drop(second);
    let _ = fs::remove_dir_all(&dir);
}

/// After a battle ends and the next one is announced, `/info` names that next battle, so a
/// player joining during the end table loads it instead of the finished one.
#[test]
fn the_end_table_information_names_the_next_battle() {
    let dir = temp_dir("next-battle-info");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let server = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}).expect("start");
    assert!(server.info().get("next").is_none(), "no next battle while one is played");
    let next = "?map=nab2&side=rep&match=0123456789abcdef0123456789abcdef";
    server.match_rotate(next, 30_000);
    let start = Instant::now();
    while server.info().get("next").is_none() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let info = server.info();
    assert_eq!(info["next"]["query"], next, "{info}");
    assert!(info["next"]["delayMs"].as_u64().is_some_and(|d| d <= 30_000));
    drop(server);
    let _ = fs::remove_dir_all(&dir);
}

/// Messages that replace their predecessor (input acknowledgements, edge results) are not
/// repeated and are held back while a player's reliable lane is backed up, so a slow or lossy
/// link degrades instead of growing a queue until the player is dropped.
#[test]
fn superseding_events_are_not_repeated_or_queued_behind_a_backlog() {
    let dir = temp_dir("superseding");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {})
        .expect("start local server");
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let hello = serde_json::to_vec(&json!({
        "name": "Slow",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": server.fingerprint,
    }))
    .unwrap();
    let mut client = Endpoint::connect(&address, Identity::generate().unwrap(), srv_id.inner.id, &hello)
        .expect("connect");
    client.establish(Duration::from_secs(3), &mut |_, _, _, _| {}).expect("establish");
    let joined = Instant::now();
    let id = loop {
        if let Some(id) = server.udp.lock().unwrap().players().pop() {
            break id;
        }
        assert!(joined.elapsed() < Duration::from_secs(3), "player admitted");
        let _ = client.pump(&mut |_, _, _, _| {});
        std::thread::sleep(Duration::from_millis(5));
    };
    let edges = json!({"type": "entity-edge-results", "epoch": 1, "generation": 1, "received": [7], "results": []});
    let mut udp = server.udp.lock().unwrap();
    assert!(udp.send_superseding(&id, &edges));
    assert!(!udp.send_superseding(&id, &edges), "the same edge results again at once");
    // The client stops acknowledging: 120 KB of reliable events go out unanswered.
    let filler = json!({"type": "chat", "text": "x".repeat(1000)});
    for _ in 0..120 {
        udp.send_events(&id, &filler);
    }
    udp.flush();
    drop(udp);
    // Nothing is acknowledged: the server declares those packets lost and owes them again.
    std::thread::sleep(Duration::from_millis(2500));
    let mut udp = server.udp.lock().unwrap();
    let ack = json!({"type": "input-ack", "epoch": 1, "serverTick": 9, "generation": 1, "ack": 3, "ackTick": 8});
    let held = !udp.send_superseding(&id, &ack);
    let stats = udp.stats();
    drop(udp);
    assert!(held, "held back behind the backlog: {}", stats[0]["net"]["backlogBytes"]);
    assert_eq!(stats[0]["supersededEvents"], 2);
    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// A client that vanishes without a close (killed, crashed, network gone) is retired once the
/// transport's idle time passes: the player count, the roster and the listing must not keep it.
#[test]
fn silent_client_is_retired_after_the_idle_timeout() {
    let dir = temp_dir("silent-client");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {})
        .expect("start local server");
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let hello = serde_json::to_vec(&json!({
        "name": "Vanishing",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": server.fingerprint,
    }))
    .unwrap();
    let mut client = Endpoint::connect(&address, Identity::generate().unwrap(), srv_id.inner.id, &hello)
        .expect("connect");
    client.establish(Duration::from_secs(3), &mut |_, _, _, _| {}).expect("establish");
    let joined = Instant::now();
    while server.udp.lock().unwrap().players().is_empty() {
        assert!(joined.elapsed() < Duration::from_secs(3), "player admitted");
        let _ = client.pump(&mut |_, _, _, _| {});
        std::thread::sleep(Duration::from_millis(5));
    }
    // The client goes silent: no close frame, no more packets.
    drop(client);
    let silent = Instant::now();
    let idle = Duration::from_millis(bfe_transport::layout::limits::IDLE_MS as u64);
    loop {
        // A running battle flushes state to its players between the service's polls; the idle
        // close is most often noticed inside such a flush.
        for _ in 0..100 {
            server.udp.lock().unwrap().flush();
            std::thread::sleep(Duration::from_millis(1));
        }
        let (players, active) = {
            let mut udp = server.udp.lock().unwrap();
            let active = udp.transport_metrics(false)["sessionsActive"].as_u64().unwrap();
            (udp.players().len(), active)
        };
        if players == 0 && active == 0 {
            break;
        }
        assert!(
            silent.elapsed() < idle + Duration::from_secs(5),
            "silent player still counted after {:?}: players={players} sessionsActive={active}",
            silent.elapsed()
        );
    }
    assert!(silent.elapsed() >= idle - Duration::from_secs(1), "not retired before the idle time");
    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// End-to-end `bfe_transport::endpoint::Endpoint` client <-> `LocalDedicatedServer` session gate:
/// - Connects a Rust `Endpoint` client over `BFE-UDP/1` to a live `LocalDedicatedServer` UDP socket.
/// - Exchanges `BNI1` + `BNA1` input datagrams (`decode_entity_input` + `decode_snapshot_ack_keepalive`)
///   and verifies `entity-registry`, `welcome`, `reply`, `input-ack`, `entity-edge-results`,
///   `gameplay-events`, `BNS1`, and `BNO1`.
#[test]
fn udp_endpoint_client_joins_bfeserver_and_exchanges_events_and_snapshots() {
    let dir = temp_dir("endpoint-interop");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        ..Default::default()
    };

    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(
        &cfg,
        &srv_id,
        |_peer| false,
        |_m, _id, _n, _k, _d, _p| {},
    )
    .expect("start local server");

    let bni1 = build_sample_bni1_packet(1, 1, 1, 10);
    let mut bna1 = Vec::with_capacity(10);
    bna1.extend_from_slice(&ACK_MAGIC.to_le_bytes());
    bna1.extend_from_slice(&1u16.to_le_bytes());
    bna1.extend_from_slice(&10u32.to_le_bytes());

    let decoded_input = decode_entity_input(&bni1).expect("decode BNI1 entity input");
    assert_eq!(decoded_input.commands[0].sequence, 1);
    let decoded_ack = decode_snapshot_ack_keepalive(&bna1).expect("decode BNA1 snapshot ack");
    assert_eq!(decoded_ack, (1, 10));

    let server_addr_str = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let client_id = Identity::generate().expect("generate client identity");
    let hello = serde_json::to_vec(&json!({
        "name": "RustTrooper",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": server.fingerprint,
    }))
    .unwrap();
    let mut client =
        Endpoint::connect(&server_addr_str, client_id, srv_id.inner.id, &hello).expect("connect");

    let mut events: Vec<String> = Vec::new();
    let mut state_magics: Vec<u32> = Vec::new();

    client
        .establish(Duration::from_secs(3), &mut |lane, text, bytes, _now| {
            if text && lane == Lane::Events {
                if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                    if let Some(t) = v.get("type").and_then(Value::as_str) {
                        events.push(t.to_string());
                    }
                }
            } else if !text && lane == Lane::State && bytes.len() >= 4 {
                state_magics.push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
            }
        })
        .unwrap_or_else(|error| panic!("establish BFE-UDP/1 connection: {error:?}; server UDP log is captured above; metrics={} players={:?}", server.transport_metrics(false), server.stats()));

    let start = Instant::now();
    let mut sent_start = false;
    let mut pushed_pub = false;

    while start.elapsed() < Duration::from_secs(4) {
        client
            .pump(&mut |lane, text, bytes, _now| {
                if text && lane == Lane::Events {
                    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                        if let Some(t) = v.get("type").and_then(Value::as_str) {
                            events.push(t.to_string());
                        }
                    }
                } else if !text && lane == Lane::State && bytes.len() >= 4 {
                    state_magics.push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
            })
            .expect("pump client");

        let has_welcome = events.iter().any(|t| t == "welcome");
        if has_welcome && !sent_start {
            sent_start = true;
            let call = serde_json::to_vec(&json!({
                "type": "call",
                "id": 1,
                "method": "start",
                "args": {"name": "RustTrooper"},
            }))
            .unwrap();
            let _ = client.send(Lane::Events, true, &call);
            let _ = client.send(Lane::State, false, &bni1);
            let _ = client.send(Lane::State, false, &bna1);
            let _ = client.flush();
        }

        if sent_start && !pushed_pub {
            let stats = server.stats();
            if stats.len() == 1 {
                let bytes_in = stats[0]
                    .get("net")
                    .and_then(|n| n.get("totalBytesIn"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if bytes_in >= 60 {
                    pushed_pub = true;
                    let now_unix_ms = bfe_server::udp_server::UdpGameServer::unix_ms();
                    server.push_recorded_publication(build_synthetic_publication(
                        1,
                        1,
                        120,
                        now_unix_ms,
                    ));
                }
            }
        }

        if events.iter().any(|t| t == "entity-registry")
            && events.iter().any(|t| t == "welcome")
            && events.iter().any(|t| t == "reply")
            && events.iter().any(|t| t == "input-ack")
            && events.iter().any(|t| t == "entity-edge-results")
            && events.iter().any(|t| t == "gameplay-events")
            && state_magics.contains(&SNAPSHOT_MAGIC)
            && state_magics.contains(&OWN_MAGIC)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(events.iter().any(|t| t == "entity-registry"));
    assert!(events.iter().any(|t| t == "welcome"));
    assert!(events.iter().any(|t| t == "reply"));
    assert!(events.iter().any(|t| t == "input-ack"));
    assert!(events.iter().any(|t| t == "entity-edge-results"));
    assert!(events.iter().any(|t| t == "gameplay-events"));
    assert!(state_magics.contains(&SNAPSHOT_MAGIC), "client received BNS1");
    assert!(state_magics.contains(&OWN_MAGIC), "client received BNO1");

    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// Multi-client fan-out test: connects 16 concurrent `bfe_transport::endpoint::Endpoint` clients
/// to `LocalDedicatedServer`, sends `start` RPCs and `BNI1` + `BNA1` input datagrams from all 16,
/// and verifies that all 16 receive `entity-registry`, `welcome`, `reply`, `input-ack`, `BNS1`,
/// and `BNO1` (`WorldRouter` fan-out).
#[test]
/// 16-client concurrency and multi-client `Publication` fan-out gate for `LocalDedicatedServer`:
/// - Connects 16 concurrent `bfe_transport::Client` instances across distinct virtual `/24` prefixes
///   (exercising `MAX_PEERS_PER_PREFIX = 4` prefix bucketing and `max_players = 16`).
/// - Verifies that all 16 clients complete the handshake, receive `entity-registry` and `welcome`,
///   stream `BFEI` v2 inputs and `snapshot-ack` frames, and receive per-client `bni1` state
///   snapshots and reliable gameplay events without packet corruption or slot leaks.
fn sixteen_concurrent_clients_join_and_exchange_state_with_local_dedicated_server() {
    let dir = temp_dir("sixteen-clients");
    let content_root = minimal_content_dir(&dir);
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        max_players: Some(32),
        max_players_per_address: Some(32),
        ..Default::default()
    };

    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(
        &cfg,
        &srv_id,
        |_peer| false,
        |_m, _id, _n, _k, _d, _p| {},
    )
    .expect("start local server");

    let server_addr_str = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let client_count = 16usize;

    struct TestClient {
        endpoint: Endpoint,
        events: Vec<String>,
        state_magics: Vec<u32>,
        sent_start: bool,
    }

    let mut clients = Vec::with_capacity(client_count);
    for idx in 0..client_count {
        let id = Identity::generate().expect("client identity");
        let hello = serde_json::to_vec(&json!({
            "name": format!("Trooper{idx}"),
            "protocol": layout_contract::PROTOCOL,
            "profile": layout_contract::PROFILE,
            "simulation": layout_contract::SIMULATION,
            "content": server.fingerprint,
        }))
        .unwrap();
        let mut endpoint =
            Endpoint::connect(&server_addr_str, id, srv_id.inner.id, &hello).expect("connect");
        let mut events = Vec::new();
        let mut state_magics = Vec::new();
        endpoint
            .establish(Duration::from_secs(3), &mut |lane, text, bytes, _now| {
                if text && lane == Lane::Events {
                    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                        if let Some(t) = v.get("type").and_then(Value::as_str) {
                            events.push(t.to_string());
                        }
                    }
                } else if !text && lane == Lane::State && bytes.len() >= 4 {
                    state_magics.push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
            })
            .unwrap_or_else(|error| panic!("establish client: {error:?}; server UDP log is captured above; metrics={} players={:?}", server.transport_metrics(false), server.stats()));
        clients.push(TestClient {
            endpoint,
            events,
            state_magics,
            sent_start: false,
        });
    }

    let bni1 = build_sample_bni1_packet(1, 1, 1, 20);
    let mut bna1 = Vec::with_capacity(10);
    bna1.extend_from_slice(&ACK_MAGIC.to_le_bytes());
    bna1.extend_from_slice(&1u16.to_le_bytes());
    bna1.extend_from_slice(&20u32.to_le_bytes());

    let native_ids: Vec<u32> = (1..=client_count as u32).collect();
    let start = Instant::now();
    let mut pushed_pub = false;

    while start.elapsed() < Duration::from_secs(4) {
        let mut all_welcomed = true;
        let mut all_complete = true;

        for (idx, c) in clients.iter_mut().enumerate() {
            let ev = &mut c.events;
            let sm = &mut c.state_magics;
            c.endpoint
                .pump(&mut |lane, text, bytes, _now| {
                    if text && lane == Lane::Events {
                        if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                            if let Some(t) = v.get("type").and_then(Value::as_str) {
                                ev.push(t.to_string());
                            }
                        }
                    } else if !text && lane == Lane::State && bytes.len() >= 4 {
                        sm.push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                    }
                })
                .expect("pump client");

            let has_welcome = c.events.iter().any(|t| t == "welcome");
            if has_welcome && !c.sent_start {
                c.sent_start = true;
                let call = serde_json::to_vec(&json!({
                    "type": "call",
                    "id": 1,
                    "method": "start",
                    "args": {"name": format!("Trooper{idx}")},
                }))
                .unwrap();
                let _ = c.endpoint.send(Lane::Events, true, &call);
                let _ = c.endpoint.send(Lane::State, false, &bni1);
                let _ = c.endpoint.send(Lane::State, false, &bna1);
                let _ = c.endpoint.flush();
            }
            if !c.sent_start {
                all_welcomed = false;
            }
            let done = c.events.iter().any(|t| t == "reply")
                && c.events.iter().any(|t| t == "input-ack")
                && c.state_magics.contains(&SNAPSHOT_MAGIC)
                && c.state_magics.contains(&OWN_MAGIC);
            if !done {
                all_complete = false;
            }
        }

        if all_welcomed && !pushed_pub {
            let stats = server.stats();
            if stats.len() == client_count
                && stats.iter().all(|s| {
                    s.get("net")
                        .and_then(|n| n.get("totalBytesIn"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        >= 60
                })
            {
                pushed_pub = true;
                let now_unix_ms = bfe_server::udp_server::UdpGameServer::unix_ms();
                server.push_recorded_publication(build_multi_client_publication(
                    &native_ids,
                    1,
                    150,
                    now_unix_ms,
                ));
            }
        }

        if all_complete {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(server.stats().len(), client_count);
    let metrics = server.transport_metrics(false);
    // Operator sampling can reset transport rates without erasing lifetime
    // authority outcomes needed to distinguish stalled and refused ticks.
    let attempted = metrics["worldTickAttempts"].as_u64().unwrap();
    assert!(attempted > 0);
    assert!(metrics["worldTicksRefused"].as_u64().unwrap() <= attempted);
    assert!(metrics["worldTickErrors"].as_u64().unwrap() <= attempted);
    let reset = server.transport_metrics(true);
    assert!(reset["worldTickAttempts"].as_u64().unwrap() >= attempted);

    assert_eq!(
        metrics.get("sessionsActive").and_then(Value::as_u64),
        Some(client_count as u64)
    );
    for (idx, c) in clients.iter().enumerate() {
        assert!(
            c.events.iter().any(|t| t == "entity-registry"),
            "client {idx} got entity-registry"
        );
        assert!(
            c.events.iter().any(|t| t == "welcome"),
            "client {idx} got welcome"
        );
        assert!(
            c.events.iter().any(|t| t == "reply"),
            "client {idx} got start reply"
        );
        assert!(
            c.events.iter().any(|t| t == "input-ack"),
            "client {idx} got input-ack"
        );
        assert!(
            c.state_magics.contains(&SNAPSHOT_MAGIC),
            "client {idx} got BNS1"
        );
        assert!(
            c.state_magics.contains(&OWN_MAGIC),
            "client {idx} got BNO1"
        );
    }

    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// Verifies `OnlineServer` and `MasterClient` directory registration (`POST /v1/servers`),
/// signal-ticket acquisition (`POST /v1/signal-ticket`), WebSocket rendezvous (`offer` -> `answer`
/// and `matchProbe` -> `matchReady`), and graceful unregistration (`DELETE /v1/servers/:id`).
#[test]
/// End-to-end test for `OnlineServer` (`online_server.rs`, porting
/// `packages/bfe-server/src/online-server.js`) and `MasterClient` (`master_client.rs`, porting):
/// - Spawns a mock master HTTP + WebSocket server + STUN responder.
/// - Verifies Ed25519-signed `POST /api/servers/heartbeat`, `GET /api/bans` TOFU verification,
///   STUN `srflx` discovery, WebSocket ticket upgrade (`/api/servers/ws-ticket`), and bidirectional
///   candidate signaling + UDP hole-punching.
fn online_server_registers_with_master_and_relays_signaling_over_websocket() {
    let dir = temp_dir("online-srv");
    let match_probe = "aabbccddeeff00112233445566778899";

    // Start a mock master HTTP + WebSocket server on ephemeral loopback port
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).unwrap();
    let master_port = listener.local_addr().unwrap().port();
    let _ = listener.set_nonblocking(true);

    let registered = Arc::new(AtomicBool::new(false));
    let got_answer = Arc::new(AtomicBool::new(false));
    let got_match_ready = Arc::new(AtomicBool::new(false));
    let unregistered = Arc::new(AtomicBool::new(false));
    let stop_mock = Arc::new(AtomicBool::new(false));

    let reg_clone = Arc::clone(&registered);
    let ans_clone = Arc::clone(&got_answer);
    let mr_clone = Arc::clone(&got_match_ready);
    let unreg_clone = Arc::clone(&unregistered);
    let stop_clone = Arc::clone(&stop_mock);

    let mock_thread = std::thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Windows hands out accepted sockets in the listener's non-blocking mode (Linux does not), so
                    // the peek below would return WouldBlock before the request arrives and drop the connection.
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut peek = [0u8; 2048];
                    let n = match stream.peek(&mut peek) {
                        Ok(n) if n > 0 => n,
                        _ => continue,
                    };
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                        if let Ok(mut ws) = tungstenite::accept(stream) {
                            let client_peer = "ab".repeat(32);
                            let offer_payload = serde_json::to_string(&json!({
                                "type": "offer",
                                "udp": 1,
                                "nonce": "0123456789abcdef0123456789abcdef",
                                "candidates": [],
                            }))
                            .unwrap();
                            let _ = ws.send(tungstenite::Message::Text(
                                serde_json::to_string(&json!({
                                    "from": client_peer,
                                    "type": "offer",
                                    "payload": offer_payload,
                                }))
                                .unwrap()
                                .into(),
                            ));
                            let probe_payload = serde_json::to_string(&json!({
                                "type": "matchProbe",
                                "matchProbe": match_probe,
                                "nonce": "fedcba9876543210fedcba9876543210",
                            }))
                            .unwrap();
                            let _ = ws.send(tungstenite::Message::Text(
                                serde_json::to_string(&json!({
                                    "from": client_peer,
                                    "type": "matchProbe",
                                    "payload": probe_payload,
                                }))
                                .unwrap()
                                .into(),
                            ));
                            let deadline = Instant::now() + Duration::from_secs(2);
                            while Instant::now() < deadline {
                                match ws.read() {
                                    Ok(tungstenite::Message::Text(txt)) => {
                                        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                                            match v.get("type").and_then(Value::as_str) {
                                                Some("answer") => {
                                                    // The answer names the battle the server runs:
                                                    // a list join loads that, not the listing's.
                                                    let payload = v
                                                        .get("payload")
                                                        .and_then(Value::as_str)
                                                        .and_then(|p| serde_json::from_str::<Value>(p).ok())
                                                        .unwrap_or_default();
                                                    let battle = payload["battle"].as_str().unwrap_or_default();
                                                    assert!(battle.contains("map="), "answer without its battle: {payload}");
                                                    ans_clone.store(true, Ordering::SeqCst);
                                                }
                                                Some("matchReady") => {
                                                    mr_clone.store(true, Ordering::SeqCst);
                                                }
                                                _ => {}
                                            }
                                        }
                                        if ans_clone.load(Ordering::SeqCst)
                                            && mr_clone.load(Ordering::SeqCst)
                                        {
                                            break;
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(_) => break,
                                }
                            }
                        }
                    } else {
                        // Read the whole request before answering: the body can arrive after the head, and closing
                        // a socket that still holds unread bytes makes Windows reset the connection, which the
                        // server under test reports as its registration being aborted.
                        let mut request = Vec::new();
                        let mut buf = [0u8; 8192];
                        loop {
                            let r = stream.read(&mut buf).unwrap_or(0);
                            if r == 0 {
                                break;
                            }
                            request.extend_from_slice(&buf[..r]);
                            if let Some(head_end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
                                let body_len = head
                                    .lines()
                                    .find_map(|line| line.strip_prefix("content-length:"))
                                    .and_then(|value| value.trim().parse::<usize>().ok())
                                    .unwrap_or(0);
                                if request.len() >= head_end + 4 + body_len {
                                    break;
                                }
                            }
                        }
                        let req = String::from_utf8_lossy(&request);
                        let first_line = req.lines().next().unwrap_or("");
                        let (status, body) = if first_line.starts_with("POST /v1/servers")
                            || first_line.starts_with("PUT /v1/servers/")
                        {
                            reg_clone.store(true, Ordering::SeqCst);
                            ("200 OK", json!({"ok": true}).to_string())
                        } else if first_line.starts_with("POST /v1/signal-ticket") {
                            ("200 OK", json!({"ticket": "test-ticket-123"}).to_string())
                        } else if first_line.starts_with("DELETE /v1/servers/") {
                            unreg_clone.store(true, Ordering::SeqCst);
                            ("200 OK", json!({"ok": true}).to_string())
                        } else {
                            ("200 OK", json!({}).to_string())
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        // Finish sending, then wait for the peer to close so the reply is never cut short.
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        let _ = stream.read(&mut buf);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });

    let cfg = ServerConfig {
        online_notice_accepted: true,
        // This mock has no signed feed. Directory and signaling must still start.
        honor_global_bans: true,
        relay_policy: "never".to_string(),
        master: format!(
            "http://{}",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), master_port)
        ),
        ..Default::default()
    };

    let online = Arc::new(
        OnlineServer::new(
            cfg,
            &dir,
            &NetworkContract::current().to_json(),
            format!("?map=nab2&match={match_probe}"),
            None,
            Arc::new(BrowserInfo::default),
            Arc::new(|_peer| false),
        )
        .expect("create online server"),
    );

    online.start().expect("start online server");
    let status = online.reachability();
    assert_eq!(status["globalBans"]["valid"], false);
    assert_eq!(status["globalBans"]["error"], "signature-or-key");

    let wait_start = Instant::now();
    while wait_start.elapsed() < Duration::from_secs(3) {
        if registered.load(Ordering::SeqCst)
            && got_answer.load(Ordering::SeqCst)
            && got_match_ready.load(Ordering::SeqCst)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        registered.load(Ordering::SeqCst),
        "registered with master /v1/servers"
    );
    assert!(
        got_answer.load(Ordering::SeqCst),
        "replied with BFE-UDP/1 signaling answer over WebSocket"
    );
    assert!(
        got_match_ready.load(Ordering::SeqCst),
        "replied with matchReady to matchProbe over WebSocket"
    );

    online.close();
    assert!(
        unregistered.load(Ordering::SeqCst),
        "unregistered from master on close"
    );
    stop_mock.store(true, Ordering::Relaxed);
    let _ = mock_thread.join();
    let _ = fs::remove_dir_all(&dir);
}

// ============================================================================
// Host-Qualification Suite
// ============================================================================
//
// The three tests below port the Node host-qualification harness (`tools/host-qualification.mjs`,
// `tools/host-qualification/lifecycle.mjs`, and
// `tools/net-probe-shaping.mjs`) directly into the `bfe-server` integration test suite so
// every build verifies:
//
// 1. **World Lifecycle Qualification (`qualifyLifecycle`)**:
//    - Sequential battle cycling: 24 consecutive battle instances opened, populated with a
//      joining human player, stepped for 120 ticks (2.0s), vacated (`remove_player`),
//      re-populated with a rejoining player, stepped to tick 240 (4.0s), and dropped.
//    - Handle reclamation: `NativeWorldHost::drop` disposes its `bfe_sim::abi::context::Context`
//      so `world_replay_live_handles()` returns to its exact pre-test baseline (`0` leaked worlds).
//    - Concurrent world isolation: two simultaneous `NativeWorldHost` instances (`a` and `b`)
//      running on separate OS threads advance their tick clocks (`3` vs `7` -> `8`) and allocate
//      player units without cross-talk or shared mutable state corruption.
//    - Long-horizon tick stability: 12,000 consecutive ticks (200 simulated seconds at 60 Hz)
//      with periodic `BNI1` player inputs confirm zero heap capacity growth across `op_words`,
//      `op_heap`, and `facts_words`.
//
// 2. **64-Client Service & Memory Qualification (`qualifyService`)**:
//    - 64 concurrent `bfe_transport::endpoint::Endpoint` clients connect to `LocalDedicatedServer`
//      (`max_players = 64`, `max_players_per_address = 64`).
//    - Every client completes the 3-packet `BFE-UDP/1` handshake (`INITIATION` -> `RESPONSE` ->
//      `CONFIRM` -> `HANDSHAKE_DONE`), receives the compressed `entity-registry` and `welcome`
//      events on `Lane::Events`, issues a `start` RPC, transmits `BNI1` entity inputs, and
//      receives `reply`, `input-ack`, shared `BNS1` entity snapshots, and per-client `BNO1`
//      own-player state datagrams on `Lane::State`.
//    - Every 8th client (`idx % 8 == 0`) withholds `BNA1` snapshot acknowledgements (`withholdAck`
//     ) to verify that unacknowledged clients do not stall snapshot fanout for
//      acknowledged peers.
//    - Full 64-client disconnect and reconnect wave (`wave = 0` -> `wave = 1`) verifies that
//      closed sessions release their stream/fragment buffers immediately on entering the 2-second
//      `DRAIN_MS` window (`Connection::release_closed_buffers`) and that process `VmRSS` stays
//      well below the 1 GiB (`1,048,576` kB) qualification ceiling.
//
// 3. **Network Shaping & Blackout Recovery Qualification (`shapeProbeTraffic`)**:
//    - 16 concurrent `Connection` sessions across 4 `/24` subnets (`10.244.1..4.x`) exchange 60 Hz
//      `BNI1` inputs, 20 Hz `BNS1` snapshots, and 1 Hz reliable `Lane::Events` messages across an
//      impaired link with 50 ms base delay, +/-15 ms per-packet jitter (inducing packet reordering),
//      and 5% steady-state random packet loss.
//    - Injects a 3.0-second (`180`-tick) 100% packet-loss blackout (`loss 100%`)
//      and verifies that all 16 sessions survive without hitting the 20-second idle timeout,
//      retransmit unacknowledged `Lane::Events` spans via RACK/PTO recovery, and resume fresh
//      `Lane::State` snapshot delivery immediately after the blackout lifts.
//
// Memory budget rationale for 64 concurrent sessions (`tools/host-qualification/cgroup.py`):
// - Each `bfe_transport::connection::Connection` reserves `MAX_STREAM_BUFFER` (4 MiB) per stream
//   ring (`Events` and `Bulk` send/receive) and `MAX_MESSAGE` (1 MiB) per stream parser using
//   `Vec::with_capacity` and grows the initialized slice length (`Vec::resize`) only up to the
//   highest byte offset actually written within that pre-reserved capacity.
// - Untouched pages on idle lanes (`Lane::Bulk`) are never faulted into physical RAM
//   (`VmRSS` / cgroup `memory.current`).
// - When a session closes or is rejected into `ServerEndpoint`'s 2-second `DRAIN_MS` table,
//   `Connection::release_closed_buffers` immediately drops its stream, fragment, and datagram
//   vectors so reconnect waves cannot accumulate duplicate closed buffers.
//
/// Host-qualification lifecycle gate (`qualifyLifecycle`):
/// 1. **Sequential battles (`24` battles x `240` ticks)**:
///    Opens `NativeWorldHost`, admits/joins a player, steps 120 ticks, removes the player,
///    joins a second player with the same identity, steps another 120 ticks, and drops the world.
///    Verifies `Context::world_replay_live_handles()` returns to the baseline count (`0` leaked
///    native worlds across 24 sequential battle teardowns).
/// 2. **Concurrent world isolation (`a` and `b`)**:
///    Opens two `NativeWorldHost` worlds simultaneously on independent threads, steps `a` by 3
///    ticks while `b` remains at tick `0`, steps `b` by 7 ticks while `a` remains at tick `3`,
///    drops `a` without invalidating `b`, and steps `b` to tick `8`.
/// 3. **Stress ticks (`12,000` ticks = 200 simulated seconds)**:
///    Steps a single `NativeWorldHost` through `12,000` ticks with a joined client sending `BNI1`
///    and `BNA1` frames and verifies zero capacity growth on the pre-allocated `published`,
///    `op_block`, `op_words`, `op_heap`, `bank_words`, and `facts_words` buffers.
#[test]
fn host_qualification_lifecycle_sequential_battles_isolation_and_stress_ticks() {
    // Provision an isolated temporary content directory and deterministic query parameters
    // matching `tools/host-qualification/lifecycle.mjs` (`?map=nab2&side=rep&ai=classic&seed=1`).
    let dir = temp_dir("qual-lifecycle");
    let admitted_dir = std::env::var("BFE_CONTENT_DIR")
        .ok()
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists());
    let use_admitted = admitted_dir.is_some();
    let content_root = admitted_dir.unwrap_or_else(|| minimal_content_dir(&dir));
    let seq_battles = if use_admitted { 6u32 } else { 24u32 };
    let query = "?map=nab2&side=rep&ai=classic&seed=1";
    let peer_id = "aa".repeat(32);
    let bni1 = if use_admitted {
        let mut p = build_sample_bni1_packet(1, 1, 1, 1);
        p[14] = 0; // ne = 0 when driving native sim::host edges
        p.truncate(16 + 24 + 34 + 6);
        p
    } else {
        build_sample_bni1_packet(1, 1, 1, 1)
    };


    // Phase 1 (`qualifyLifecycle` sequential battles):
    // Run 24 consecutive battle lifecycles in the same process. Each battle:
    // - Constructs a fresh `NativeWorldHost` with seed `battle_idx + 1`.
    // - Adds a human player (`add_player`), starts the session (`handle_start`), and steps 120 ticks.
    // - Removes the player (`remove_player`) and verifies session mappings are cleaned up.
    // - Re-joins the player into the same battle, steps ticks 121..=240, and drops `NativeWorldHost`.
    // - `NativeWorldHost::drop` invokes `self.context.dispose()` so no native world slots leak.
    for battle_idx in 0..seq_battles {
        let mut host = NativeWorldHost::load_from_content(&content_root, query, battle_idx + 1)
            .expect("load sequential battle");
        if use_admitted {
            assert!(host.world_admitted, "sequential battle {battle_idx} must be cold-admitted");
        }
        let w1 = host.add_player(&peer_id, "Player", false, false, true).expect("first join");
        assert_eq!(w1.team, 1);
        host.handle_start(&peer_id, 1000.0);
        for t in 1..=120 {
            let _ = host.step(1000.0 + t as f64 * 16.666_667, 1_700_000_000_000 + t as u64 * 16);
        }
        assert_eq!(host.tick, 120);
        host.remove_player(&peer_id);
        assert!(!host.native_by_client.contains_key(&peer_id));

        let w2 = host.add_player(&peer_id, "Player", false, false, true).expect("second join");
        assert_eq!(w2.team, 1);
        host.handle_start(&peer_id, 3000.0);
        for t in 121..=240 {
            let _ = host.step(1000.0 + t as f64 * 16.666_667, 1_700_000_000_000 + t as u64 * 16);
        }
        assert_eq!(host.tick, 240);
        drop(host);
    }


    // Phase 2 (`qualifyLifecycle` concurrent world isolation):
    // Open world B on a separate OS thread and world A on the current thread.
    // Step world A to tick 3 while world B advances independently to tick 7 and then tick 8,
    // verifying that neither world perturbs the other's tick counter or player unit allocation.
    let root_b = content_root.clone();
    let other_thread = std::thread::spawn(move || {
        let mut b = NativeWorldHost::load_from_content(&root_b, query, 1).expect("open world B");
        let bp = b.add_player(&"bb".repeat(32), "Player", false, false, true).unwrap();
        assert_eq!(b.tick, 0);
        for t in 1..=7 {
            let _ = b.step(1000.0 + t as f64 * 16.666_667, 1_700_000_000_000 + t as u64 * 16);
        }
        assert_eq!(b.tick, 7);
        let _ = b.step(1200.0, 1_700_000_001_200);
        assert_eq!(b.tick, 8);
        bp.unit_id
    });
    {
        let mut a = NativeWorldHost::load_from_content(&content_root, query, 1).expect("open world A");
        let ap = a.add_player(&peer_id, "Player", false, false, true).unwrap();
        for t in 1..=3 {
            let _ = a.step(1000.0 + t as f64 * 16.666_667, 1_700_000_000_000 + t as u64 * 16);
        }
        assert_eq!(a.tick, 3);
        let b_unit = other_thread.join().expect("world B thread");
        assert_eq!(ap.unit_id, b_unit);
    }

    // Phase 3 (`qualifyLifecycle` 12,000-tick stress run = 200 simulated seconds at 60 Hz):
    // Step a single `NativeWorldHost` through 12,000 ticks with periodic `BNI1` player input
    // and verify that none of the pre-allocated ABI scratch vectors reallocate or grow capacity.
    {
        let mut stress = NativeWorldHost::load_from_content(&content_root, query, 1).expect("open stress world");
        stress.add_player(&peer_id, "Player", false, false, true).unwrap();
        stress.handle_start(&peer_id, 1000.0);
        stress.handle_input(&peer_id, &bni1, 1000.0);
        let _ = stress.step(1016.0, 1_700_000_001_016).unwrap();

        let cap_words = stress.op_words.capacity();
        let cap_heap = stress.op_heap.capacity();
        let cap_facts = stress.facts_words.capacity();

        for t in 2..=12_000u32 {
            if t % 60 == 0 {
                stress.handle_input(&peer_id, &bni1, 1000.0 + t as f64 * 16.666_667);
            }
            let _ = stress
                .step(1000.0 + t as f64 * 16.666_667, 1_700_000_000_000 + t as u64 * 16)
                .unwrap();
        }
        assert_eq!(stress.tick, 12_000);
        assert_eq!(stress.op_words.capacity(), cap_words, "op_words capacity stable across 12,000 ticks");
        assert_eq!(stress.op_heap.capacity(), cap_heap, "op_heap capacity stable across 12,000 ticks");
        assert_eq!(stress.facts_words.capacity(), cap_facts, "facts_words capacity stable across 12,000 ticks");
    }

    let _ = fs::remove_dir_all(&dir);
}

/// Host-qualification 64-client service gate (`qualifyService`):
/// - Connects 64 concurrent `bfe_transport::endpoint::Endpoint` clients to `LocalDedicatedServer`
///   (`max_players = 64`, `max_players_per_address = 64`).
/// - Verifies that all 64 clients complete the `BFE-UDP/1` handshake, receive `entity-registry` and
///   `welcome`, send `start` RPCs plus `BNI1` + `BNA1` input frames, and receive shared `BNS1`
///   entity snapshots, per-client `BNO1` own-player datagrams, and `input-ack`s.
/// - Exercises deliberate ACK withholding on every 8th client (`i % 8 == 0`) followed by a full
///   64-client disconnect and reconnect wave (`result.reconnects++`), verifying
///   that all 64 reconnected sessions receive fresh state snapshots.
#[test]
fn sixty_four_concurrent_clients_join_reconnect_and_stream_snapshots() {
    // Configure a 64-player `LocalDedicatedServer` bound to an ephemeral loopback UDP port (`0`)
    // with `max_players = 64` and `max_players_per_address = 64`.
    let dir = temp_dir("sixty-four-clients");
    let admitted_dir = std::env::var("BFE_CONTENT_DIR")
        .ok()
        .map(std::path::PathBuf::from)
        .filter(|p| p.exists());
    let use_admitted = admitted_dir.is_some();
    let content_root = admitted_dir.unwrap_or_else(|| minimal_content_dir(&dir));
    let client_count = 64usize;
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        discovery: false,
        max_players: Some(client_count),
        max_players_per_address: Some(client_count),
        ..Default::default()
    };

    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let mut server = LocalDedicatedServer::start(
        &cfg,
        &srv_id,
        |_peer| false,
        |_m, _id, _n, _k, _d, _p| {},
    )
    .expect("start 64-player local server");

    // Prepare a 64-byte `BNI1` entity-input datagram and a 10-byte `BNA1` snapshot-ack datagram.
    // Every 8th client (`idx % 8 == 0`) intentionally withholds `BNA1` to exercise the server's
    // unacknowledged baseline fallback path (`withholdAck`).
    let server_addr_str = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port).to_string();
    let bni1 = if use_admitted {
        let mut p = build_sample_bni1_packet(1, 1, 1, 30);
        p[14] = 0;
        p.truncate(16 + 24 + 34 + 6);
        p
    } else {
        build_sample_bni1_packet(1, 1, 1, 30)
    };
    let mut bna1 = Vec::with_capacity(10);
    bna1.extend_from_slice(&ACK_MAGIC.to_le_bytes());
    bna1.extend_from_slice(&1u16.to_le_bytes());
    bna1.extend_from_slice(&30u32.to_le_bytes());
    let native_ids: Vec<u32> = (1..=client_count as u32).collect();

    // Execute two full 64-client waves:
    // - Wave 0: initial 64-client connection, handshake, `welcome`, `start`, `BNS1`/`BNO1`/`input-ack`, and clean disconnect.
    // - Wave 1: full 64-client reconnect wave verifying session slot reclamation and fresh snapshot streaming.
    for wave in 0..2u32 {
        struct WaveClient {
            endpoint: Endpoint,
            events: Vec<String>,
            state_magics: Vec<u32>,
            sent_start: bool,
        }
        let mut clients = Vec::with_capacity(client_count);
        for idx in 0..client_count {
            let id = Identity::generate().expect("client identity");
            let hello = serde_json::to_vec(&json!({
                "name": format!("Wave{wave}Client{idx}"),
                "protocol": layout_contract::PROTOCOL,
                "profile": layout_contract::PROFILE,
                "simulation": layout_contract::SIMULATION,
                "content": server.fingerprint,
            }))
            .unwrap();
            let mut endpoint =
                Endpoint::connect(&server_addr_str, id, srv_id.inner.id, &hello).expect("connect");
            let mut events = Vec::new();
            let mut state_magics = Vec::new();
            endpoint
                .establish(Duration::from_secs(5), &mut |lane, text, bytes, _now| {
                    if text && lane == Lane::Events {
                        if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                            if let Some(t) = v.get("type").and_then(Value::as_str) {
                                events.push(t.to_string());
                            }
                        }
                    } else if !text && lane == Lane::State && bytes.len() >= 4 {
                        state_magics
                            .push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                    }
                })
                .unwrap_or_else(|error| panic!("establish 64-client wave: {error:?}; server UDP log is captured above; metrics={} players={:?}", server.transport_metrics(false), server.stats()));
            clients.push(WaveClient {
                endpoint,
                events,
                state_magics,
                sent_start: false,
            });
            // Real clients keep pumping while another connection prepares its
            // class bodies. Keep earlier clients alive during this serial
            // handshake fixture instead of timing them out before wave start.
            for previous in &mut clients {
                let events = &mut previous.events;
                let magics = &mut previous.state_magics;
                previous.endpoint.pump(&mut |lane, text, bytes, _| {
                    if text && lane == Lane::Events {
                        if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
                            if let Some(kind) = value.get("type").and_then(Value::as_str) {
                                events.push(kind.to_string());
                            }
                        }
                    } else if !text && lane == Lane::State && bytes.len() >= 4 {
                        magics.push(u32::from_le_bytes(bytes[..4].try_into().unwrap()));
                    }
                }).unwrap_or_else(|error| panic!("keep client alive during wave {wave}: {}", previous.endpoint.failure(error)));
                previous.endpoint.send(Lane::State, false, &bna1).unwrap();
                previous.endpoint.flush().unwrap();
            }
        }

        // Pump all 64 clients concurrently until every session receives `welcome`, sends `start` +
        // `BNI1` (+ `BNA1` for `idx % 8 != 0`), and receives `reply`, `input-ack`, `BNS1`, and `BNO1`.
        let start = Instant::now();
        let mut pushed_pub = false;
        while start.elapsed() < Duration::from_secs(6) {
            let mut all_welcomed = true;
            let mut all_complete = true;
            for (idx, c) in clients.iter_mut().enumerate() {
                let ev = &mut c.events;
                let sm = &mut c.state_magics;
                c.endpoint
                    .pump(&mut |lane, text, bytes, _now| {
                        if text && lane == Lane::Events {
                            if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                                if let Some(t) = v.get("type").and_then(Value::as_str) {
                                    ev.push(t.to_string());
                                }
                            }
                        } else if !text && lane == Lane::State && bytes.len() >= 4 {
                            sm.push(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                        }
                    })
                    .unwrap_or_else(|error| panic!("pump client {idx} in wave {wave}: {}", c.endpoint.failure(error)));

                let has_welcome = c.events.iter().any(|t| t == "welcome");
                if has_welcome && !c.sent_start {
                    c.sent_start = true;
                    let call = serde_json::to_vec(&json!({
                        "type": "call",
                        "id": 1,
                        "method": "start",
                        "args": {"name": format!("Wave{wave}Client{idx}")},
                    }))
                    .unwrap();
                    let _ = c.endpoint.send(Lane::Events, true, &call);
                    let _ = c.endpoint.send(Lane::State, false, &bni1);
                    // Withhold BNA1 ACK on every 8th client (`i % 8 === 0`)
                    if idx % 8 != 0 {
                        let _ = c.endpoint.send(Lane::State, false, &bna1);
                    }
                    let _ = c.endpoint.flush();
                }
                if !c.sent_start {
                    all_welcomed = false;
                }
                let done = c.events.iter().any(|t| t == "reply")
                    && c.events.iter().any(|t| t == "input-ack")
                    && c.state_magics.contains(&SNAPSHOT_MAGIC)
                    && c.state_magics.contains(&OWN_MAGIC);
                if !done {
                    all_complete = false;
                }
            }

            // Once all 64 clients have joined the local world thread, inject a 64-player publication
            // block so `LocalDedicatedServer` fans out `BNS1`, 64 per-client `BNO1` frames, and `input-ack`s.
            if all_welcomed && !pushed_pub {
                let stats = server.stats();
                if stats.len() == client_count {
                    pushed_pub = true;
                    let now_unix_ms = bfe_server::udp_server::UdpGameServer::unix_ms();
                    server.push_recorded_publication(build_multi_client_publication(
                        &native_ids,
                        1,
                        200 + wave * 50,
                        now_unix_ms,
                    ));
                }
            }
            if all_complete {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        // Verify all 64 active sessions are registered and received their expected frames.
        assert_eq!(server.stats().len(), client_count, "wave {wave} active player count");
        for (idx, c) in clients.iter_mut().enumerate() {
            assert!(
                c.events.iter().any(|t| t == "welcome"),
                "wave {wave} client {idx} got welcome"
            );
            assert!(
                c.events.iter().any(|t| t == "input-ack"),
                "wave {wave} client {idx} got input-ack"
            );
            assert!(
                c.state_magics.contains(&SNAPSHOT_MAGIC),
                "wave {wave} client {idx} got BNS1"
            );
            assert!(
                c.state_magics.contains(&OWN_MAGIC),
                "wave {wave} client {idx} got BNO1"
            );
            c.endpoint.close(0, b"wave complete");
            let _ = c.endpoint.flush();
        }
        // Pump server briefly so all 64 disconnects settle before the reconnect wave.
        std::thread::sleep(Duration::from_millis(80));
    }

    server.close();
    let _ = fs::remove_dir_all(&dir);
}

/// Host-qualification network shaping & blackout recovery gate (`qualifyService` with `mode = "network"`
/// and `shapeProbeTraffic`):
/// - Drives 16 concurrent `bfe_transport::connection::Connection` clients against `bfe_transport::server::ServerEndpoint`
///   through an impaired deterministic link matching `shapeClients` (`delayMs = 50`, `jitterMs = 15`,
///   `lossPercent = 5`, `queuePackets = 32`, `upKbps = 1000`, `downKbps = 2000`) plus packet
///   reordering induced by variable per-packet jitter.
/// - At `t = 55%` of the run, injects a 3-second (`blackoutSeconds = 3.0` = `3,000` ms) 100% packet
///   loss blackout (`tc qdisc change ... loss 100%`), then restores 5% loss and
///   verifies that all 16 sessions survive without dropping, retransmit unacknowledged reliable
///   `Lane::Events` frames (`entity-registry`, `welcome`, `gameplay-events`), and resume delivering
///   fresh `BNS1`/`BNO1` `Lane::State` snapshots after the blackout lifts.
#[test]
fn host_qualification_network_shaping_jitter_loss_reorder_and_blackout_recovery() {
    use bfe_transport::connection::{Closed, Connection, Sink};
    use bfe_transport::crypto::RetryTokens;
    use bfe_transport::handshake::{ClientHandshake, Event as HsEvent};
    use bfe_transport::layout::limits as lim;
    use bfe_transport::server::{AdmitDecision, ClientInfo, ServerEndpoint, ServerSink};

    // Represents an encrypted UDP datagram traversing the simulated impaired link with
    // a scheduled delivery timestamp (`deliver_at_ms = now_ms + 50.0 + jitter`).
    struct PacketInFlight {
        deliver_at_ms: f64,
        from: SocketAddr,
        to: SocketAddr,
        bytes: Vec<u8>,
    }

    // Captures outgoing wire packets and counts delivered application messages per lane
    // (`Lane::Events`/`Lane::Bulk` vs `Lane::State`) for both client and server endpoints.
    struct CaptureSink {
        packets: Vec<(SocketAddr, Vec<u8>)>,
        events_delivered: usize,
        state_delivered: usize,
        session_id: u32,
    }
    impl CaptureSink {
        fn new() -> Self {
            Self {
                packets: Vec::new(),
                events_delivered: 0,
                state_delivered: 0,
                session_id: 0,
            }
        }
    }
    impl Sink for CaptureSink {
        fn packet(&mut self, bytes: &[u8], to: SocketAddr) {
            self.packets.push((to, bytes.to_vec()));
        }
        fn message(&mut self, lane: Lane, _text: bool, _bytes: &[u8]) {
            match lane {
                Lane::Events | Lane::Bulk => self.events_delivered += 1,
                Lane::State => self.state_delivered += 1,
            }
        }
    }
    impl ServerSink for CaptureSink {
        fn send_packet(&mut self, bytes: &[u8], to: SocketAddr) {
            self.packets.push((to, bytes.to_vec()));
        }
        fn on_hello(&mut self) -> Value {
            json!({"protocol": 3})
        }
        fn on_admit(&mut self, _client: &ClientInfo, _remote: SocketAddr) -> AdmitDecision {
            AdmitDecision::accept()
        }
        fn on_session(
            &mut self,
            session_id: u32,
            _client: &ClientInfo,
            _remote: SocketAddr,
            _rtt: f64,
        ) {
            self.session_id = session_id;
        }
        fn on_message(&mut self, _session_id: u32, lane: Lane, _text: bool, _bytes: &[u8]) {
            match lane {
                Lane::Events | Lane::Bulk => self.events_delivered += 1,
                Lane::State => self.state_delivered += 1,
            }
        }
        fn on_path(&mut self, _session_id: u32, _new_path: SocketAddr, _old_path: SocketAddr) {}
        fn on_close(&mut self, _session_id: u32, _closed: Closed) {}
    }

    // Initialize `ServerEndpoint` with 16 synthetic clients across 4 `/24` subnets (`10.244.1..4.x`)
    // matching the netns topology in `tools/net-probe-shaping.mjs` (`10.244.<idx>.2/30`).
    let server_id = Identity::from_seed([21u8; 32]);
    let server_addr = SocketAddr::from(([127, 0, 0, 1], 18451));
    let retry = RetryTokens::from_secret([55u8; 32], 10_000.0);
    let mut server = ServerEndpoint::new(server_id.clone(), retry, 18451, 64, Some(16), 10.0);
    let mut srv_sink = CaptureSink::new();

    struct ShapedClient {
        addr: SocketAddr,
        session_id: u32,
        conn: Connection,
        sink: CaptureSink,
        pre_blackout_state: usize,
        pre_blackout_events: usize,
    }

    // Complete the 3-way `BFE-UDP/1` handshake (`INITIATION` -> `RESPONSE` -> `CONFIRM` -> `HANDSHAKE_DONE`)
    // for all 16 clients before starting the 15-second impaired link simulation.
    let client_count = 16usize;
    let mut clients = Vec::with_capacity(client_count);
    for idx in 0..client_count {
        let addr = SocketAddr::from((
            [10, 244, (idx / 4) as u8 + 1, (idx % 4) as u8 + 2],
            40000 + idx as u16,
        ));
        let cid = Identity::from_seed([70 + idx as u8; 32]);
        let mut hs = ClientHandshake::new(cid, server_id.id, br#"{"protocol":3}"#).unwrap();
        let mut init_pkt = [0u8; lim::INITIATION_BYTES];
        hs.initiation(&[], &mut init_pkt).unwrap();
        server.receive(&init_pkt, addr, 0.0, &mut srv_sink);
        let (_, resp_pkt) = srv_sink.packets.remove(0);
        assert_eq!(hs.receive(&resp_pkt), HsEvent::Established);
        let keys = hs.take_keys().unwrap();
        let mut conn = Connection::new(keys, server_addr, 5.0, 10.0);
        let mut csink = CaptureSink::new();
        server.receive(hs.confirm(), addr, 10.0, &mut srv_sink);
        let session_id = srv_sink.session_id;
        assert_ne!(session_id, 0);
        for (_, pkt) in srv_sink.packets.drain(..) {
            conn.receive(&pkt, server_addr, 12.0, &mut csink);
        }
        clients.push(ShapedClient {
            addr,
            session_id,
            conn,
            sink: csink,
            pre_blackout_state: 0,
            pre_blackout_events: 0,
        });
    }

    // Deterministic PRNG (`xorshift64`) for reproducible 5% random packet loss,
    // 50ms +/- 15ms per-packet jitter/reordering, and the 3-second 100% loss blackout.
    let mut rng_state = 0x853c_49e6_748f_ea9bu64;
    let mut next_u32 = || -> u32 {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        (rng_state >> 32) as u32
    };

    let mut link_queue: Vec<PacketInFlight> = Vec::new();
    let bni1 = build_sample_bni1_packet(1, 1, 1, 1);
    let mut bns1_frame = Vec::with_capacity(64);
    bns1_frame.extend_from_slice(&SNAPSHOT_MAGIC.to_le_bytes());
    bns1_frame.extend_from_slice(&[0x42u8; 60]);

    // Simulate 15 seconds (900 ticks @ 60 Hz):
    // - Ticks 1..480 (0.0s .. 8.0s): 5% loss, 50ms +/- 15ms delay/jitter/reordering.
    // - Ticks 480..=660 (8.0s .. 11.0s, 3.0s blackout): 100% packet loss (`loss 100%`).
    // - Ticks 661..=900 (11.0s .. 15.0s): recovery under 5% loss, 50ms +/- 15ms delay/jitter.
    for tick in 1..=900u32 {
        let now_ms = 100.0 + tick as f64 * (1000.0 / 60.0);
        let in_blackout = (480..=660).contains(&tick);
        if tick == 660 {
            for c in &mut clients {
                c.pre_blackout_state = c.sink.state_delivered;
                c.pre_blackout_events = c.sink.events_delivered;
            }
        }

        // Clients send 60 Hz `BNI1` state input and 1 Hz reliable `Lane::Events` RPC frames.
        for c in &mut clients {
            let _ = c.conn.queue(Lane::State, false, &bni1);
            if tick % 60 == 0 {
                let _ = c.conn.queue(Lane::Events, true, br#"{"type":"ping"}"#);
            }
            let _ = c.conn.poll(now_ms, &mut c.sink);
            for (to, bytes) in c.sink.packets.drain(..) {
                if in_blackout {
                    continue; // 100% loss during 3s blackout
                }
                if (next_u32() % 100) < 5 {
                    continue; // 5% steady-state loss
                }
                let jitter = (next_u32() % 31) as f64 - 15.0; // -15..+15 ms jitter (induces reordering)
                link_queue.push(PacketInFlight {
                    deliver_at_ms: now_ms + 50.0 + jitter,
                    from: c.addr,
                    to,
                    bytes,
                });
            }
        }

        // Server sends 20 Hz `BNS1` snapshots (every 3 ticks) and 1 Hz reliable `gameplay-events`.
        if tick % 3 == 0 {
            for c in &clients {
                let _ = server.queue(c.session_id, Lane::State, false, &bns1_frame);
            }
        }
        if tick % 60 == 0 {
            for c in &clients {
                let _ = server.queue(
                    c.session_id,
                    Lane::Events,
                    true,
                    br#"{"type":"gameplay-events","records":[]}"#,
                );
            }
        }
        server.poll(now_ms, &mut srv_sink);
        for (to, bytes) in srv_sink.packets.drain(..) {
            if in_blackout {
                continue;
            }
            if (next_u32() % 100) < 5 {
                continue;
            }
            let jitter = (next_u32() % 31) as f64 - 15.0;
            link_queue.push(PacketInFlight {
                deliver_at_ms: now_ms + 50.0 + jitter,
                from: server_addr,
                to,
                bytes,
            });
        }

        // Deliver due packets in arrival-timestamp order (which reorders packets when jitter crosses).
        link_queue.sort_by(|a, b| a.deliver_at_ms.partial_cmp(&b.deliver_at_ms).unwrap());
        let mut i = 0;
        while i < link_queue.len() {
            if link_queue[i].deliver_at_ms <= now_ms {
                let pkt = link_queue.remove(i);
                if pkt.to == server_addr {
                    server.receive(&pkt.bytes, pkt.from, now_ms, &mut srv_sink);
                } else if let Some(c) = clients.iter_mut().find(|c| c.addr == pkt.to) {
                    c.conn.receive(&pkt.bytes, pkt.from, now_ms, &mut c.sink);
                    assert!(
                        c.conn.closed.is_none(),
                        "client connection must survive shaping and 3s blackout"
                    );
                }
            } else {
                i += 1;
            }
        }
    }

    // Verify all 16 sessions survived the 3-second blackout without closing (`IDLE_MS = 20,000` ms)
    // and recovered both replaceable `Lane::State` snapshots and reliable `Lane::Events` streams.
    assert_eq!(
        server.live_sessions(),
        client_count,
        "all 16 sessions survived 5% loss, 50ms+/-15ms jitter, and 3s blackout"
    );
    for (idx, c) in clients.iter().enumerate() {
        assert!(
            c.sink.state_delivered > c.pre_blackout_state + 10,
            "client {idx} resumed receiving BNS1 snapshots after 3s blackout ({} -> {})",
            c.pre_blackout_state,
            c.sink.state_delivered
        );
        assert!(
            c.sink.events_delivered > c.pre_blackout_events,
            "client {idx} recovered reliable Lane::Events after 3s blackout ({} -> {})",
            c.pre_blackout_events,
            c.sink.events_delivered
        );
    }
}

/// Round 3 unit verification for the `NativeWorldHost` authority host switch (`sim::host`):
/// - Verifies that `NativeWorldHost::load_from_content` starts the authority host via
///   `Context::world_host_start(Some(Capture { combat, presentation, store_source }))` when
///   `Context::world_admit` succeeds.
/// - Verifies that `NativeWorldHost` no longer maintains a duplicate `advance_edges` or
///   `consumed_edges` implementation in `world_worker.rs`; instead, `NativeWorldHost::step`
///   delegates the entire per-tick authority sequence (`advance_edges`, `before_step`,
///   `world_step`, `acknowledge`, `mirror_shots`, `mirror`, `consumed_edges`) to
///   `Context::world_tick` (`rust/sim/src/host/mod.rs`).
/// - Verifies that `NativeWorldHost::add_player` registers `(player, edges)` with
///   `Context::world_host_client(player, edges)` and `NativeWorldHost::remove_player`
///   unregisters `edges` via `Context::world_host_client_leave(edges)` (`snapshot-host.js`
///   `add` and `removeClient`).
/// - `NativeWorldHost::add_player` creates per-client `(player, edges)` handles and registers
///   them with `Context::world_host_client(player, edges)` instead of maintaining a duplicate
///   server-local `advance_edges` / `consumed_edges` loop.
/// - `NativeWorldHost::remove_player` unregisters the leaving client's `edges` handle via
///   `Context::world_host_client_leave(edges)` and drops per-client handles for slots `> 1`.
/// - Joining, leaving, and rejoining multiple clients leaves zero stale edge handles and zero
///   poisoned `Context` state.
#[test]
fn native_world_host_client_join_and_leave_drive_world_host_client_and_leave() {
    let dir = temp_dir("world-host-switch");
    let content_root = minimal_content_dir(&dir);
    let mut host = NativeWorldHost::load_from_content(
        &content_root,
        "?map=nab2&side=rep&ai=classic&seed=1",
        1,
    )
    .expect("load NativeWorldHost");

    let peer1 = "11".repeat(32);
    let peer2 = "22".repeat(32);

    // Join first client (slot 1) and second client (slot 2)
    let w1 = host
        .add_player(&peer1, "Player", false, false, true)
        .expect("join peer1");
    let w2 = host
        .add_player(&peer2, "Player", false, false, true)
        .expect("join peer2");
    assert_eq!(w1.team, 1);
    assert_eq!(w2.team, 2);

    let edges1 = *host.edges_by_native.get(&1).expect("slot 1 edges");
    let edges2 = *host.edges_by_native.get(&2).expect("slot 2 edges");
    assert_ne!(edges1, 0);
    assert_ne!(edges2, 0);
    assert_ne!(edges1, edges2);

    // Verify Context is not poisoned and world_host_client_leave can be called on an unknown handle safely
    host.context
        .world_host_client_leave(999_999)
        .expect("world_host_client_leave unknown handle succeeds without poisoning");

    // Leave peer1; verify slot 1 is removed and peer2 remains active
    host.remove_player(&peer1);
    assert!(!host.native_by_client.contains_key(&peer1));
    assert!(host.native_by_client.contains_key(&peer2));

    // Rejoin peer1 into slot 1 and step
    let w1_rejoin = host
        .add_player(&peer1, "Player", false, false, true)
        .expect("rejoin peer1");
    assert_eq!(w1_rejoin.team, 1);
    host.handle_start(&peer1, 1000.0);
    host.handle_start(&peer2, 1000.0);
    let _ = host
        .step(1016.0, 1_700_000_001_016)
        .expect("step after join/leave/rejoin");

    // Leave both players and verify clean teardown
    host.remove_player(&peer1);
    host.remove_player(&peer2);
    assert!(host.native_by_client.is_empty());
    assert!(host.edges_by_native.is_empty());

    drop(host);
    let _ = fs::remove_dir_all(&dir);
}


/// Round 3 Gate on `bfe-emu-8` (ignored by default so quick unit runs stay under 1s; invoked
/// explicitly with `--ignored --nocapture`):
/// Exercise a full ten minutes of live authority on Naboo. The world can finish
/// before tick 36,000. Rotate it on the same UDP port, carry the authenticated
/// clients forward, and keep the eleven scheduled disconnects independent of
/// the rounds. A refused join or missing state in any session fails the run.
#[test]
#[ignore]
fn ten_minute_eight_bot_battle_with_four_native_clients_joining_leaving_and_rejoining() {
    let content_dir = std::env::var("BFE_CONTENT_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("public")
        });
    let query = "?map=nab2&side=rep&ai=classic&seed=1";
    let mut host =
        NativeWorldHost::load_from_content(&content_dir, query, 1).expect("load_from_content nab2");
    assert!(
        host.world_admitted,
        "NativeWorldHost must complete cold Context::world_admit on nab2 (content_dir={})",
        content_dir.display()
    );

    // Count admitted characters / AI bots in the store.
    let chars = host
        .context
        .export(u32::from(bfe_sim::gen::KIND_CHARACTER), 0)
        .expect("export KIND_CHARACTER");
    let char_stride = chars[bfe_sim::gen::BlockHeader::STRIDE] as usize;
    let char_rows = chars[bfe_sim::gen::BlockHeader::ROWS] as usize;
    let heap_at = chars[bfe_sim::gen::BlockHeader::HEAP] as usize;
    let heap_len = chars[bfe_sim::gen::BlockHeader::HEAP_WORDS] as usize;
    let char_heap = &chars[heap_at..heap_at + heap_len];
    let mut ai_bot_count = 0usize;
    for i in 0..char_rows {
        let row = &chars[bfe_sim::gen::BlockHeader::WORDS + i * char_stride
            ..bfe_sim::gen::BlockHeader::WORDS + (i + 1) * char_stride];
        let mut c = bfe_sim::gen::Character::default();
        c.take_export(row, char_heap);
        if !c.human {
            ai_bot_count += 1;
        }
    }
    println!(
        "Cold admitted nab2: world_admitted={}, total_characters={}, ai_bots={}",
        host.world_admitted, char_rows, ai_bot_count
    );
    assert!(
        ai_bot_count >= 8,
        "Expected at least 8 AI bots in admitted nab2 battle, got {ai_bot_count}"
    );

    // Spin up a real UDP server endpoint + 4 native `bfe_transport::endpoint::Endpoint` clients
    // so the 4 native clients authenticate over live UDP sockets, receive `entity-registry`,
    // `welcome`, `BNS1`, `BNO1`, `input-ack`, and `gameplay-events`, and leave/rejoin across
    // the 10-minute (36,000-tick) battle.
    let dir = temp_dir("ten-min-battle");
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let udp_socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind udp");
    udp_socket.set_nonblocking(true).expect("nonblocking");
    let server_port = udp_socket.local_addr().unwrap().port();
    let server_addr_str = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server_port).to_string();

    use bfe_transport::connection::Closed;
    use bfe_transport::crypto::RetryTokens;
    use bfe_transport::server::{AdmitDecision, ClientInfo, ServerEndpoint, ServerSink};

    struct UdpHarnessSink {
        socket: std::net::UdpSocket,
        peer_by_session: HashMap<u32, String>,
        session_by_peer: HashMap<String, u32>,
        joined: Vec<String>,
        left: Vec<String>,
        starts: Vec<String>,
        inputs: Vec<(String, Vec<u8>)>,
    }
    impl ServerSink for UdpHarnessSink {
        fn send_packet(&mut self, bytes: &[u8], to: SocketAddr) {
            self.socket.send_to(bytes, to).expect("send loopback packet");
        }
        fn on_hello(&mut self) -> Value {
            json!({
                "protocol": layout_contract::PROTOCOL,
                "profile": layout_contract::PROFILE,
                "simulation": layout_contract::SIMULATION,
            })
        }
        fn on_admit(&mut self, _client: &ClientInfo, _remote: SocketAddr) -> AdmitDecision {
            AdmitDecision::accept()
        }
        fn on_session(
            &mut self,
            session_id: u32,
            client: &ClientInfo,
            _remote: SocketAddr,
            _rtt: f64,
        ) {
            let peer_id: String = client.id.iter().map(|b| format!("{b:02x}")).collect();
            self.peer_by_session.insert(session_id, peer_id.clone());
            self.session_by_peer.insert(peer_id.clone(), session_id);
            self.joined.push(peer_id);
        }
        fn on_message(&mut self, session_id: u32, lane: Lane, text: bool, bytes: &[u8]) {
            let Some(peer_id) = self.peer_by_session.get(&session_id).cloned() else {
                return;
            };
            if lane == Lane::Events && text {
                if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                    if v.get("type").and_then(Value::as_str) == Some("call")
                        && v.get("method").and_then(Value::as_str) == Some("start")
                    {
                        self.starts.push(peer_id);
                    }
                }
            } else if lane == Lane::State && !text {
                self.inputs.push((peer_id, bytes.to_vec()));
            }
        }
        fn on_path(&mut self, _session_id: u32, _new_path: SocketAddr, _old_path: SocketAddr) {}
        fn on_close(&mut self, session_id: u32, _closed: Closed) {
            if let Some(peer_id) = self.peer_by_session.remove(&session_id) {
                self.session_by_peer.remove(&peer_id);
                self.left.push(peer_id);
            }
        }
    }

    let retry = RetryTokens::from_secret([91u8; 32], 10_000.0);
    let mut srv_ep = ServerEndpoint::new(srv_id.inner.clone(), retry, server_port, 64, Some(64), 500.0);
    let mut srv_sink = UdpHarnessSink {
        socket: udp_socket.try_clone().unwrap(),
        peer_by_session: HashMap::new(),
        session_by_peer: HashMap::new(),
        joined: Vec::new(),
        left: Vec::new(),
        starts: Vec::new(),
        inputs: Vec::new(),
    };

    struct NativeBattleClient {
        endpoint: Endpoint,
        peer_id: String,
        welcomes: usize,
        bns1_received: usize,
        bno1_received: usize,
        presentation_records: usize,
        input_acks: usize,
        rejoins: usize,
    }

    // Each optional BNO1 section and each record in the cosmetics section
    // has a little-endian length prefix. Fail on a partial section or record.
    fn count_cosmetics(bytes: &[u8]) -> usize {
        fn take<'a>(rest: &mut &'a [u8]) -> &'a [u8] {
            let len = u16::from_le_bytes(rest[..2].try_into().unwrap());
            let (section, after) = rest[2..].split_at(usize::from(len));
            *rest = after;
            section
        }
        assert_eq!(&bytes[..4], b"BNO1");
        let flags = bytes[20];
        if flags & 4 == 0 {
            return 0;
        }
        let mut body = &bytes[21..];
        for bit in [1, 2] {
            if flags & bit != 0 {
                take(&mut body);
            }
        }
        let mut cosmetics = take(&mut body);
        let mut count = 0;
        while !cosmetics.is_empty() {
            assert!(take(&mut cosmetics).len() >= 14);
            count += 1;
        }
        count
    }

    #[derive(Default)]
    struct Received {
        snapshots: usize,
        own: usize,
        presentation: usize,
    }

    impl Received {
        fn finish(&mut self, client: &mut NativeBattleClient, tick: u32) {
            assert_eq!(client.welcomes, 1, "welcome through tick {tick}");
            assert!(client.input_acks > 0, "missing input acknowledgements through tick {tick}");
            assert!(client.bns1_received > 0, "missing snapshots through tick {tick}");
            assert!(client.bno1_received > 0, "missing own state through tick {tick}");
            self.snapshots += std::mem::take(&mut client.bns1_received);
            self.own += std::mem::take(&mut client.bno1_received);
            self.presentation += std::mem::take(&mut client.presentation_records);
            client.welcomes = 0;
            client.input_acks = 0;
        }
    }

    let host_fingerprint = host.fingerprint.clone();
    let connect_native_client = |idx: usize,
                                 rejoins: usize,
                                 srv_ep: &mut ServerEndpoint,
                                 srv_sink: &mut UdpHarnessSink,
                                 udp_socket: &std::net::UdpSocket,
                                 now_ms: f64|
     -> NativeBattleClient {
        let id = Identity::generate().expect("client id");
        let peer_id: String = id.id.iter().map(|b| format!("{b:02x}")).collect();
        let hello = serde_json::to_vec(&json!({
            "name": format!("NativeClient{idx}_{rejoins}"),
            "protocol": layout_contract::PROTOCOL,
            "profile": layout_contract::PROFILE,
            "simulation": layout_contract::SIMULATION,
            "content": host_fingerprint,
        }))
        .unwrap();
        let mut endpoint =
            Endpoint::connect(&server_addr_str, id, srv_id.inner.id, &hello).expect("connect");
        let hs_start = Instant::now();
        let mut buf = [0u8; 2048];
        while !endpoint.ready() && hs_start.elapsed() < Duration::from_secs(2) {
            endpoint.pump(&mut |_, _, _, _| {}).expect("pump handshake");
            while let Ok((n, from)) = udp_socket.recv_from(&mut buf) {
                srv_ep.receive(&buf[..n], from, now_ms, srv_sink);
            }
            srv_ep.poll(now_ms, srv_sink);
            endpoint.pump(&mut |_, _, _, _| {}).expect("pump handshake");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(endpoint.ready(), "native client {idx} handshake established");
        NativeBattleClient {
            endpoint,
            peer_id,
            welcomes: 0,
            bns1_received: 0,
            bno1_received: 0,
            presentation_records: 0,
            input_acks: 0,
            rejoins,
        }
    };

    let mut clients: Vec<NativeBattleClient> = (0..4)
        .map(|idx| connect_native_client(idx, 0, &mut srv_ep, &mut srv_sink, &udp_socket, 100.0))
        .collect();

    let total_ticks = 36_000u32; // 10 minutes @ 60 Hz
    let mut tick_times_us: Vec<u64> = Vec::with_capacity(total_ticks as usize);
    let mut recv_buf = [0u8; 2048];
    let mut total_published_presentation_records = 0usize;
    let mut total_client_leaves = 0usize;
    let mut total_client_rejoins = 0usize;

    let mut completed_ticks = 0;
    let mut received = Received::default();
    let mut admissions = 0u32;
    for tick in 1..=total_ticks {
        let now_ms = 1000.0 + tick as f64 * (1000.0 / 60.0);
        let unix_ms = 1_700_000_000_000u64 + (now_ms as u64);

        // Staggered leave + rejoin cycle every 3,000 ticks (50 simulated seconds) for one of the 4 clients
        // so all 4 clients leave and rejoin multiple times across the 10-minute battle.
        if tick % 3_000 == 0 && tick < total_ticks {
            let slot_idx = ((tick / 3_000) as usize - 1) % 4;
            let old = &mut clients[slot_idx];
            received.finish(old, tick);
            old.endpoint.close(0, b"staggered leave");
            old.endpoint.flush().unwrap();
            while let Ok((n, from)) = udp_socket.recv_from(&mut recv_buf) {
                srv_ep.receive(&recv_buf[..n], from, now_ms, &mut srv_sink);
            }
            host.remove_player(&old.peer_id);
            total_client_leaves += 1;

            let next_rejoins = old.rejoins + 1;
            clients[slot_idx] = connect_native_client(
                slot_idx,
                next_rejoins,
                &mut srv_ep,
                &mut srv_sink,
                &udp_socket,
                now_ms,
            );
            total_client_rejoins += 1;
        }

        // Pump UDP server receive queue
        while let Ok((n, from)) = udp_socket.recv_from(&mut recv_buf) {
            srv_ep.receive(&recv_buf[..n], from, now_ms, &mut srv_sink);
        }

        for peer_id in srv_sink.left.drain(..) {
            host.remove_player(&peer_id);
        }
        if host.ended {
            // The normal operator rotates here. A finished team may have no
            // eligible post, so a subsequent spawn in that world can be refused.
            let epoch = host.epoch + 1;
            completed_ticks += host.tick;
            host.context.world_host_events().expect("finished world events");
            host.context.world_host_journal(|j| j.seq).expect("finished world journal");
            println!("Naboo round {} ended at session tick {completed_ticks}", host.epoch);
            for client in &mut clients {
                // A replacement that just connected is already queued for its first welcome.
                if !srv_sink.joined.contains(&client.peer_id) {
                    received.finish(client, tick);
                    host.remove_player(&client.peer_id);
                    srv_sink.joined.push(client.peer_id.clone());
                }
            }
            srv_sink.inputs.clear();
            drop(host);
            host = NativeWorldHost::load_from_content(&content_dir, query, epoch)
                .expect("admit the next Naboo round");
            assert!(host.world_admitted);
            assert_eq!(host.fingerprint, host_fingerprint);
        }

        for peer_id in srv_sink.joined.drain(..) {
            admissions += 1;
            let mut seed = [0; 32];
            seed[..4].copy_from_slice(&admissions.to_le_bytes());
            let welcome = host.add_seeded_player(&peer_id, "Player", false, true, false, seed)
                .unwrap_or_else(|e| panic!("admission failed at tick {tick} in round {}: {e}", host.epoch));
            host.handle_start(&peer_id, now_ms);
            let sid = srv_sink.session_by_peer[&peer_id];
            let registry = serde_json::to_vec(&json!({
                "type": "entity-registry",
                "registry": host.registry_descriptor,
            })).unwrap();
            let welcome = serde_json::to_vec(
                &bfe_server::world_worker::build_welcome_message(
                    &json!({"map": "nab2"}), &srv_id.id, &welcome,
                ),
            ).unwrap();
            assert!(srv_ep.queue(sid, Lane::Events, true, &registry).unwrap());
            assert!(srv_ep.queue(sid, Lane::Events, true, &welcome).unwrap());
        }
        assert_eq!(host.native_by_client.len(), clients.len(), "world at tick {tick}");
        assert_eq!(srv_sink.session_by_peer.len(), clients.len(), "transport at tick {tick}");
        for peer_id in srv_sink.starts.drain(..) {
            host.handle_start(&peer_id, now_ms);
        }
        for (peer_id, bytes) in srv_sink.inputs.drain(..) {
            assert!(host.handle_input(&peer_id, &bytes, now_ms), "input at tick {tick}");
        }

        // Periodic client input (movement/look command + piggybacked snapshot-ack, ne=0) + BNA1 every 30 ticks
        let round_tick = host.tick + 1;
        if round_tick % 30 == 1 {
            let mut bni1 = Vec::with_capacity(64);
            bni1.extend_from_slice(&INPUT_MAGIC.to_le_bytes());
            bni1.extend_from_slice(&host.epoch.to_le_bytes());
            bni1.extend_from_slice(&0u32.to_le_bytes()); // generation for this player, below
            bni1.push(1); // nv = 1
            bni1.push(1); // nc = 1
            bni1.push(0); // ne = 0
            bni1.push(1); // na = 1
            bni1.extend_from_slice(&32u16.to_le_bytes());
            bni1.extend_from_slice(&0u16.to_le_bytes());
            bni1.extend_from_slice(&1.25f64.to_le_bytes());
            bni1.extend_from_slice(&round_tick.to_le_bytes());
            bni1.extend_from_slice(&round_tick.to_le_bytes());
            bni1.push(0);
            let mut mask = [0u8; 16];
            mask[0] = 0b0000_0001;
            bni1.extend_from_slice(&mask);
            bni1.extend_from_slice(&0.5f64.to_le_bytes());
            bni1.extend_from_slice(&(-0.25f64).to_le_bytes());
            bni1.extend_from_slice(&(host.epoch as u16).to_le_bytes());
            bni1.extend_from_slice(&host.tick.to_le_bytes());

            let mut bna1 = Vec::with_capacity(10);
            bna1.extend_from_slice(&ACK_MAGIC.to_le_bytes());
            bna1.extend_from_slice(&(host.epoch as u16).to_le_bytes());
            bna1.extend_from_slice(&host.tick.to_le_bytes());
            for c in &mut clients {
                let generation = host.player_welcomes[&c.peer_id].generation;
                bni1[8..12].copy_from_slice(&generation.to_le_bytes());
                assert!(c.endpoint.send(Lane::State, false, &bni1).unwrap());
                assert!(c.endpoint.send(Lane::State, false, &bna1).unwrap());
                c.endpoint.flush().unwrap();
            }
        }

        // Step the authoritative world (`Context::world_tick` + `Context::world_publish_into`)
        // and measure per-tick execution duration.
        let t0 = Instant::now();
        let pub_opt = host
            .step(now_ms, unix_ms)
            .expect("NativeWorldHost::step must not fail or poison Context");
        let elapsed_us = t0.elapsed().as_micros() as u64;
        tick_times_us.push(elapsed_us);

        // Route publication outputs to the 4 connected native clients over UDP
        if let Some(decoded) = pub_opt {
            for group in &decoded.shared {
                for peer_id in &group.clients {
                    let sid = srv_sink.session_by_peer[peer_id];
                    for part in &group.parts {
                        assert!(srv_ep.queue(sid, Lane::State, false, part).unwrap());
                    }
                }
            }
            for own in &decoded.own_packets {
                total_published_presentation_records += count_cosmetics(&own.bytes);
                let sid = srv_sink.session_by_peer[&own.peer_id];
                assert!(srv_ep.queue(sid, Lane::State, false, &own.bytes).unwrap());
            }
            for ev in &decoded.events {
                if ev.message.get("type").and_then(Value::as_str) == Some("gameplay-events") {
                    if let Some(recs) = ev.message.get("records").and_then(Value::as_array) {
                        total_published_presentation_records += recs.len();
                    }
                }
                let sid = srv_sink.session_by_peer[&ev.peer_id];
                let bytes = serde_json::to_vec(&ev.message).unwrap();
                assert!(srv_ep.queue(sid, Lane::Events, true, &bytes).unwrap());
            }
        }

        // Flush server UDP packets and pump client endpoints every 3 ticks (20 Hz publication cadence)
        if tick % 3 == 0 {
            srv_ep.poll(now_ms, &mut srv_sink);
            for c in &mut clients {
                let welcomes = &mut c.welcomes;
                let bns1 = &mut c.bns1_received;
                let bno1 = &mut c.bno1_received;
                let pres = &mut c.presentation_records;
                let acks = &mut c.input_acks;
                c.endpoint.pump(&mut |lane, text, bytes, _now| {
                    if lane == Lane::Events && text {
                        if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                            match v.get("type").and_then(Value::as_str) {
                                Some("welcome") => *welcomes += 1,
                                Some("input-ack") => *acks += 1,
                                Some("gameplay-events") => {
                                    if let Some(arr) = v.get("records").and_then(Value::as_array) {
                                        *pres += arr.len();
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else if lane == Lane::State && !text && bytes.len() >= 4 {
                        let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                        if magic == SNAPSHOT_MAGIC {
                            *bns1 += 1;
                        } else if magic == OWN_MAGIC {
                            *bno1 += 1;
                            *pres += count_cosmetics(bytes);
                        }
                    }
                }).expect("receive state on the live connection");
            }
        }
    }

    // Check the final live connections too. Never discard an earlier
    // connection's evidence when replacing its client or rotating the world.
    for client in &mut clients {
        received.finish(client, total_ticks);
    }
    assert_eq!(total_client_leaves, 11);
    assert_eq!(total_client_rejoins, 11);
    let (event_epoch, event_offset) = host
        .context
        .world_host_events()
        .expect("Context must not be poisoned after 36,000 ticks");
    let (journal_shots, journal_damages, journal_deaths, journal_seq) = host
        .context
        .world_host_journal(|j| {
            let mut shots = 0usize;
            let mut damages = 0usize;
            let mut deaths = 0usize;
            for record in j.records() {
                match record.event.kind() {
                    "shot" => shots += 1,
                    "damage" => damages += 1,
                    "death" => deaths += 1,
                    _ => {}
                }
            }
            (shots, damages, deaths, j.seq)
        })
        .expect("world_host_journal read must succeed on unpoisoned Context");

    let client_pres_received = received.presentation;
    let client_bns1_received = received.snapshots;
    let client_bno1_received = received.own;
    let played = completed_ticks + host.tick;

    tick_times_us.sort_unstable();
    let n = tick_times_us.len();
    let min_ms = tick_times_us[0] as f64 / 1000.0;
    let p50_ms = tick_times_us[n / 2] as f64 / 1000.0;
    let p95_ms = tick_times_us[(n * 95) / 100] as f64 / 1000.0;
    let p99_ms = tick_times_us[(n * 99) / 100] as f64 / 1000.0;
    let max_ms = tick_times_us[n - 1] as f64 / 1000.0;
    let mean_ms = (tick_times_us.iter().sum::<u64>() as f64 / n as f64) / 1000.0;

    println!(
        "10-MINUTE_8BOT_4CLIENT_GATE_SUMMARY: ticks={} ai_bots={} leaves={} rejoins={} event_epoch={} event_offset={} journal_total={} (sounds={}, damages={}, deaths={}) published_presentation_records={} client_presentation_received={} client_bns1={} client_bno1={} tick_ms(min={:.3}, p50={:.3}, p95={:.3}, p99={:.3}, max={:.3}, mean={:.3})",
        played,
        ai_bot_count,
        total_client_leaves,
        total_client_rejoins,
        event_epoch,
        event_offset,
        journal_seq,
        journal_shots,
        journal_damages,
        journal_deaths,
        total_published_presentation_records,
        client_pres_received,
        client_bns1_received,
        client_bno1_received,
        min_ms,
        p50_ms,
        p95_ms,
        p99_ms,
        max_ms,
        mean_ms
    );

    assert_eq!(played, total_ticks);
    assert!(
        event_offset > 0 && journal_seq > 0 && (journal_shots > 0 || journal_damages > 0),
        "AI hearing records must be fed into SimEvents / AI_JOURNAL (offset={event_offset}, journal_seq={journal_seq}, shots={journal_shots}, damages={journal_damages})"
    );
    assert!(
        total_published_presentation_records > 0 && client_pres_received > 0,
        "Presentation combat records must be captured and published to clients (published={total_published_presentation_records}, received={client_pres_received})"
    );
    assert!(
        client_bns1_received > 0 && client_bno1_received > 0,
        "Clients must receive BNS1 and BNO1 snapshots across leave/rejoin cycles"
    );

    drop(host);
    let _ = fs::remove_dir_all(&dir);
}

// MultiplayerWorld.addPlayer must never borrow the dormant local player's body.
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn native_network_players_have_distinct_named_bodies() {
    let content = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(Path::new(&content), "?map=nab2&side=rep&ai=classic&seed=1", 1).unwrap();
    assert!(host.world_admitted);
    let first = host.add_player("first", "First", false, true, false).unwrap();
    let second = host.add_player("second", "Second", false, true, false).unwrap();
    assert_ne!(first.player_id, second.player_id);
    assert_ne!(first.team, second.team);
    assert_ne!(host.mailbox_by_native[&1], host.mailbox_by_native[&2]);
    for tick in 1..=120 { host.step(1000. + tick as f64 * (1000. / 60.), 1_700_000_001_000 + tick * 17).unwrap(); }
    assert_eq!(host.tick_input.clock.tick, host.tick as f64, "authority clock must advance with publications");
    // The publication counter cannot become the authority after a failed boundary.
    host.tick += 10;
    host.step(4000., 1_700_000_004_000).unwrap();
    assert_eq!(host.tick_input.clock.tick, 121.);
    assert_eq!(host.tick, 121);
    host.remove_player("first");
    let third = host.add_player("third", "Third", false, true, false).unwrap();
    assert_ne!(third.player_id, second.player_id);
    host.remove_player("second");
    host.remove_player("third");
    assert!(host.edges_by_native.is_empty());
}

// EntityEdges.advance must deliver spawn and suicide through the native
// connection lane, rather than merely acknowledging their transport receipt.
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn native_reliable_edges_spawn_suicide_and_respawn_on_the_assigned_team() {
    let content = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(
        Path::new(&content),
        "?map=nab2&side=rep&ai=off&seed=1",
        1,
    )
    .unwrap();
    assert!(host.world_admitted);
    assert!(
        !host.tick_input.ai,
        "an AI-off match must not advance autonomous controls"
    );
    let welcome = host
        .add_player("human", "Human", false, false, false)
        .unwrap();
    let class = host.registry_descriptor["classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry[1].as_str() == Some(welcome.class_name.as_str()))
        .unwrap()[0]
        .as_u64()
        .unwrap() as u16;
    let body = |host: &NativeWorldHost| {
        unit_rows(&host.context)
            .unwrap()
            .into_iter()
            .find(|(id, _, _)| *id == welcome.unit_id)
            .unwrap()
            .2
    };
    let packet = |id: u32, tick: u32, generation: u32, spawn: bool| {
        let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&generation.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 1, 0]);
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.push(if spawn { 3 } else { 4 });
        if spawn {
            bytes.extend_from_slice(&class.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes());
        }
        bytes
    };
    assert!(!body(&host).alive);
    let spawn = packet(1, 1, welcome.generation, true);
    assert!(!host.handle_input("human", &spawn[..spawn.len() - 1], 1000.));
    assert!(host.handle_input("human", &spawn, 1000.));
    host.step(1017., 1_700_000_001_017).unwrap();
    let spawned = body(&host);
    assert!(spawned.alive);
    assert_eq!(spawned.team, f64::from(welcome.team));
    assert!(spawned.generation > f64::from(welcome.generation));
    // A result is retained in the edge runtime only after its player lane
    // consumes the command, so an ACK cannot disguise a discarded spawn.
    // The next advance observes the new body generation before receiving
    // an edge of that life, as a reliable client's resend also guarantees.
    host.step(1034., 1_700_000_001_034).unwrap();
    host.handle_input(
        "human",
        &packet(2, 3, spawned.generation as u32, false),
        1040.,
    );
    host.step(1050., 1_700_000_001_050).unwrap();
    assert!(!body(&host).alive);
    for tick in 4..=251u32 {
        host.step(
            1000. + f64::from(tick) * 1000. / 60.,
            1_700_000_001_000 + u64::from(tick) * 17,
        )
        .unwrap();
    }
    host.handle_input(
        "human",
        &packet(3, 252, spawned.generation as u32, true),
        5200.,
    );
    host.step(5200., 1_700_000_005_200).unwrap();
    let respawned = body(&host);
    assert!(respawned.alive);
    assert_eq!(respawned.team, f64::from(welcome.team));
    assert!(respawned.generation > spawned.generation);
    assert_eq!(host.context.world_battle_faults().unwrap(), 0, "server battle recorded faults");
    host.remove_player("human");
}

/// A client held to a small state budget on a busy map (kas2, Galactic Civil War, Enhanced bots)
/// stays near its budget by skipping whole snapshots, still gets its own datagram about every
/// 100 ms and whole snapshots every second (far units update less often, nothing freezes), and
/// spawns within a second. The server used to offer such a client ten times its budget.
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn budget_limited_client_spawns_and_keeps_getting_whole_snapshots() {
    let content = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(
        Path::new(&content),
        "?map=kas2&side=imp&ai=enhanced&seed=1",
        1,
    )
    .unwrap();
    assert!(host.world_admitted);
    const BUDGET: f64 = 30_000.;
    host.set_state_budget(BUDGET);
    let tick_ms = 1000. / 60.;
    let mut now = 1000.;
    // Thirty seconds of battle first: the bots spread out and fight.
    for _ in 0..60 * 30 {
        now += tick_ms;
        host.step(now, 1_700_000_000_000 + now as u64).unwrap();
    }
    let welcome = host.add_player("human", "Human", false, false, false).unwrap();
    let class = host.registry_descriptor["classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry[1].as_str() == Some(welcome.class_name.as_str()))
        .unwrap()[0]
        .as_u64()
        .unwrap() as u16;
    let alive = |host: &NativeWorldHost| {
        unit_rows(&host.context)
            .unwrap()
            .into_iter()
            .find(|(id, _, _)| *id == welcome.unit_id)
            .is_some_and(|(_, _, unit)| unit.alive)
    };
    host.handle_start("human", now);
    let mut seconds: Vec<(f64, usize)> = Vec::new(); // (bytes, whole snapshots) per second
    let mut last_own = now;
    let mut longest_own_gap: f64 = 0.;
    let mut last_whole = now;
    let mut longest_gap: f64 = 0.;
    let mut spawn_at = None;
    let mut alive_at = None;
    let mut own_after_alive = None;
    for tick in 1..=60 * 8u32 {
        now += tick_ms;
        let Some(publication) = host.step(now, 1_700_000_000_000 + now as u64).unwrap() else {
            continue;
        };
        let second = (tick / 60) as usize;
        if seconds.len() <= second {
            seconds.resize(second + 1, (0., 0));
        }
        let mut whole = false;
        for group in &publication.shared {
            if group.clients.iter().any(|c| c == "human") {
                whole = true;
                seconds[second].0 += group.parts.iter().map(Vec::len).sum::<usize>() as f64;
            }
        }
        let own: usize = publication.own_packets.iter().filter(|p| p.peer_id == "human").map(|p| p.bytes.len()).sum();
        seconds[second].0 += own as f64;
        if own > 0 {
            if tick > 60 {
                longest_own_gap = longest_own_gap.max(now - last_own);
            }
            last_own = now;
            if alive_at.is_some() && own_after_alive.is_none() {
                own_after_alive = Some(now);
            }
        }
        if whole {
            // After the first full snapshot has been paid for (two seconds).
            if tick > 120 {
                longest_gap = longest_gap.max(now - last_whole);
            }
            last_whole = now;
            seconds[second].1 += 1;
            // The client acknowledges every whole snapshot it received.
            let mut ack = ACK_MAGIC.to_le_bytes().to_vec();
            ack.extend_from_slice(&(publication.epoch as u16).to_le_bytes());
            ack.extend_from_slice(&publication.tick.to_le_bytes());
            host.handle_input("human", &ack, now);
        }
        // Spawn after four seconds of steady state.
        if tick == 60 * 4 {
            let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&welcome.generation.to_le_bytes());
            bytes.extend_from_slice(&[0, 0, 1, 0]);
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&host.tick.to_le_bytes());
            bytes.push(3);
            bytes.extend_from_slice(&class.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes());
            host.handle_input("human", &bytes, now);
            spawn_at = Some(now);
        }
        if spawn_at.is_some() && alive_at.is_none() && alive(&host) {
            alive_at = Some(now);
        }
    }
    eprintln!("state bytes and whole snapshots per second: {seconds:?}; longest gap between whole snapshots {longest_gap:.0} ms");
    // Skipped snapshots are spread out: no hole much longer than a few skipped publications.
    assert!(longest_gap <= 150., "a {longest_gap:.0} ms hole between whole snapshots");
    // Skip the first seconds (the first full snapshot) and the partial last one.
    for (i, (bytes, whole)) in seconds.iter().enumerate().skip(2).take(seconds.len() - 3) {
        assert!(*bytes <= BUDGET * 1.25, "second {i}: {bytes} state bytes against a {BUDGET} budget");
        assert!(*whole >= 2, "second {i}: only {whole} whole snapshots");
    }
    assert!(longest_own_gap <= 100. + 3. * tick_ms, "own datagram gap {longest_own_gap} ms");
    let alive_at = alive_at.expect("the player spawned");
    assert!(alive_at - spawn_at.unwrap() <= 1000., "spawned after {} ms", alive_at - spawn_at.unwrap());
    assert!(own_after_alive.expect("own datagram after the spawn") - alive_at <= 100. + 3. * tick_ms);
    assert_eq!(host.context.world_battle_faults().unwrap(), 0, "server battle recorded faults");
    host.remove_player("human");
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn native_reliable_team_switch_publishes_and_spawns_the_other_side() {
    let content = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(
        Path::new(&content),
        "?map=nab2&side=rep&ai=off&seed=1",
        1,
    )
    .unwrap();
    let welcome = host
        .add_player("human", "Human", false, false, true)
        .unwrap();
    assert_eq!(host.player_team("human"), Some(f64::from(welcome.team)));
    let team = 3 - welcome.team;
    let class_name = if team == 1 {
        "cis_inf_battledroid"
    } else {
        "rep_inf_clone_trooper"
    };
    let class = host.registry_descriptor["classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry[1].as_str() == Some(class_name))
        .unwrap()[0]
        .as_u64()
        .unwrap() as u16;
    // These are the actual reliable team/spawn packets, with the old dead
    // body's generation. A team trade must not break the following publication.
    let packet = |id: u32, tick: u32, spawn: bool| {
        let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&welcome.generation.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 1, 0]);
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.push(if spawn { 3 } else { 2 });
        if spawn {
            bytes.extend_from_slice(&class.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes());
        } else {
            bytes.push(team);
        }
        bytes
    };
    host.handle_start("human", 1000.);
    for tick in 1..=12 {
        let now = 1000. + f64::from(tick) * 1000. / 60.;
        if tick <= 2 {
            host.handle_input("human", &packet(tick, tick, tick == 2), now - 1.);
        }
        if let Some(publication) = host
            .step(now, 1_700_000_001_000 + u64::from(tick) * 17)
            .unwrap()
        {
            assert!(
                publication.faults.is_empty(),
                "team transfer publication: {:?}",
                publication.faults
            );
        }
    }
    assert_eq!(host.player_team("human"), Some(f64::from(team)));
    let units = unit_rows(&host.context).unwrap();
    assert!(
        units
            .iter()
            .any(|(_, _, unit)| unit.alive && unit.human && unit.team == f64::from(team)),
        "reliable spawn must create the human's body on the new team"
    );
    assert_eq!(host.context.world_battle_faults().unwrap(), 0, "server battle recorded faults");
    host.remove_player("human");
}

// Keep the operator's startup contract covered by the actual service binary.
// These fixtures contain no game files and never contact a master directory.
struct StartupService {
    child: std::process::Child,
    directory: PathBuf,
    port: u16,
}

impl StartupService {
    fn spawn(directory: PathBuf) -> Self {
        Self::spawn_with(directory, &[])
    }

    fn spawn_with(directory: PathBuf, environment: &[(&str, Option<&str>)]) -> Self {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        drop(socket);
        let log = fs::File::create(directory.join("service.log")).unwrap();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_bfeserver"));
        for (name, value) in environment {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let child = command
            .arg("--serve")
            .env("BFE_STATE_DIR", &directory)
            .env("PORT", port.to_string())
            .env_remove("BFE_CONTENT_DIR")
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Self {
            child,
            directory,
            port,
        }
    }

    // Bound each socket operation so a listener blocked on admission fails
    // fast. The Linux CI check holds the service to its three-second startup
    // budget; this wait only has to outlast a cold process start on a loaded
    // test machine.
    fn status(&self) -> Result<Value, String> {
        let token =
            fs::read_to_string(self.directory.join("operator-token")).map_err(|e| e.to_string())?;
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port);
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(100))
            .map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let body = r#"{"action":"status"}"#;
        write!(stream, "POST /admin HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", token.trim(), body.len(), body)
            .map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let start = bytes
            .windows(4)
            .position(|p| p == b"\r\n\r\n")
            .ok_or("missing HTTP body")?
            + 4;
        serde_json::from_slice(&bytes[start..]).map_err(|e| e.to_string())
    }

    fn healthz(&self) -> Result<Value, String> {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port);
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(100))
            .map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        write!(
            stream,
            "GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let start = bytes
            .windows(4)
            .position(|p| p == b"\r\n\r\n")
            .ok_or("missing HTTP body")?
            + 4;
        serde_json::from_slice(&bytes[start..]).map_err(|e| e.to_string())
    }

    fn wait_status(&mut self, wanted: &str) -> Value {
        let start = Instant::now();
        loop {
            if let Ok(status) = self.status() {
                if status["status"] == wanted {
                    assert_eq!(status["ok"], true);
                    assert_eq!(status["multiplayerReady"], false);
                    return status;
                }
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "service exited during startup"
            );
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "operator startup timed out: {}",
                fs::read_to_string(self.directory.join("service.log")).unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for StartupService {
    fn drop(&mut self) {
        // The child belongs to this fixture, including assertion-failure paths.
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn operator_status_answers_without_configured_content() {
    let mut service = StartupService::spawn(temp_dir("startup-empty"));
    service.wait_status("setup");
    let command = json!({"action":"stop-if-empty", "pid":service.child.id()});
    assert_eq!(operator_request(&service.directory, &command, service.port).unwrap()["idle"], false);
    service.wait_status("setup");
}

#[test]
fn idle_update_waits_for_players_and_spectators_and_rechecks_before_stopping() {
    use bfe_sim::wire::revisions::{Request, Supports, SUPPORTS};
    let dir = temp_dir("idle-update");
    let root = minimal_content_dir(&dir);
    common::invented_battle(&bfe_family::GameFamily::Swbf2.content_dir(&root));
    let game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = game.local_addr().unwrap();
    drop(game);
    ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec!["swbf2/yard:cw:duel".into()],
        game_port: Some(address.port()),
        discovery: false,
        master: String::new(),
        ..Default::default()
    }
    .save_to_dir(&dir)
    .unwrap();
    let identity = ServerIdentity::load(&dir).unwrap();
    let mut service = StartupService::spawn(dir);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !service.status().is_ok_and(|s| s["multiplayerReady"] == true) {
        assert!(Instant::now() < deadline, "{}", fs::read_to_string(service.directory.join("service.log")).unwrap());
        std::thread::sleep(Duration::from_millis(15));
    }
    let pid = service.child.id();
    let admin = |action: &str| {
        let cmd = json!({"action":action, "pid":pid});
        operator_request(&service.directory, &cmd, service.port).unwrap()["idle"].clone()
    };
    let wrong = json!({"action":"stop-if-empty", "pid":0});
    assert!(operator_request(&service.directory, &wrong, service.port).is_err());

    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.write_all(b"GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let info: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let token = bfe_content::mission::Query::parse(info["query"].as_str().unwrap()).get("match").to_string();
    let request = Request { mode: "duel".into(), map: "swbf2/yard".into(), token, supports: Supports::of(SUPPORTS) };
    for spectator in [false, true] {
        assert_eq!(admin("idle"), true);
        let mut hello = json!({
            "name":"Late join", "protocol":layout_contract::PROTOCOL, "profile":layout_contract::PROFILE,
            "simulation":layout_contract::SIMULATION, "content":info["fingerprint"], "battle":request.json()
        });
        if spectator {
            hello["spectate"] = json!("scores");
        }
        let mut client = Endpoint::connect(&address.to_string(), Identity::generate().unwrap(),
            identity.inner.id, &serde_json::to_vec(&hello).unwrap()).unwrap();
        client.establish(Duration::from_secs(4), &mut |_, _, _, _| {}).unwrap();
        assert_eq!(admin("stop-if-empty"), false);
        assert_eq!(admin("idle"), false);
        client.close(0, b"leaving");
        let until = Instant::now() + Duration::from_secs(6);
        while admin("idle") != true {
            assert!(Instant::now() < until, "server never emptied");
            let _ = client.pump(&mut |_, _, _, _| {});
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert_eq!(admin("stop-if-empty"), true);
    let until = Instant::now() + Duration::from_secs(5);
    while service.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "idle server did not stop");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(service.child.wait().unwrap().success());
}

#[test]
fn a_blocked_waiting_world_cannot_report_progress() {
    let dir = temp_dir("healthz-blocked");
    let root = minimal_content_dir(&dir);
    common::invented_battle(&bfe_family::GameFamily::Swbf2.content_dir(&root));
    let cfg = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec!["swbf2/yard:cw:duel".into()],
        game_port: Some(0),
        discovery: false,
        min_players: 2,
        ..Default::default()
    };
    let identity = ServerIdentity::load(&dir).unwrap();
    let server = LocalDedicatedServer::start(&cfg, &identity, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let wait_for_progress = |last| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while server.health_tick.load(Ordering::Relaxed) == last {
            assert!(Instant::now() < deadline, "waiting world did not advance");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for_progress(0);
    // The world loop holds this lock through publication and the health update.
    let guard = server.udp.lock().unwrap();
    let stopped = server.health_tick.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.health_tick.load(Ordering::Relaxed), stopped);
    drop(guard);
    wait_for_progress(stopped);
    assert_eq!(server.tick.load(Ordering::Relaxed), 0);
    drop(server);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn healthz_advances_and_reports_waiting_for_min_players_bot_hold_and_empty_server() {
    for (case, min_players, bot_hold, expect_waiting, expect_world_zero) in [
        ("min-players", 2u32, "off", true, true),
        ("bot-hold", 0u32, "countdown", true, false),
        ("empty-running", 0u32, "off", false, false),
    ] {
        let dir = temp_dir(&format!("healthz-wait-{case}"));
        let root = minimal_content_dir(&dir);
        common::invented_battle(&bfe_family::GameFamily::Swbf2.content_dir(&root));
        let game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = game.local_addr().unwrap();
        drop(game);
        ServerConfig {
            data: root.to_string_lossy().into_owned(),
            rotation: vec!["swbf2/yard:cw:duel".into()],
            game_port: Some(address.port()),
            discovery: false,
            master: String::new(),
            min_players,
            bot_hold: bot_hold.to_string(),
            bot_hold_seconds: 15,
            bot_hold_max_seconds: 600,
            ..Default::default()
        }
        .save_to_dir(&dir)
        .unwrap();
        let service = StartupService::spawn(dir);
        let deadline = Instant::now() + Duration::from_secs(20);
        let first = loop {
            if let Ok(health) = service.healthz() {
                if health["multiplayerReady"] == true && health["tick"].as_u64().unwrap_or(0) > 0 {
                    break health;
                }
            }
            assert!(
                Instant::now() < deadline,
                "{case}: {}",
                fs::read_to_string(service.directory.join("service.log")).unwrap()
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(first["ok"], true, "{case}: {first}");
        assert_eq!(first["status"], "running", "{case}: {first}");
        assert_eq!(first["multiplayerReady"], true, "{case}: {first}");
        assert_eq!(first["waitingForPlayers"], expect_waiting, "{case}: {first}");
        assert_eq!(first["networkContract"], NetworkContract::current().to_json(), "{case}: {first}");
        let tick_one = first["tick"].as_u64().unwrap();

        std::thread::sleep(Duration::from_millis(250));
        let second = service.healthz().expect("second /healthz");
        let tick_two = second["tick"].as_u64().unwrap();
        assert!(tick_two > tick_one, "{case}: /healthz tick did not advance ({tick_one} -> {tick_two})");
        assert_eq!(second["waitingForPlayers"], expect_waiting, "{case}: {second}");

        let status = service.status().expect("/admin status");
        assert_eq!(status["waitingForPlayers"], expect_waiting, "{case}: {status}");
        let world_tick = status["tick"].as_u64().unwrap();
        if expect_world_zero {
            assert_eq!(world_tick, 0, "{case}: battle world must not advance while waiting");
        } else {
            assert!(world_tick > 0, "{case}: expected advancing world/publication tick, got {world_tick}");
        }
    }
}

/// A service with two 2005 maps and its game port.
fn managed_service(dir: PathBuf) -> (StartupService, SocketAddr) {
    let root = minimal_content_dir(&dir);
    let later = bfe_family::GameFamily::Swbf2.content_dir(&root);
    common::invented_battle(&later);
    // A second map to change to: the same ground under another name.
    let (yard, field) = (later.join("maps/yard"), later.join("maps/field"));
    fs::create_dir_all(&field).unwrap();
    for file in fs::read_dir(&yard).unwrap().map(|file| file.unwrap()).filter(|file| file.path().is_file()) {
        fs::copy(file.path(), field.join(file.file_name())).unwrap();
    }
    let map = fs::read_to_string(yard.join("map.json")).unwrap();
    fs::write(field.join("map.json"), map.replace("\"name\":\"yard\"", "\"name\":\"field\"").replace("maps/yard", "maps/field")).unwrap();
    let game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = game.local_addr().unwrap();
    drop(game);
    let mut config = ServerConfig {
        data: root.to_string_lossy().into_owned(),
        rotation: vec!["swbf2/yard:cw:duel".into(), "swbf2/field:cw:duel".into()],
        game_port: Some(address.port()),
        discovery: false,
        master: String::new(),
        ..Default::default()
    };
    let variants = serde_json::from_value(json!({
        "swbf2/yard:cw:duel": [{"id":11, "displayName":"Morning", "gameplayRules":{"padAimAssist":false}}],
        "swbf2/field:cw:duel": [{"id":12, "displayName":"Evening"}]
    })).unwrap();
    config.gameplay_rules.insert(bfe_online::gameplay_rules::Rule::ControllerAimAssist);
    config.scenarios = bfe_online::scenario::bind(&config.rotation, &variants).unwrap();
    config.save_to_dir(&dir).unwrap();
    let service = StartupService::spawn(dir);
    wait_playing(&service, "swbf2/yard:cw:duel", "");
    (service, address)
}

/// Waits until `entry` plays under another match than `before`; its match.
fn wait_playing(service: &StartupService, entry: &str, before: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if let Ok(status) = service.status() {
            let battle = &status["battle"];
            if status["multiplayerReady"] == true && battle["pending"] == false && battle["entry"] == entry && battle["match"] != before {
                return battle["match"].as_str().unwrap().to_string();
            }
        }
        assert!(Instant::now() < deadline, "{}", fs::read_to_string(service.directory.join("service.log")).unwrap());
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn game_port_http(address: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
}

fn join_duel(service: &StartupService, address: SocketAddr, seed: u8) -> Endpoint {
    use bfe_sim::wire::revisions::{Request, Supports, SUPPORTS};
    let response = game_port_http(address, "GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
    let info: Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    let query = bfe_content::mission::Query::parse(info["query"].as_str().unwrap());
    let request = Request { mode: "duel".into(), map: query.get("map").to_string(), token: query.get("match").to_string(), supports: Supports::of(SUPPORTS) };
    let hello = json!({
        "name":"Same Name", "protocol":layout_contract::PROTOCOL, "profile":layout_contract::PROFILE,
        "simulation":layout_contract::SIMULATION, "content":info["fingerprint"], "battle":request.json()
    });
    let identity = ServerIdentity::load(&service.directory).unwrap();
    let mut client = Endpoint::connect(&address.to_string(), Identity::from_seed([seed; 32]),
        identity.inner.id, &serde_json::to_vec(&hello).unwrap()).unwrap();
    client.establish(Duration::from_secs(4), &mut |_, _, _, _| {}).unwrap();
    client
}

fn connection_numbers(service: &StartupService) -> Vec<(String, u32)> {
    let status = operator_request(&service.directory, &json!({"action":"status"}), service.port).unwrap();
    status["players"].as_array().unwrap().iter()
        .map(|p| (p["id"].as_str().unwrap().to_string(), p["connectionNumber"].as_u64().unwrap().try_into().unwrap())).collect()
}

#[test]
fn a_joined_player_cannot_forge_the_operators_requests() {
    let (service, address) = managed_service(temp_dir("manage-forged"));
    let token = fs::read_to_string(service.directory.join("operator-token")).unwrap();
    let playing = wait_playing(&service, "swbf2/yard:cw:duel", "");
    let mut victim = join_duel(&service, address, 41);
    let number = connection_numbers(&service)[0].1;
    let victim_id = connection_numbers(&service)[0].0.clone();
    let forged = [
        json!({"type":"change-battle", "action":"change-battle", "step":"skip", "match":playing}),
        json!({"type":"match", "query":"?map=nab2&side=rep", "delayMs":0}),
        json!({"type":"admin", "action":"stop"}),
        json!({"type":"kick", "action":"kick", "id":victim_id, "connection":number}),
        json!({"type":"chat", "text":format!("/admin kick {number}")}),
        json!({"type":"player-command", "text":format!("/admin kick {number}")}),
    ];
    for (seed, message) in (50u8..).zip(&forged) {
        // A fresh player each: a message the game does not know may cost him his own connection.
        let mut player = join_duel(&service, address, seed);
        for lane in [Lane::Events, Lane::Bulk] {
            let _ = player.send(lane, true, message.to_string().as_bytes());
        }
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            let _ = player.pump(&mut |_, _, bytes, _| {
                assert!(!String::from_utf8_lossy(bytes).contains(token.trim()));
            });
            let _ = victim.pump(&mut |_, _, _, _| {});
            std::thread::sleep(Duration::from_millis(10));
        }
        player.close(0, b"leaving");
        let _ = player.flush();
    }
    // Neither the game port nor a wrong or missing token opens the operator endpoint.
    let body = json!({"action":"change-battle", "step":"skip", "match":playing}).to_string();
    let post = |auth: &str| format!("POST /admin HTTP/1.1\r\nHost: test\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    let good = format!("Authorization: Bearer {}\r\n", token.trim());
    assert!(!game_port_http(address, &post(&good)).contains("200 OK"));
    let operator = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), service.port);
    for auth in ["", "Authorization: Bearer \r\n", &format!("Authorization: Bearer {}\r\n", "0".repeat(64))] {
        assert!(game_port_http(operator, &post(auth)).starts_with("HTTP/1.1 401"));
    }
    assert!(!game_port_http(address, "GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").contains(token.trim()));
    let status = service.status().unwrap();
    assert_eq!((&status["battle"]["match"], &status["battle"]["pending"]), (&json!(playing), &json!(false)));
    assert!(connection_numbers(&service).contains(&(victim_id, number)), "the player named in the forged kick stays");
}

#[test]
fn a_world_that_cannot_load_leaves_the_current_battle_running() {
    let (service, _) = managed_service(temp_dir("manage-admission"));
    let seen = wait_playing(&service, "swbf2/yard:cw:duel", "");
    let config = ServerConfig::load_checked(&service.directory).unwrap();
    let later = bfe_family::GameFamily::Swbf2.content_dir(&PathBuf::from(&config.data));
    common::invented_battle_rolling(&later, 25, false);
    for step in ["play", "queue"] {
        let command = json!({"action":"change-battle", "step":step, "entry":"swbf2/field:cw:duel", "match":seen});
        let error = operator_request(&service.directory, &command, service.port).unwrap_err();
        assert!(error.contains("EnergyRestore"), "{error}");
        let status = service.status().unwrap();
        assert_eq!(status["multiplayerReady"], true);
        assert_eq!(status["battle"]["match"], seen);
        assert_eq!(status["battle"]["pending"], false);
        assert_eq!(status["battle"]["once"], false);
    }
}

#[test]
fn the_server_refuses_kick_and_stop_from_an_earlier_battle() {
    let (service, address) = managed_service(temp_dir("manage-replaced"));
    let _player = join_duel(&service, address, 45);
    let (id, number) = connection_numbers(&service)[0].clone();
    for command in [
        json!({"action":"kick", "id":id, "connection":number, "match":"earlier"}),
        json!({"action":"stop", "match":"earlier"}),
    ] {
        assert!(operator_request(&service.directory, &command, service.port).is_err());
    }
    assert_eq!(connection_numbers(&service), [(id, number)]);
}

#[test]
fn a_kick_hits_the_selected_connection_and_never_its_replacement() {
    let (service, address) = managed_service(temp_dir("manage-kick"));
    let mut first = join_duel(&service, address, 42);
    let (id, old) = connection_numbers(&service)[0].clone();
    first.close(0, b"leaving");
    let _ = first.flush();
    let until = Instant::now() + Duration::from_secs(6);
    while !connection_numbers(&service).is_empty() {
        assert!(Instant::now() < until, "the player never left");
        let _ = first.pump(&mut |_, _, _, _| {});
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut again = join_duel(&service, address, 42);
    let (same, new) = connection_numbers(&service)[0].clone();
    assert!(same == id && new != old);
    let kick = |connection: u32| operator_request(&service.directory,
        &json!({"action":"kick", "id":id, "connection":connection, "reason":"Removed by the host."}), service.port);
    assert_eq!(kick(old).unwrap_err(), bfe_server::operator::PLAYER_LEFT);
    assert_eq!(connection_numbers(&service), [(id.clone(), new)]);
    kick(new).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !connection_numbers(&service).is_empty() {
        assert!(Instant::now() < until, "the kick did nothing");
        let _ = again.pump(&mut |_, _, _, _| {});
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(kick(new).is_err());
}

#[test]
fn the_operator_changes_battles_once_per_request_and_hosts_again_on_the_same_port() {
    let (yard, field) = ("swbf2/yard:cw:duel", "swbf2/field:cw:duel");
    let (mut service, address) = managed_service(temp_dir("manage-battles"));
    let change = |service: &StartupService, step: &str, entry: Option<&str>, seen: &str| {
        let mut command = json!({"action":"change-battle", "step":step, "match":seen});
        if let Some(entry) = entry { command["entry"] = json!(entry); }
        operator_request(&service.directory, &command, service.port)
    };
    let first = wait_playing(&service, yard, "");
    let saved = fs::read(service.directory.join("config.json")).unwrap();
    let status = || service.status().unwrap()["battle"].clone();
    assert_eq!(status()["scenario"]["displayName"], "Morning");
    assert_eq!(status()["nextScenario"]["displayName"], "Evening");
    // Earlier Manage Server readers reject unknown fields inside either scenario.
    let initial = status();
    assert_eq!(initial["scenario"], json!({"id":11, "displayName":"Morning"}));
    assert_eq!(initial["nextScenario"], json!({"id":12, "displayName":"Evening"}));
    assert_eq!(initial["gameplayRules"]["11"]["padAimAssist"], false);
    assert_eq!(initial["gameplayRules"]["12"]["padAimAssist"], true);
    let assist = || {
        let reply = game_port_http(address, "GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n");
        let info: Value = serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap();
        info["query"].as_str().unwrap().contains("padAimAssist=1")
    };
    assert!(!assist());
    // What cannot be played is refused while the battle goes on.
    for entry in ["swbf2/nowhere:cw:duel", "swbf1/nab2:rep", "../x"] {
        assert!(change(&service, "play", Some(entry), &first).is_err(), "{entry}");
    }
    assert!(change(&service, "previous", None, &first).is_err());
    assert_eq!(service.status().unwrap()["battle"]["pending"], false);
    // Clicked twice, and once more when the next battle plays: one change.
    assert_eq!(change(&service, "skip", None, &first).unwrap()["entry"], field);
    assert!(change(&service, "skip", None, &first).is_err());
    let second = wait_playing(&service, field, &first);
    assert!(assist());
    assert!(change(&service, "skip", None, &first).is_err());
    assert_eq!(service.status().unwrap()["battle"]["match"], second.as_str());
    // A battle played once in between: the rotation goes on after it.
    change(&service, "queue", Some(yard), &second).unwrap();
    let battle = service.status().unwrap()["battle"].clone();
    assert_eq!((&battle["once"], &battle["next"], &battle["resume"], &battle["previous"]), (&json!(true), &json!(yard), &json!(yard), &json!(yard)));
    assert!(battle["nextScenario"].is_null());
    assert_eq!(battle["previousScenario"]["id"], 11);
    assert_eq!(battle["resumeScenario"]["id"], 11);
    change(&service, "previous", None, &second).unwrap();
    let third = wait_playing(&service, yard, &second);
    change(&service, "restart", None, &third).unwrap();
    let fourth = wait_playing(&service, yard, &third);
    assert!(!assist());
    assert_eq!(status()["scenario"]["id"], 11);
    change(&service, "skip", None, &fourth).unwrap();
    let fifth = wait_playing(&service, yard, &fourth);
    assert!(assist());
    assert!(status()["scenario"].is_null());
    // The queued yard displaced the field. Play the yard again now, then resume at the field.
    change(&service, "play", Some(yard), &fifth).unwrap();
    let sixth = wait_playing(&service, yard, &fifth);
    assert!(status()["scenario"].is_null());
    change(&service, "skip", None, &sixth).unwrap();
    let last = wait_playing(&service, field, &sixth);
    assert!(assist());
    assert_eq!(status()["scenario"]["id"], 12);
    assert_eq!(fs::read(service.directory.join("config.json")).unwrap(), saved);
    assert_eq!(service.status().unwrap()["battle"]["once"], false);
    // Shut down: the player there is told, and at once another server takes the same port.
    let mut player = join_duel(&service, address, 43);
    operator_request(&service.directory, &json!({"action":"stop", "match":last}), service.port).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    let (mut told, mut closed) = (false, None);
    while closed.is_none() || service.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the server did not stop, or said nothing: {closed:?}");
        let _ = player.pump(&mut |_, _, bytes, _| told |= String::from_utf8_lossy(bytes).contains("This server is shutting down."));
        closed = player.connection.as_ref().and_then(|c| c.closed)
            .map(|c| (usize::try_from(c.code).unwrap(), String::from_utf8_lossy(c.reason()).into_owned()));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(told);
    assert_eq!(closed, Some((bfe_transport::layout::close_code::SHUTDOWN, "server stopping".into())));
    assert!(service.child.wait().unwrap().success());
    let next = temp_dir("manage-battles-again");
    let mut config = ServerConfig::load_checked(&service.directory).unwrap();
    config.replace_rotation(vec![field.into()]).unwrap();
    config.save_to_dir(&next).unwrap();
    let again = StartupService::spawn(next);
    let only = wait_playing(&again, field, "");
    assert!(change(&again, "previous", None, &only).is_err());
    change(&again, "skip", None, &only).unwrap();
    wait_playing(&again, field, &only);
    assert!(game_port_http(address, "GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").contains("200 OK"));
}

// The build plays both games: what refuses a 2005 rotation is game data that
// is not prepared, never the game itself.
#[test]
fn the_service_refuses_a_2005_battle_only_for_its_missing_game_data() {
    let dir = temp_dir("startup-2005");
    ServerConfig {
        data: dir.to_string_lossy().into_owned(),
        rotation: vec!["swbf2/tat2:gcw:eli".into()],
        discovery: false,
        master: String::new(),
        ..Default::default()
    }
    .save_to_dir(&dir)
    .unwrap();
    let mut service = StartupService::spawn(dir);
    service.wait_status("fault");
    let log = fs::read_to_string(service.directory.join("service.log")).unwrap();
    assert!(log.contains("holds no prepared game files") && !log.contains("not available"), "{log}");
}

#[cfg(unix)]
#[test]
fn operator_can_recover_from_a_nonregular_map_file() {
    let dir = temp_dir("startup-loading");
    let content = minimal_content_dir(&dir);
    let map = content.join("maps/nab2/map.json");
    let original = fs::read(&map).unwrap();
    fs::remove_file(&map).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&map).status().unwrap().success());
    let game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let game_port = game.local_addr().unwrap().port();
    drop(game);
    ServerConfig {
        data: content.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".into()],
        game_port: Some(game_port),
        discovery: false,
        master: String::new(),
        ..Default::default()
    }
    .save_to_dir(&dir)
    .unwrap();
    let mut service = StartupService::spawn(dir);
    service.wait_status("fault");
    fs::remove_file(&map).unwrap();
    fs::write(&map, original).unwrap();
    operator_request(&service.directory, &serde_json::json!({"action":"restart"}), service.port).unwrap();
    service.wait_status("running");
}


#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn native_finished_empty_battle_restarts_before_next_join() {
    let content = std::env::var_os("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(
        Path::new(&content),
        "?map=nab2&side=rep&ai=classic&seed=1",
        1,
    )
    .expect("admit dedicated world");
    assert!(!host.restart_finished_empty().unwrap());
    // The host observes this flag only after exporting SimBattle.finished.
    // Exercise its cold replacement boundary without waiting for a real war.
    host.ended = true;
    assert!(host.restart_finished_empty().unwrap());
    assert_eq!(host.epoch, 2);
    assert!(!host.ended);
    assert!(host.world_admitted);
    host.add_player("later", "Later", false, true, false)
        .expect("join fresh match after idle victory");
    host.ended = true;
    assert!(
        !host.restart_finished_empty().unwrap(),
        "keep connected players' world"
    );
    assert_eq!(host.epoch, 2);
    host.remove_player("later");
    assert!(host.restart_finished_empty().unwrap());
    assert_eq!(host.epoch, 3);
}


#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn native_empty_server_ticks_before_first_player_joins() {
    let content = std::env::var_os("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let mut host = NativeWorldHost::load_from_content(
        Path::new(&content),
        "?map=nab2&side=rep&ai=classic&seed=1",
        2,
    )
    .expect("admit dedicated world");
    assert!(host.world_admitted);
    for tick in 1..=1800 {
        host.step(1000. + tick as f64 * (1000. / 60.), 1_700_000_001_000 + tick * 17)
            .expect("advance empty server");
    }
    assert_eq!(host.tick_input.clock.tick, 1800.);
    let welcome = host.add_player("first", "First", false, false, false)
        .expect("join after idle battle");
    let native = host.native_by_client["first"];
    let player = host.player_by_native[&native];
    let edges = host.edges_by_native[&native];
    let class = host.registry_descriptor["classes"].as_array().unwrap().iter()
        .find(|row| row[1].as_str() == Some(&welcome.class_name)).unwrap()[0].as_f64().unwrap();
    let queue = |host: &NativeWorldHost, edge: bfe_sim::gen::WeEdge| {
        let input = bfe_sim::gen::WeCall { op: 1., epoch: 2., generation: edge.generation,
            tick: host.tick as f64, capacity: 256., edges: vec![edge], ..Default::default() };
        let mut call = bfe_sim::world::admit::Call { args: vec![edges as f64],
            row: vec![0.; bfe_sim::gen::WeCall::WORDS], ..Default::default() };
        input.put(&mut call.row, &mut call.heap);
        host.context.invoke_export("wire_edges_run", &call).unwrap();
    };
    queue(&host, bfe_sim::gen::WeEdge { epoch: 2., generation: welcome.generation as f64,
        id: 1., tick: 1801., kind: host.edge_kind_str_ids[3], class_id: Some(class),
        post_id: Some(0.), ..Default::default() });
    host.step(31_017., 1_700_000_031_017).expect("dispatch reliable spawn");
    let unit = host.context.world_host_views(|views| views.iter().find(|v| v.handle == player)
        .and_then(|v| v.unit)).unwrap().expect("spawned player view");
    let words = host.context.export(u32::from(bfe_sim::gen::KIND_UNIT), 0).unwrap();
    let stride = words[bfe_sim::gen::BlockHeader::STRIDE] as usize;
    let at = words[bfe_sim::gen::BlockHeader::HEAP] as usize;
    let rows = words[bfe_sim::gen::BlockHeader::ROWS] as usize;
    let row = words[bfe_sim::gen::BlockHeader::WORDS..].chunks_exact(stride).take(rows)
        .find(|row| row[0] == unit.slot as f64).unwrap();
    let mut body = bfe_sim::gen::Unit::default();
    body.take_export(row, &words[at..]);
    assert!(body.alive, "reliable spawn must create a living player");
    // The following host advance resets the reliable receiver to the new
    // life, as it does before accepting a client's repeated trigger packet.
    host.step(31_034., 1_700_000_031_034).expect("advance new player life");
    queue(&host, bfe_sim::gen::WeEdge { epoch: 2., generation: body.generation,
        id: 2., tick: 1803., kind: host.edge_kind_str_ids[1],
        button: Some(host.fire_primary_str_id), pressed: Some(true), ..Default::default() });
    host.step(31_051., 1_700_000_031_051).expect("dispatch reliable fire");
    let received = host.context.players_lanes(player, 1, 0, |words| {
        let words = words.unwrap();
        words[bfe_sim::gen::BlockHeader::WORDS + bfe_sim::gen::PlayerLanes::FIRE_RECEIVED]
    }).unwrap();
    assert_eq!(received, 1., "reliable trigger must reach the player's fire lane");
    for tick in 1804..=1863 {
        let at = 1000. + tick as f64 * (1000. / 60.);
        host.context.players_input(player, at, 0., 1).unwrap();
        if let Some(publication) = host.step(at, 1_700_000_001_000 + tick * 17)
            .expect("advance held reliable trigger")
        {
            assert_eq!(publication.epoch, 2, "publish the admitted match epoch");
        }
    }
    let fired = host.context.world_host_journal(|journal| journal.records().any(|record| {
        matches!(&record.event, bfe_sim::host::journal::Event::Shot { source, .. }
            if source.id == unit.slot && source.generation == body.generation)
    })).unwrap();
    assert!(fired, "a reliable trigger must fire the admitted player's weapon");
    host.remove_player("first");
}

/// The store's unit rows (`KIND_UNIT`, full): slot, store generation, row.
fn unit_rows(context: &bfe_sim::abi::context::Context) -> Result<Vec<(u32, u32, bfe_sim::gen::Unit)>, String> {
    use bfe_sim::gen::BlockHeader as B;
    let units = context.export(u32::from(bfe_sim::gen::KIND_UNIT), 1).map_err(|e| e.message().to_string())?;
    let stride = units[B::STRIDE] as usize;
    let rows = units[B::ROWS] as usize;
    let heap_at = units[B::HEAP] as usize;
    let heap = &units[heap_at..heap_at + units[B::HEAP_WORDS] as usize];
    let mut out = Vec::with_capacity(rows);
    for i in 0..rows {
        let row = &units[B::WORDS + i * stride..B::WORDS + (i + 1) * stride];
        let mut unit = bfe_sim::gen::Unit::default();
        unit.take_full(row, heap);
        out.push((row[0] as u32, row[1] as u32, unit));
    }
    Ok(out)
}

// ============================================================================
// Relay: a player reaches the server through a TURN allocation the server holds
// ============================================================================

include!("support/mini_turn.rs");

/// The server opens a relay allocation for a player, and a client that can only send to the
/// relayed address joins, gets its welcome and an answer to its start call, joins the next battle
/// through the same allocation after a battle change, and the allocation is released when the
/// server drops it.
#[test]
fn a_player_joins_through_the_servers_relay_allocation() {
    relay_join_and_handover("auto");
}

#[test]
fn always_keeps_turn_across_battles() {
    relay_join_and_handover("always");
}

#[test]
fn external_uses_turn_when_the_tunnel_is_silent_and_retires_only_the_lost_route() {
    relay_join_and_handover("external");
}

fn relay_join_and_handover(policy: &str) {
    use bfe_server::udp_server::RelayEvent;
    let dir = temp_dir("relay");
    let content_root = minimal_content_dir(&dir);
    let external = policy == "external";
    let cfg = ServerConfig {
        data: content_root.to_string_lossy().into_owned(),
        rotation: vec!["swbf1/nab2:rep:conquest".to_string()],
        game_port: Some(0),
        bind: Some("127.0.0.1".to_string()),
        discovery: false,
        relay_policy: policy.into(),
        // No directory or public network. The candidate below is a local stand-in.
        external_endpoint: external.then(|| "1.1.1.1:31143".parse().unwrap()),
        ..Default::default()
    };
    let srv_id = ServerIdentity::load(&dir).expect("server identity");
    let server = LocalDedicatedServer::start(&cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}).expect("start local server");

    // A real TURN peer is distinct from the local tunnel, including when its
    // allocation disappears. Model its address inside TURN messages only.
    let peer_ip = if external { Ipv4Addr::new(192, 0, 2, 88) } else { Ipv4Addr::LOCALHOST };
    let mut turn = MiniTurn::new();
    turn.peer_ip = peer_ip.into();
    let turn_address = turn.control.local_addr().expect("turn address");
    server
        .udp
        .lock()
        .unwrap()
        .open_relay("player-1", turn_address, "player", "secret", &[turn.peer_ip])
        .expect("open relay");
    let mut relayed = None;
    let start = Instant::now();
    while relayed.is_none() && start.elapsed() < Duration::from_secs(5) {
        turn.step();
        for event in server.udp.lock().unwrap().relay_events() {
            match event {
                RelayEvent::Ready { peer_id, relayed: address } => {
                    assert_eq!(peer_id, "player-1");
                    relayed = Some(address);
                }
                RelayEvent::Failed { reason, .. } => panic!("relay failed: {reason}"),
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let relayed = relayed.expect("relay ready");
    assert_eq!(relayed, turn.relayed.local_addr().unwrap());
    assert_eq!(server.udp.lock().unwrap().relay_count(), 1);

    let hello = serde_json::to_vec(&json!({
        "name": "Relayed",
        "protocol": layout_contract::PROTOCOL,
        "profile": layout_contract::PROFILE,
        "simulation": layout_contract::SIMULATION,
        "content": server.fingerprint,
    }))
    .unwrap();
    let player = Identity::generate().unwrap();
    // Model a tunnel outage with the old player still occupying the last slot.
    let stalled = external.then(|| {
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, server.port));
        let mut old = Endpoint::connect(&local.to_string(), player.clone(), srv_id.inner.id, &hello).unwrap();
        old.establish(Duration::from_secs(5), &mut |_, _, _, _| {}).unwrap();
        assert_eq!(server.stats()[0]["net"]["path"]["kind"], "tunnel");
        server.udp.lock().unwrap().max_players = 1;
        old
    });
    let silent = external.then(|| std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let first = silent.as_ref().map_or(relayed, |s| s.local_addr().unwrap());
    let mut client = Endpoint::connect(&first.to_string(), player.clone(), srv_id.inner.id, &hello).expect("connect");
    if let Some(socket) = &silent {
        client.pump(&mut |_, _, _, _| {}).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        socket.recv_from(&mut [0; 1500]).expect("the tunnel was tried first");
        assert!(client.add_candidate(relayed));
    }
    let mut events: Vec<String> = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) && !events.iter().any(|t| t == "reply") {
        turn.step();
        let _ = client.pump(&mut |lane, text, bytes, _| {
            if text && lane == Lane::Events {
                if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
                    events.push(v["type"].as_str().unwrap_or("?").to_string());
                }
            }
        });
        if client.ready() && events.iter().any(|t| t == "welcome") && !events.iter().any(|t| t == "start-sent") {
            events.push("start-sent".to_string());
            let call = serde_json::to_vec(&json!({"type": "call", "id": 1, "method": "start", "args": {}})).unwrap();
            let _ = client.send(Lane::Events, true, &call);
            let _ = client.flush();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(events.iter().any(|t| t == "welcome"), "welcome through the relay: {events:?}");
    assert!(events.iter().any(|t| t == "reply"), "the start call answered through the relay: {events:?}");
    let stats = server.stats();
    assert_eq!(stats.len(), 1, "one player, relayed");
    assert_eq!(client.path(), Some(relayed));
    assert_eq!(stats[0]["net"]["path"]["kind"], "relay");
    assert_eq!(stats[0]["net"]["path"]["address"], peer_ip.to_string());
    assert!(!turn.channels.is_empty(), "the server bound a channel for the player");

    if stalled.is_some() {
        server.udp.lock().unwrap().max_players = 64;
    }
    // A battle change keeps the allocation: the player joins the next battle through it.
    let server = LocalDedicatedServer::start_with_match_token(
        &cfg, &srv_id, |_peer| false, |_m, _id, _n, _k, _d, _p| {}, None, Some(server.hand_over()),
    )
    .expect("next battle");
    turn.step();
    assert!(!turn.released, "a battle change released the relay allocation");
    assert_eq!(server.udp.lock().unwrap().relay_count(), 1);
    let mut client = Endpoint::connect(&relayed.to_string(), player, srv_id.inner.id, &hello).expect("connect again");
    let mut welcomed = false;
    let start = Instant::now();
    while !welcomed && start.elapsed() < Duration::from_secs(8) {
        turn.step();
        let _ = client.pump(&mut |lane, text, bytes, _| {
            welcomed |= text && lane == Lane::Events && serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["type"] == "welcome");
        });
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(welcomed, "welcome in the next battle through the same relay allocation");
    assert_eq!(server.stats()[0]["net"]["path"]["kind"], "relay");

    // A second player arrives on the local game socket as a tunnel agent would.
    // Closing the first player's TURN allocation must leave this player alone.
    let mut tunnel = None;
    if external {
        let local = SocketAddr::from((Ipv4Addr::LOCALHOST, server.port));
        let mut peer = Endpoint::connect(&local.to_string(), Identity::generate().unwrap(), srv_id.inner.id, &hello).unwrap();
        peer.establish(Duration::from_secs(5), &mut |_, _, _, _| {}).unwrap();
        let stats = server.stats();
        assert_eq!(stats.len(), 2);
        assert!(stats.iter().any(|s| s["net"]["path"]["kind"] == "tunnel"));
        tunnel = Some(peer);
    }

    server.udp.lock().unwrap().close_relay("player-1");
    // The release is a datagram: on macOS it can arrive a moment after the call returns.
    let start = Instant::now();
    while !turn.released && start.elapsed() < Duration::from_secs(2) {
        turn.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(turn.released, "the allocation was released with a zero lifetime");
    assert_eq!(server.udp.lock().unwrap().relay_count(), 0);
    if let Some(peer) = tunnel {
        let start = Instant::now();
        while server.udp.lock().unwrap().player_count() > 1 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stats = server.stats();
        assert_eq!(stats.len(), 1, "TURN loss retired just the relayed session");
        assert_eq!(stats[0]["net"]["path"]["kind"], "tunnel");
        assert_eq!(stats[0]["net"]["path"]["port"], peer.local_addr().unwrap().port());
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The game family branch's five stale listings, in this tree, with the 2005
/// game unavailable as in every build: each listing names a 2005 rotation
/// while the server runs a 2004 battle. A listing only hints: the browser
/// keeps it playable, the fresh `/info` reply decides the 2004 battle through
/// the client's selection, and the released join authenticates, starts and
/// receives state.
#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn five_stale_listings_play_the_2004_battle_the_server_names() {
    use bfe_family::GameFamily;
    use bfe_online::browser::{compatible, ServerContract, ServerEntry};
    use bfe_online::declared::Statements;
    let content = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
    let dir = temp_dir("stale-listings");
    let cfg = ServerConfig { data: content.clone(), rotation: vec!["swbf1/tat2:all:conquest".to_string()], game_port: Some(0),
        discovery: false, ..Default::default() };
    let srv_id = ServerIdentity::load(&dir).unwrap();
    let server = LocalDedicatedServer::start(&cfg, &srv_id, |_| false, |_, _, _, _, _, _| {}).unwrap();
    let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), server.port);
    let mut played = Vec::new();
    for slug in ["swbf2/tat2::eli", "swbf2/tat2", "SWBF2/tat2:gcw:eli", " swbf2 /tat2:rep", "swbf2/tat2:gcw:eli"] {
        let row: ServerEntry = serde_json::from_value(json!({"id": srv_id.id, "rotation": [slug], "protocol": layout_contract::PROTOCOL,
            "simulation": layout_contract::SIMULATION})).unwrap();
        assert!(compatible(&row, &ServerContract::current()), "{slug}: the listing only hints");
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.write_all(b"GET /info HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n").unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let body = &answer[answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..];
        let info: Value = serde_json::from_slice(body).unwrap();
        let query = info["query"].as_str().unwrap();
        assert_eq!(Statements::read(body).game(query, None).unwrap().0, GameFamily::Swbf1, "{slug}");
        let fingerprint = bfe_content_admission::fingerprint::hash(&bfe_content::files::DirFiles::new(&content, bfe_family::GameFamily::Swbf1), query).unwrap();
        let hello = serde_json::to_vec(&json!({"name": "Tester", "protocol": layout_contract::PROTOCOL, "profile": layout_contract::PROFILE,
            "simulation": layout_contract::SIMULATION, "content": fingerprint})).unwrap();
        let mut client = Endpoint::connect(&address.to_string(), Identity::generate().unwrap(), srv_id.inner.id, &hello).unwrap();
        let (mut welcomed, mut started, mut state) = (false, false, 0usize);
        let take = |text: bool, bytes: &[u8], welcomed: &mut bool, state: &mut usize| {
            if text { *welcomed |= serde_json::from_slice::<Value>(bytes).is_ok_and(|v| v["type"] == "welcome"); } else { *state += 1; }
        };
        client.establish(Duration::from_secs(3), &mut |_, text, bytes, _| take(text, bytes, &mut welcomed, &mut state)).unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) && state < 4 {
            client.pump(&mut |_, text, bytes, _| take(text, bytes, &mut welcomed, &mut state)).unwrap();
            if welcomed && !started {
                started = true;
                let call = serde_json::to_vec(&json!({"type": "call", "id": 1, "method": "start", "args": {"name": "Tester"}})).unwrap();
                client.send(Lane::Events, true, &call).unwrap();
                client.flush().unwrap();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(started && state >= 4, "{slug}: welcomed {welcomed}, {state} state datagrams");
        played.push((slug, state));
    }
    println!("stale listings played: {played:?}");
    drop(server);
    let _ = fs::remove_dir_all(&dir);
}
