//! Online directory registration, dual-stack heartbeats, STUN NAT detection, and WebSocket
//! rendezvous signaling.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::bans::BanCache;
use crate::browser_info::BrowserInfo;
use crate::config::ServerConfig;
use crate::identity::{is_hex_64, load_identity, ServerIdentity};
use crate::master_client::{MasterClient, MasterEvent, SignalEnvelope};
use crate::network_contract::{validate_network_contract, wire_compatibility, WireCompatibility};
use crate::udp_server::{CandidateEntry, ReflexiveMap, RelayEvent, UdpGameServer};

/// A relay allocation not taken up by a playing player is released after this long
/// (`sweep(30000)`): identities are free, so offers alone must not
/// hold allocations.
const RELAY_UNUSED: Duration = Duration::from_secs(30);

/// One player's relay allocation as signalling sees it (`this.relays`).
#[derive(Clone, Debug)]
struct RelayEntry {
    /// When it was allocated or last seen in use: a player between two battles keeps it.
    used: Instant,
    /// The nonce of the player's latest offer: the relayed candidate answers that one.
    nonce: String,
    relayed: Option<SocketAddr>,
}

/// Returns `true` if `address` is a globally routable unicast IPv4 or IPv6 address
/// (`export function publicAddress(address)`).
///
/// Rejects private, loopback, unspecified, the carrier-grade NAT block, link-local, ULA (`fc00::/7`),
/// and multicast addresses, stripping any leading `::ffff:` IPv4-mapped prefix first.
pub fn public_address(address: &str) -> bool {
    let cleaned = address
        .trim()
        .strip_prefix("::ffff:")
        .or_else(|| address.trim().strip_prefix("::FFFF:"))
        .unwrap_or_else(|| address.trim());
    let base = cleaned.split('%').next().unwrap_or(cleaned);
    match base.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            let [a, b, _, _] = v4.octets();
            !(a == 10
                || a == 127
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                || a >= 224)
        }
        Ok(IpAddr::V6(v6)) => {
            let segments = v6.segments();
            if v6.is_unspecified() || v6.is_loopback() {
                return false;
            }
            let first_byte = (segments[0] >> 8) as u8;
            if first_byte == 0xfc || first_byte == 0xfd || first_byte == 0xff {
                return false;
            }
            if (segments[0] & 0xffc0) == 0xfe80 {
                return false;
            }
            true
        }
        Err(_) => false,
    }
}

/// Validates and normalizes an array of up to 8 UDP signaling candidates
/// (`export function parseCandidates(value)`).
///
/// Why candidate lists are capped at 8 entries and restricted to valid IP + port `1..=65535`:
/// Prevents amplified UDP hole-punch bursts and malformed WebSocket `answer` messages when a client
/// sends a crafted `offer`.
pub fn parse_candidates(value: &Value) -> Result<Vec<CandidateEntry>, String> {
    let arr = value
        .as_array()
        .ok_or_else(|| "invalid candidates".to_string())?;
    if arr.len() > 8 {
        return Err("invalid candidates".to_string());
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item
            .as_object()
            .ok_or_else(|| "invalid candidate".to_string())?;
        let address = obj
            .get("address")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "invalid candidate".to_string())?;
        let base_ip = address.split('%').next().unwrap_or("");
        if base_ip.parse::<IpAddr>().is_err() {
            return Err("invalid candidate".to_string());
        }
        let port_u64 = obj
            .get("port")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "invalid candidate".to_string())?;
        if !(1..=65535).contains(&port_u64) {
            return Err("invalid candidate".to_string());
        }
        let kind_raw = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("host");
        let kind = match kind_raw {
            "host" | "srflx" | "relay" => kind_raw.to_string(),
            _ => "host".to_string(),
        };
        out.push(CandidateEntry {
            address: address.to_string(),
            port: port_u64 as u16,
            kind: Some(kind),
        });
    }
    Ok(out)
}

/// Parses the STUN server `"host:port"` string (`OnlineServer.stunServer()`),
/// defaulting to `"relay.battlefronteternal.com:3478"`.
pub fn parse_stun_server(stun: Option<&str>) -> (String, u16) {
    let raw = stun.unwrap_or("relay.battlefronteternal.com:3478");
    if let Some((host, port_str)) = raw.rsplit_once(':') {
        if !host.is_empty() && port_str.bytes().all(|b| b.is_ascii_digit()) {
            let port = port_str.parse::<u16>().unwrap_or(3478);
            return (host.to_string(), if port == 0 { 3478 } else { port });
        }
    }
    (raw.to_string(), 3478)
}

/// Online directory registration and rendezvous signaling controller
/// (`export class OnlineServer`).
/// Public internet listing, NAT traversal, global ban-list sync, and signaling coordinator,
/// porting `OnlineServer`.
pub struct OnlineServer {
    pub id: String,
    pub identity: ServerIdentity,
    pub config: ServerConfig,
    pub wire: WireCompatibility,
    pub content: String,
    pub query: String,
    pub master: Arc<MasterClient>,
    pub bans: Arc<Mutex<BanCache<MasterClient>>>,
    network_bans: Option<Mutex<BanCache<MasterClient>>>,
    pub reflexive: Arc<Mutex<ReflexiveMap>>,
    pub offers: Arc<Mutex<HashMap<String, Instant>>>,
    pub beats: Arc<Mutex<u64>>,
    pub family_down: Arc<Mutex<HashMap<u8, Instant>>>,
    relays: Mutex<HashMap<String, RelayEntry>>,
    /// The STUN host learned from the master's relay URL (see [`Self::stun_server`]).
    master_stun: Mutex<Option<(String, u16)>>,
    /// Local addresses the system sends from towards the STUN server (see [`Self::natted`]).
    route_addresses: Mutex<Vec<String>>,
    /// Whether the directory accepted the latest registration or heartbeat (see [`Self::reachability`]).
    listed: AtomicBool,
    /// Whether the log already names the router in front of a direct-only server.
    router_told: AtomicBool,
    /// A live, reversible switch for new offers. Established paths keep running.
    tunnel_offers: AtomicBool,
    udp: Option<Arc<Mutex<UdpGameServer>>>,
    browser: Arc<dyn Fn() -> BrowserInfo + Send + Sync>,
    is_banned: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    delivery_store: std::path::PathBuf,
    moderation_worker: Mutex<Option<JoinHandle<()>>>,
    refreshing: Mutex<()>,
    /// The battle being played once it is no longer the one this server started with: the
    /// registration, the signalling connection and the relay allocations carry on across a battle
    /// change, and only these details change (see [`Self::next_battle`]).
    battle: RwLock<Option<NextBattle>>,
    /// The operator's sponsor logo, announced by its hash and sent when the directory asks.
    logo: Option<crate::sponsor_logo::SponsorLogo>,
    /// When the logo was last sent and whether the directory refused it (see `logo_upload_due`).
    logo_sent: Mutex<Option<(Instant, bool)>>,
}

/// One battle's details in the listing and in the answer to a match probe.
struct NextBattle {
    query: String,
    content: String,
    rotation: Vec<String>,
    browser: Arc<dyn Fn() -> BrowserInfo + Send + Sync>,
}

impl OnlineServer {
    /// Constructs an `OnlineServer` (`constructor`), validating the
    /// engine network contract, loading `identity.json`, and initializing `MasterClient` and `BanCache`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: ServerConfig,
        directory: &Path,
        network_contract: &Value,
        query: String,
        udp: Option<Arc<Mutex<UdpGameServer>>>,
        browser: Arc<dyn Fn() -> BrowserInfo + Send + Sync>,
        is_banned: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Result<Self, String> {
        config.check_external()?;
        let contract = validate_network_contract(network_contract)?;
        if let Some(port) = &udp {
            port.lock().map_err(|_| "game port unavailable")?.configure_routing(&config)?;
        }
        let wire = wire_compatibility(&contract);
        let identity = load_identity(&directory.join("identity.json"))?;
        let id = identity.id.clone();
        let master = Arc::new(MasterClient::new(
            &config.master,
            identity.clone(),
            config.online_notice_accepted,
        )?);
        let pin = directory.join("master-ban-key");
        let bans = Arc::new(Mutex::new(BanCache::directory(
            Arc::clone(&master), pin.clone(), master.base_url(), None,
        )));
        let network_bans = (!config.moderation.moderation_network.is_empty()).then(|| {
            let request = config.moderation.request(config.honor_global_bans);
            Mutex::new(BanCache::directory(Arc::clone(&master), pin, master.base_url(), Some((&id, request))))
        });
        let content = config
            .content
            .clone()
            .unwrap_or_else(|| "bfe-content-1".to_string());
        // A logo that cannot be read or is not a valid one is told, and the server is listed without it.
        let logo = match crate::sponsor_logo::load(config.sponsor.as_ref(), directory) {
            Ok(logo) => logo,
            Err(error) => {
                eprintln!("Sponsor logo not announced: {error}");
                None
            }
        };
        Ok(Self {
            id,
            identity,
            config,
            wire,
            content,
            query,
            master,
            bans,
            network_bans,
            reflexive: Arc::new(Mutex::new(ReflexiveMap::default())),
            offers: Arc::new(Mutex::new(HashMap::new())),
            beats: Arc::new(Mutex::new(0)),
            family_down: Arc::new(Mutex::new(HashMap::new())),
            relays: Mutex::new(HashMap::new()),
            master_stun: Mutex::new(None),
            route_addresses: Mutex::new(Vec::new()),
            listed: AtomicBool::new(false),
            router_told: AtomicBool::new(false),
            tunnel_offers: AtomicBool::new(true),
            udp,
            browser,
            is_banned,
            stop: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
            delivery_store: directory.join("operator.sqlite"),
            moderation_worker: Mutex::new(None),
            refreshing: Mutex::new(()),
            battle: RwLock::new(None),
            logo,
            logo_sent: Mutex::new(None),
        })
    }

    /// Builds the directory listing payload (`OnlineServer.listing()`).
    ///
    /// A direct-only server (`relayPolicy === "never"`) advertises `[{"port": port, "transport": "udp"}]`
    /// in `endpoints` so the master records the source IP of each heartbeat for direct client pings;
    /// `"auto"` and `"always"` servers advertise `endpoints: []` to keep their IP private until rendezvous.
    pub fn listing(&self) -> Value {
        let direct = self.config.relay_policy == "never";
        let (players, udp_port) = self
            .udp
            .as_ref()
            .and_then(|u| u.lock().ok().map(|g| (g.player_count(), Some(g.port()))))
            .unwrap_or((0, None));
        let max_players = self.config.max_players.unwrap_or(64);
        let port = udp_port.or(self.config.game_port).unwrap_or(18451);
        let endpoints = if direct {
            serde_json::json!([{ "port": port, "transport": "udp" }])
        } else {
            serde_json::json!([])
        };
        let battle = self.battle.read().unwrap_or_else(|e| e.into_inner());
        let (browser, content, rotation) = match battle.as_ref() {
            Some(b) => ((b.browser)(), b.content.clone(), b.rotation.clone()),
            None => ((self.browser)(), self.content.clone(), self.config.rotation.clone()),
        };
        drop(battle);
        // The directory lists entries with all three parts: a 2005 entry that left its era empty is
        // listed with the era its battle plays.
        let rotation: Vec<String> = rotation.iter().map(|entry| crate::config::played_entry(&self.config.data, entry)).collect();
        let games = crate::config::published_games(&rotation);
        let mut obj = serde_json::json!({
            "name": listed_name(&self.config.name),
            "protocol": self.wire.protocol,
            "profile": self.wire.profile,
            "simulation": self.wire.simulation,
            "content": content,
            "rotation": rotation,
            "players": players,
            "maxPlayers": max_players,
            "relayPolicy": self.config.listed_policy(),
            "endpoints": endpoints,
            "fingerprint": self.identity.fingerprint,
        });
        if let (Some(map), Some(games)) = (obj.as_object_mut(), games) {
            map.insert("games".to_string(), serde_json::json!(games));
        }
        // The logo's SHA-256: the directory lists it only for a server it sponsors.
        if let (Some(map), Some(logo)) = (obj.as_object_mut(), self.logo.as_ref()) {
            map.insert("logo".to_string(), Value::String(logo.sha256.clone()));
        }
        if let (Some(map), Ok(Value::Object(browser_map))) =
            (obj.as_object_mut(), serde_json::to_value(browser))
        {
            for (k, v) in browser_map {
                map.insert(k, v);
            }
        }
        obj
    }

    /// Sends a heartbeat `PUT /v1/servers/:id` to the master (`async beat()`).
    pub fn beat(&self) -> Result<(), String> {
        let family = if self.config.relay_policy == "never" {
            let mut b = self.beats.lock().map_err(|_| "lock poisoned")?;
            let f = if *b % 2 == 0 { 4 } else { 6 };
            *b += 1;
            f
        } else {
            0
        };
        let now = Instant::now();
        let forced = if family != 0 {
            let down = self.family_down.lock().map_err(|_| "lock poisoned")?;
            if down.get(&family).is_some_and(|until| *until > now) {
                0
            } else {
                family
            }
        } else {
            0
        };
        let route = format!("/v1/servers/{}", self.id);
        let listing = self.listing();
        match self.master.request(&route, "PUT", Some(&listing), forced) {
            Ok(reply) => {
                self.send_logo_if_wanted(&reply);
                Ok(())
            }
            Err(err) => {
                // Only fall back and mark `forced` down on transport-level failures (`status == None`),
                // never on HTTP 4xx/5xx responses from the master (`if (!family || error.status) throw error`).
                if forced == 0 || err.status.is_some() {
                    return Err(err.message);
                }
                if let Ok(mut down) = self.family_down.lock() {
                    down.insert(forced, Instant::now() + Duration::from_secs(600));
                }
                self.master
                    .request(&route, "PUT", Some(&listing), 0)
                    .map(|reply| self.send_logo_if_wanted(&reply))
                    .map_err(|e| e.message)
            }
        }
    }

    /// Sends the logo's bytes when the directory's reply asks for them (`logoWanted`: a sponsored
    /// server whose logo it does not hold yet), at most once a minute whatever the answer, ten
    /// minutes after a refusal. What the directory says is logged without control characters and
    /// cut short.
    fn send_logo_if_wanted(&self, reply: &Value) {
        if reply.get("logoWanted") != Some(&Value::Bool(true)) {
            return;
        }
        let Some(logo) = self.logo.as_ref() else { return };
        let Ok(mut sent) = self.logo_sent.lock() else { return };
        let now = Instant::now();
        if !logo_upload_due(*sent, now) {
            return;
        }
        *sent = Some((now, false));
        use base64::Engine as _;
        let body = serde_json::json!({ "png": base64::engine::general_purpose::STANDARD.encode(&logo.png) });
        match self.master.request(&format!("/v1/servers/{}/logo", self.id), "PUT", Some(&body), 0) {
            Ok(_) => eprintln!("Sponsor logo sent to the directory ({} bytes).", logo.png.len()),
            Err(error) => {
                *sent = Some((now, true));
                eprintln!("Sponsor logo not taken by the directory: {}", logged_text(&error.message));
            }
        }
    }

    /// Checks whether `id` is on the signed global ban list when `honorGlobalBans` is enabled
    /// (`OnlineServer.globallyBanned(id)`).
    pub fn globally_banned(&self, id: &str) -> bool {
        if !self.config.honor_global_bans {
            return false;
        }
        self.bans
            .lock()
            .map(|b| b.contains(id))
            .unwrap_or(false)
    }

    fn refresh_one(cache: &Mutex<BanCache<MasterClient>>) -> Result<(), String> {
        let mut next = cache.lock().map_err(|_| "ban cache unavailable")?.for_refresh();
        if let Err(err) = next.refresh() {
            if let Ok(mut current) = cache.lock() { current.failed(&err); }
            return Err(err);
        }
        *cache.lock().map_err(|_| "ban cache unavailable")? = next;
        Ok(())
    }

    fn access(&self) -> crate::trust::Access {
        let global = self.bans.lock().ok().and_then(|b| b.snapshot.clone());
        let network = self.network_bans.as_ref().and_then(|cache| cache.lock().ok()?.snapshot.clone());
        crate::trust::Access::ready(&self.config, &self.id, global, network)
    }

    fn install_access(&self) -> Result<(), String> {
        let access = self.access();
        if let Some(udp) = &self.udp {
            let mut udp = udp.lock().map_err(|_| "game port unavailable")?;
            udp.access = access;
            let now = crate::bans::now();
            for id in udp.players() {
                if let Some(reason) = udp.access.refusal(&id, true, now) {
                    udp.kick(&id, reason.message());
                }
            }
        }
        Ok(())
    }

    /// Refresh both signed decisions, serialized with the periodic refresh.
    pub fn refresh_bans(&self) -> Result<(), String> {
        let _refresh = self.refreshing.lock().map_err(|_| "ban refresh unavailable")?;
        // Failure of one authority must never suppress the other.
        let global = if self.config.honor_global_bans { Self::refresh_one(&self.bans) } else { Ok(()) };
        let network = if let Some(cache) = &self.network_bans { Self::refresh_one(cache) } else { Ok(()) };
        self.install_access()?;
        global.and(network)
    }

    /// Returns the STUN `(host, port)` pair (`OnlineServer.stunServer()`): the configured one,
    /// else the relay host the master names (so a server registered with another master asks
    /// that master's relay), else the default.
    pub fn stun_server(&self) -> (String, u16) {
        if self.config.stun.is_none() {
            if let Some(stun) = self.master_stun.lock().ok().and_then(|s| s.clone()) {
                return stun;
            }
        }
        parse_stun_server(self.config.stun.as_deref())
    }

    /// Learns the master's relay host for STUN when the configuration names none. A server
    /// with relay policy never is refused relay credentials and keeps the default.
    fn learn_master_stun(&self) {
        if self.config.stun.is_some() {
            return;
        }
        let Ok(servers) = self.master.credentials(&self.id, None) else {
            return;
        };
        if let Some(server) = servers.iter().find(|s| s.relay_type == "TurnUdp") {
            if let Ok(mut stun) = self.master_stun.lock() {
                *stun = Some((server.hostname.clone(), server.port));
            }
        }
    }

    /// Queries the STUN server from the game port to discover the server's reflexive IPv4 and IPv6
    /// addresses (`async discover()`).
    ///
    /// The requests go out from the game socket and their answers come back through the game
    /// loop's poll, so no game packet is lost to the query and the game loop is never held up.
    /// A server whose game socket nobody polls yet reads the answers itself.
    pub fn discover(&self) {
        if self.config.listed_policy() == "always" {
            return;
        }
        let Some(udp_arc) = self.udp.as_ref() else {
            return;
        };
        let (host, port) = self.stun_server();
        let mut addrs_v4 = None;
        let mut addrs_v6 = None;
        if let Ok(iter) = bfe_transport::resolve::host(&host, port, Instant::now() + Duration::from_secs(3)) {
            for addr in iter {
                match addr {
                    SocketAddr::V4(_) if addrs_v4.is_none() => addrs_v4 = Some(addr),
                    SocketAddr::V6(_) if addrs_v6.is_none() => addrs_v6 = Some(addr),
                    _ => {}
                }
            }
        }
        let targets: Vec<SocketAddr> = [addrs_v4, addrs_v6].into_iter().flatten().collect();
        if let Ok(mut routes) = self.route_addresses.lock() {
            *routes = targets.iter().filter_map(|t| route_address(*t)).collect();
        }
        let polled = |udp: &Arc<Mutex<UdpGameServer>>| udp.lock().map(|u| u.polls()).unwrap_or(0);
        let before = polled(udp_arc);
        let sent: Vec<[u8; 12]> = match udp_arc.lock() {
            Ok(mut udp) => targets.iter().filter_map(|t| udp.send_binding(*t)).collect(),
            Err(_) => return,
        };
        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut map = ReflexiveMap::default();
        let mut answered = 0;
        while Instant::now() < deadline && answered < sent.len() {
            thread::sleep(Duration::from_millis(20));
            let Ok(mut udp) = udp_arc.lock() else {
                return;
            };
            for tx in &sent {
                if let Some(mapped) = udp.binding_answer(tx) {
                    answered += 1;
                    let entry = CandidateEntry {
                        address: mapped.ip().to_string(),
                        port: mapped.port(),
                        kind: Some("srflx".to_string()),
                    };
                    if mapped.is_ipv4() {
                        map.ipv4 = Some(entry);
                    } else {
                        map.ipv6 = Some(entry);
                    }
                }
            }
        }
        if answered == 0 && polled(udp_arc) == before {
            map = self.discover_unpolled(addrs_v4, addrs_v6);
        }
        // Nothing answered: keep what the last discovery found rather than forget it.
        if map == ReflexiveMap::default() {
            return;
        }
        if let Ok(mut guard) = self.reflexive.lock() {
            *guard = map;
        }
        // Only a player's connection proves that a router forwards the port, so this says what
        // is known: a router stands in front of a server that has no relay to fall back to.
        if self.config.relay_policy == "never" && self.natted() && !self.router_told.swap(true, Ordering::Relaxed) {
            let port = udp_arc.lock().map(|udp| udp.port()).unwrap_or_default();
            eprintln!(
                "This server is behind a router and its relay policy is never. Unless the router forwards port {port} \
                 (UDP and TCP) to this computer, some players cannot join. Set relayPolicy to auto to let them join through the relay."
            );
        }
    }

    /// Whether a reflexive address is known.
    fn discovered(&self) -> bool {
        self.reflexive.lock().is_ok_and(|r| *r != ReflexiveMap::default())
    }

    /// Reflexive discovery for a game socket nobody polls: reads the answers from it directly.
    fn discover_unpolled(&self, addrs_v4: Option<SocketAddr>, addrs_v6: Option<SocketAddr>) -> ReflexiveMap {
        let mut map = ReflexiveMap::default();
        let Some(udp_arc) = self.udp.as_ref() else {
            return map;
        };
        if let Ok(udp) = udp_arc.lock() {
            if let Some(target) = addrs_v4 {
                if let Ok(res) = udp.reflexive(target, Duration::from_millis(1500)) {
                    if res.ipv4.is_some() {
                        map.ipv4 = res.ipv4;
                    }
                }
            }
            if let Some(target) = addrs_v6 {
                if let Ok(res) = udp.reflexive(target, Duration::from_millis(1500)) {
                    if res.ipv6.is_some() {
                        map.ipv6 = res.ipv6;
                    }
                }
            }
        }
        map
    }

    /// Returns `true` when the server appears to be behind NAT (`OnlineServer.natted()`: no
    /// reflexive mapping or any reflexive address not owned by a local interface).
    ///
    /// The host's own addresses are the game socket's bound address and the local address the
    /// system routes to the STUN server from (a socket bound to every interface names none).
    pub fn natted(&self) -> bool {
        let hosts = self.host_addresses();
        let reflexive = self
            .reflexive
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut mapped = Vec::new();
        if let Some(v4) = reflexive.ipv4 {
            mapped.push(v4);
        }
        if let Some(v6) = reflexive.ipv6 {
            mapped.push(v6);
        }
        mapped.is_empty() || mapped.iter().any(|entry| !hosts.contains(&entry.address))
    }

    // This computer's own addresses: the game socket's bound address and the local addresses
    // the system sends from towards the STUN server.
    fn host_addresses(&self) -> HashSet<String> {
        let mut hosts: HashSet<String> = self
            .udp
            .as_ref()
            .and_then(|u| {
                u.lock()
                    .ok()
                    .map(|g| g.candidates().into_iter().map(|c| c.address).collect())
            })
            .unwrap_or_default();
        if let Ok(routes) = self.route_addresses.lock() {
            hosts.extend(routes.iter().cloned());
        }
        hosts
    }

    /// Pause or resume advertising the configured tunnel without changing the listing.
    pub fn set_tunnel_offers(&self, enabled: bool) -> Result<(), String> {
        if self.config.relay_policy != "external" {
            return Err("Tunnel offers require external relay policy".into());
        }
        self.tunnel_offers.store(enabled, Ordering::Release);
        Ok(())
    }

    /// What this server knows about how players reach it, for the operator's status: see
    /// [`reachability_json`].
    pub fn reachability(&self) -> Value {
        let reflexive = self.reflexive.lock().map(|g| g.clone()).unwrap_or_default();
        let mut status = reachability_json(
            &self.config.relay_policy,
            self.listed.load(Ordering::Relaxed),
            &reflexive,
            &self.host_addresses(),
        );
        if self.config.relay_policy == "external" {
            status["tunnelSessionLimit"] = self.config.tunnel_limit().into();
            status["tunnelOffersEnabled"] = self.tunnel_offers.load(Ordering::Acquire).into();
            if let Some(udp) = self.udp.as_ref().and_then(|port| port.lock().ok()) {
                status["tunnelSessions"] = udp.tunnel_sessions().into();
                status["turnSessions"] = udp.peers.values().filter(|p| p.peer.path.kind == "relay").count().into();
            }
        }
        status["globalBans"] = if self.config.honor_global_bans {
            self.bans.lock().map(|cache| cache.health()).unwrap_or_else(|_| serde_json::json!({"valid":false,"error":"cache"}))
        } else { serde_json::json!({"enabled":false}) };
        status["networkBans"] = self.network_bans.as_ref().map(|cache| {
            cache.lock().map(|b| b.health()).unwrap_or_else(|_| serde_json::json!({"valid":false,"error":"cache"}))
        }).unwrap_or_else(|| serde_json::json!({"enabled":false}));
        status["moderation"] = serde_json::json!(self.config.moderation);
        let drops = self.master.signal_drops.load(Ordering::Relaxed);
        if drops != 0 { status["signalQueueRefused"] = Value::from(drops); }
        status
    }

    /// Assembles up to 8 direct (`host` + `srflx`) UDP candidates to answer a client's offer
    /// (`OnlineServer.candidates(clientCandidates)`).
    pub fn candidates(&self, client_candidates: &[CandidateEntry]) -> Vec<CandidateEntry> {
        if self.config.listed_policy() == "always" {
            return Vec::new();
        }
        let Some(udp_arc) = self.udp.as_ref() else {
            return Vec::new();
        };
        let host_candidates = udp_arc
            .lock()
            .map(|g| g.candidates())
            .unwrap_or_default();
        // Step 1: Publicly routable `host` candidates.
        let mut list: Vec<CandidateEntry> = host_candidates
            .iter()
            .filter(|c| public_address(&c.address))
            .map(|c| CandidateEntry {
                address: c.address.clone(),
                port: c.port,
                kind: Some("host".to_string()),
            })
            .collect();

        // Step 2: STUN `srflx` reflexive mappings not already present in `list`.
        let reflexive = self
            .reflexive
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        for entry in [reflexive.ipv4, reflexive.ipv6].into_iter().flatten() {
            if !list
                .iter()
                .any(|c| c.address == entry.address && c.port == entry.port)
            {
                list.push(CandidateEntry {
                    address: entry.address,
                    port: entry.port,
                    kind: Some("srflx".to_string()),
                });
            }
        }

        // Step 3: Private LAN `host` candidates only if the client shares our reflexive public IP.
        let mut mapped_addrs = HashSet::new();
        if let Ok(guard) = self.reflexive.lock() {
            if let Some(ref v4) = guard.ipv4 {
                mapped_addrs.insert(v4.address.clone());
            }
            if let Some(ref v6) = guard.ipv6 {
                mapped_addrs.insert(v6.address.clone());
            }
        }
        if client_candidates
            .iter()
            .any(|c| mapped_addrs.contains(&c.address))
        {
            for candidate in &host_candidates {
                if !public_address(&candidate.address) {
                    list.push(CandidateEntry {
                        address: candidate.address.clone(),
                        port: candidate.port,
                        kind: Some("host".to_string()),
                    });
                }
            }
        }
        list.truncate(8);
        list
    }

    /// Processes an incoming WebSocket signaling message from a player (`async signal(m)`).
    pub fn handle_signal(&self, m: &SignalEnvelope) {
        if !is_hex_64(&m.from) {
            return;
        }
        let refusal = if (self.is_banned)(&m.from) {
            Some(bfe_online::rendezvous::Refusal::Local)
        } else { self.access().refusal(&m.from, false, crate::bans::now()) };
        let Ok(signal) = serde_json::from_str::<Value>(&m.payload) else {
            return;
        };

        // Handle map-rotation readiness probe (`m.type === "matchProbe"`).
        if m.msg_type == "matchProbe" || signal.get("matchProbe").is_some() {
            if refusal.is_some() { return; }
            if let Some(obj) = signal.as_object() {
                if m.msg_type == "matchProbe"
                    && obj.get("type").and_then(|v| v.as_str()) == Some("matchProbe")
                    && obj.len() == 3
                {
                    if let (Some(probe), Some(nonce)) = (
                        obj.get("matchProbe").and_then(|v| v.as_str()),
                        obj.get("nonce").and_then(|v| v.as_str()),
                    ) {
                        if is_hex_32(probe)
                            && is_hex_32(nonce)
                            && Some(probe) == query_param(&self.battle_query(), "match").as_deref()
                        {
                            let _ = self.master.signal(
                                &m.from,
                                &serde_json::json!({
                                    "type": "matchReady",
                                    "matchReady": probe,
                                    "nonce": nonce,
                                }),
                            );
                        }
                    }
                }
            }
            return;
        }

        // Only `offer` signals with `udp: 1` and a 32-hex `nonce` proceed to candidate exchange.
        if m.msg_type != "offer" {
            return;
        }
        // Browser pings use a separate offer shape. They cannot create a
        // gameplay allocation or consume the player's join quota.
        if signal["latency"] == 3 {
            if refusal.is_some() || self.config.relay_policy != "never" { return; }
            let Some(nonce) = signal["nonce"].as_str().filter(|n| is_hex_32(n)) else { return };
            let Ok(mut clients) = parse_candidates(&signal["candidates"]) else { return };
            if clients.len() > 2 { return; }
            clients.retain(|c| public_address(&c.address));
            let Some(port) = &self.udp else { return };
            {
                let Ok(mut udp) = port.lock() else { return };
                if !udp.lobby.direct_request(&m.from, Instant::now()) { return; }
                udp.punch(&clients);
            }
            // No battle information, LAN candidates or player relay.
            let _ = self.master.signal(&m.from, &serde_json::json!({
                "type":"answer", "udp":1, "nonce":nonce, "candidates":self.candidates(&[]),
            }));
            return;
        }
        if signal.get("latency").is_some() {
            let Some(source) = crate::lobby_ping::BrowserSource::parse(&signal) else { return };
            if refusal.is_some() || self.config.relay_policy == "never" { return; }
            let Some(nonce) = signal.get("nonce").and_then(Value::as_str).filter(|n| is_hex_32(n)) else { return };
            let Some(port) = &self.udp else { return };
            // Browsing must never disclose an unlisted host address: an automatic server
            // that players join directly is measured through the relay as well.
            let now = Instant::now();
            let Ok(mut udp) = port.lock() else { return };
            let tunnel = self.config.external_endpoint.filter(|_| {
                self.tunnel_offers.load(Ordering::Acquire) && udp.tunnel_available(&m.from)
            });
            let endpoint = tunnel.map(SocketAddr::V4);
            if endpoint.is_none() && source.ip().is_none() { return; }
            if udp.browser_request(&self.master, &m.from, nonce, source, endpoint, now) {
                crate::lobby_ping::allocate(self.master.clone(), self.id.clone(), port.clone(), now);
            }
            return;
        }
        if signal.get("udp").and_then(|v| v.as_u64()) != Some(1) {
            return;
        }
        let Some(nonce) = signal.get("nonce").and_then(|v| v.as_str()) else {
            return;
        };
        if !is_hex_32(nonce) {
            return;
        }

        // Enforce offer rate limits (`this.offers`):
        // evict entries older than 10s, cap active peers to `maxPlayers * 2`, and require >= 1s between offers per peer.
        let now = Instant::now();
        let max_offers = (self.config.max_players.unwrap_or(64)) * 2;
        if let Ok(mut offers) = self.offers.lock() {
            offers.retain(|_, at| now.duration_since(*at) <= Duration::from_secs(10));
            if offers.len() >= max_offers {
                return;
            }
            if let Some(prev) = offers.get(&m.from) {
                if now.duration_since(*prev) < Duration::from_secs(1) {
                    return;
                }
            }
            offers.insert(m.from.clone(), now);
        }

        if let Some(reason) = refusal {
            let _ = self.master.signal(&m.from, &serde_json::json!({
                "type":"reject", "udp":1, "nonce":nonce, "reason":reason,
            }));
            return;
        }
        let Some(candidates_val) = signal.get("candidates") else {
            return;
        };
        let Ok(client_candidates) = parse_candidates(candidates_val) else {
            return;
        };

        let policy = self.config.listed_policy();
        let external = self.config.relay_policy == "external";
        if policy != "always" || external {
            // A full or paused tunnel still answers with the match and an empty candidate
            // list. The stock client can load while it waits for TURN.
            let answer_candidates = if external {
                self.config.external_endpoint.filter(|_| {
                    self.tunnel_offers.load(Ordering::Acquire)
                        && self.udp.as_ref().and_then(|u| u.lock().ok()).is_some_and(|u| u.tunnel_available(&m.from))
                }).into_iter().map(|endpoint| CandidateEntry {
                    address: endpoint.ip().to_string(),
                    port: endpoint.port(),
                    kind: Some("relay".into()),
                }).collect()
            } else {
                self.candidates(&client_candidates)
            };
            let _ = self.master.signal(
                &m.from,
                &self.with_battle(serde_json::json!({
                    "type": "answer",
                    "udp": 1,
                    "nonce": nonce,
                    "candidates": answer_candidates,
                })),
            );
        }
        if policy != "always" {
            if let Some(udp_arc) = self.udp.as_ref() {
                let public_only: Vec<CandidateEntry> = client_candidates
                    .iter()
                    .filter(|c| public_address(&c.address))
                    .cloned()
                    .collect();
                if let Ok(mut udp) = udp_arc.lock() {
                    udp.punch(&public_only);
                }
            }
        }

        // A relay follows when this server needs one: always, or behind NAT under "auto".
        self.sweep(RELAY_UNUSED);
        if policy == "always" || (policy == "auto" && self.natted()) {
            if let Err(error) = self.relay_for(&m.from, &client_candidates, nonce) {
                eprintln!("Online relay: {error}");
            }
        }
    }

    /// Most relay allocations at once (`relayLimit()`).
    pub fn relay_limit(&self) -> usize {
        self.config.max_players.unwrap_or(64) + 8
    }

    /// Relay allocations held now.
    pub fn relay_count(&self) -> usize {
        self.relays.lock().map(|r| r.len()).unwrap_or(0)
    }

    /// A TURN allocation for one player, permitted for that player's public addresses only, with
    /// short-lived per-pair credentials from the master (`relayFor`).
    /// The relayed candidate is signalled when the allocation is ready ([`Self::pump_relays`]);
    /// a player who offers again gets the same allocation, answered with the new nonce.
    fn relay_for(&self, peer: &str, client: &[CandidateEntry], nonce: &str) -> Result<(), String> {
        let udp_arc = self.udp.as_ref().ok_or("no game port")?;
        let permit: Vec<IpAddr> = client
            .iter()
            .filter(|c| public_address(&c.address))
            .filter_map(|c| c.address.split('%').next()?.parse().ok())
            .collect();
        {
            let mut relays = self.relays.lock().map_err(|_| "lock poisoned")?;
            if let Some(entry) = relays.get_mut(peer) {
                entry.nonce = nonce.to_string();
                let relayed = entry.relayed;
                drop(relays);
                if let Ok(mut udp) = udp_arc.lock() {
                    udp.permit_relay(peer, &permit);
                }
                if let Some(relayed) = relayed {
                    self.signal_relay(peer, nonce, relayed);
                }
                return Ok(());
            }
            if relays.len() >= self.relay_limit() {
                return Err("limit reached".to_string());
            }
        }
        let servers = self.master.credentials(&self.id, Some(peer))?;
        let server = servers
            .iter()
            .find(|s| s.relay_type == "TurnUdp")
            .ok_or("no UDP relay offered")?;
        let address = resolve_relay(&server.hostname, server.port)?;
        udp_arc
            .lock()
            .map_err(|_| "lock poisoned")?
            .open_relay(peer, address, &server.username, &server.password, &permit)?;
        self.relays.lock().map_err(|_| "lock poisoned")?.insert(
            peer.to_string(),
            RelayEntry {
                used: Instant::now(),
                nonce: nonce.to_string(),
                relayed: None,
            },
        );
        Ok(())
    }

    /// Signals ready relays to their players and forgets failed ones.
    pub fn pump_relays(&self) {
        let Some(udp_arc) = self.udp.as_ref() else {
            return;
        };
        let events = match udp_arc.lock() {
            Ok(mut udp) => {
                udp.browser_ready(&self.master, Instant::now());
                udp.relay_events()
            }
            Err(_) => return,
        };
        for event in events {
            match event {
                RelayEvent::Ready { peer_id, relayed } => {
                    let nonce = self.relays.lock().ok().and_then(|mut relays| {
                        let entry = relays.get_mut(&peer_id)?;
                        entry.relayed = Some(relayed);
                        Some(entry.nonce.clone())
                    });
                    if let Some(nonce) = nonce {
                        eprintln!("Online relay: {relayed} allocated for player {}", short(&peer_id));
                        self.signal_relay(&peer_id, &nonce, relayed);
                    }
                }
                RelayEvent::Failed { peer_id, reason } => {
                    eprintln!("Online relay: player {}: {reason}", short(&peer_id));
                    if let Ok(mut relays) = self.relays.lock() {
                        relays.remove(&peer_id);
                    }
                }
            }
        }
    }

    /// The relayed candidate: an answer of its own under "always", a later candidate otherwise.
    fn signal_relay(&self, peer: &str, nonce: &str, relayed: SocketAddr) {
        let kind = if self.config.relay_policy == "always" { "answer" } else { "candidate" };
        let answer = self.with_battle(serde_json::json!({
            "type": kind, "udp": 1, "nonce": nonce,
            "candidates": [{
                "address": relayed.ip().to_string(), "port": relayed.port(), "kind": "relay",
            }],
        }));
        let _ = self.master.signal(peer, &answer);
    }

    /// Adds to an answer the battle this server runs ("battle") and, while the next one is
    /// announced (the end table), that one ("next"). A player joining from the list learns the
    /// battle from the server itself: the master's listing lags a battle change by a minute or
    /// more, and names no battle at all for some.
    fn with_battle(&self, mut answer: Value) -> Value {
        let next = self
            .udp
            .as_ref()
            .and_then(|u| u.lock().ok())
            .and_then(|u| u.pending_match.as_ref().map(|(query, ..)| query.clone()));
        if let Some(fields) = answer.as_object_mut() {
            fields.insert("battle".to_string(), Value::String(self.battle_query()));
            if let Some(next) = next {
                fields.insert("next".to_string(), Value::String(next));
            }
        }
        answer
    }

    /// Marks the relay allocations of the players now playing as in use, just before a battle
    /// change closes their sessions, so the allocations outlast the gap until they rejoin.
    pub fn hold_relays(&self) {
        self.sweep(RELAY_UNUSED);
    }

    /// Releases relay allocations of players not playing after `max_age` (`sweep`).
    pub fn sweep(&self, max_age: Duration) {
        let Some(udp_arc) = self.udp.as_ref() else {
            return;
        };
        let Ok(mut relays) = self.relays.lock() else {
            return;
        };
        if relays.is_empty() {
            return;
        }
        let Ok(mut udp) = udp_arc.lock() else {
            return;
        };
        let playing: HashSet<String> = udp.players().into_iter().collect();
        relays.retain(|id, entry| {
            if playing.contains(id) {
                entry.used = Instant::now();
            }
            let keep = entry.used.elapsed() <= max_age;
            if !keep {
                eprintln!("Online relay: released for player {} (not playing)", short(id));
                udp.close_relay(id);
            }
            keep
        });
    }

    /// Releases every relay allocation (the server is shutting down). A battle change does not
    /// come here: the registration carries on, and with it the allocations of its players.
    fn close_relays(&self) {
        let Ok(mut relays) = self.relays.lock() else {
            return;
        };
        if let Some(Ok(mut udp)) = self.udp.as_ref().map(|u| u.lock()) {
            udp.close_relay(crate::lobby_ping::LOBBY);
            for id in relays.keys() {
                udp.close_relay(id);
            }
        }
        relays.clear();
    }

    /// Registers the server with the master (`POST /v1/servers`), connects the `/v1/signal`
    /// WebSocket, runs initial STUN discovery, and spawns the periodic maintenance loop
    /// (`async start()`: 20 s heartbeats, 120 s global ban refresh + kick,
    /// 60 s STUN re-discovery, and 3 s reconnect backoff).
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        // A still-valid signed cache can admit players while the directory
        // is slow to answer the first refresh after a restart.
        let cached = self.access();
        let now = crate::bans::now();
        if (!self.config.honor_global_bans || cached.global.as_ref().is_some_and(|s| s.valid(now)))
            && (self.network_bans.is_none() || cached.member(now)) {
            self.install_access()?;
        }
        if self.refresh_bans().is_err() {
            eprintln!("Online admission refresh failed. Check globalBans and networkBans in operator status.");
        }
        let (events_tx, events_rx): (SyncSender<MasterEvent>, Receiver<MasterEvent>) = mpsc::sync_channel(64);
        let mut connected = self.register(&events_tx).is_ok();
        if !connected { eprintln!("Directory registration failed. Retrying in the background."); }
        self.discover();

        self.stop.store(false, Ordering::SeqCst);
        let server = Arc::clone(self);
        let stop = Arc::clone(&self.stop);
        let handle = thread::Builder::new()
            .name("bfe-online-loop".to_string())
            .spawn(move || {
                let mut last_beat = Instant::now();
                let mut reconnect = last_beat + Duration::from_secs(3);
                let mut last_ban = Instant::now();
                let mut last_maint = Instant::now();
                // Until a reflexive address is known, discovery is retried after 5, 10, 20 and
                // 40 s, then with the minute's maintenance.
                let mut retry = Duration::from_secs(5);
                while !stop.load(Ordering::Relaxed) {
                    match events_rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(MasterEvent::Signal(sig)) => {
                            server.handle_signal(&sig);
                        }
                        Ok(MasterEvent::Disconnected) => {
                            connected = false;
                            server.listed.store(false, Ordering::Relaxed);
                            reconnect = Instant::now() + Duration::from_secs(3);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    server.pump_relays();

                    // 20-second directory heartbeat (`setInterval(..., 20000)`).
                    let now = Instant::now();
                    // Never block the ban refresh timer in a reconnect loop.
                    if !connected && now >= reconnect {
                        connected = server.register(&events_tx).is_ok();
                        reconnect = Instant::now() + Duration::from_secs(3);
                        last_beat = now;
                    }
                    if connected && now.duration_since(last_beat) >= Duration::from_secs(20) {
                        last_beat = now;
                        let beat = server.beat();
                        server.listed.store(beat.is_ok(), Ordering::Relaxed);
                    }
                    // Only fall back to synchronous refresh if the dedicated worker failed (`setInterval(..., 120000)`).
                    if now.duration_since(last_ban) >= Duration::from_secs(120) {
                        last_ban = now;
                        let covered = server.moderation_worker.lock().ok()
                            .is_some_and(|handle| handle.as_ref().is_some_and(|h| !h.is_finished()));
                        if !covered { let _ = server.refresh_bans(); }
                    }
                    // 60-second STUN reflexive mapping refresh (`setInterval(..., 60000)`).
                    if now.duration_since(last_maint) >= Duration::from_secs(60) {
                        last_maint = now;
                        server.discover();
                        server.sweep(RELAY_UNUSED);
                    } else if retry <= Duration::from_secs(40)
                        && now.duration_since(last_maint) >= retry
                        && server.config.listed_policy() != "always"
                        && !server.discovered()
                    {
                        retry *= 2;
                        server.discover();
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        if let Ok(mut guard) = self.worker.lock() {
            *guard = Some(handle);
        }
        if self.config.honor_global_bans || self.network_bans.is_some() {
            let server = Arc::clone(self);
            match thread::Builder::new().name("bfe-moderation".into()).spawn(move || server.moderate()) {
                Ok(handle) => *self.moderation_worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle),
                Err(_) => eprintln!("Moderation worker unavailable. The directory loop will refresh bans. Reports stay queued."),
            }
        }
        Ok(())
    }

    fn register(&self, events: &SyncSender<MasterEvent>) -> Result<(), String> {
        let reply = self.master.request("/v1/servers", "POST", Some(&self.listing()), 0).map_err(|e| e.message)?;
        self.send_logo_if_wanted(&reply);
        self.learn_master_stun();
        self.master.connect(events.clone())?;
        self.listed.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The next battle starts on the same game port: the listing and the match probe answer
    /// describe it from now on, and the listing is refreshed at once. The registration, the
    /// signalling connection and the relay allocations stay as they are.
    pub fn next_battle(
        &self,
        query: String,
        content: String,
        rotation: Vec<String>,
        browser: Arc<dyn Fn() -> BrowserInfo + Send + Sync>,
    ) {
        if let Ok(mut battle) = self.battle.write() {
            *battle = Some(NextBattle { query, content, rotation, browser });
        }
        let _ = self.beat();
    }

    /// The query of the battle being played.
    fn battle_query(&self) -> String {
        match self.battle.read().ok().as_deref().and_then(Option::as_ref) {
            Some(b) => b.query.clone(),
            None => self.query.clone(),
        }
    }

    // HTTP refreshes and clip delivery must not delay TURN maintenance,
    // signalling or the game loop. Refresh has priority over pending reports.
    fn moderate(&self) {
        let mut db = None;
        let mut warned = false;
        let mut until = Instant::now() + Duration::from_secs(120);
        while !self.stop.load(Ordering::Acquire) {
            if Instant::now() >= until {
                until = Instant::now() + Duration::from_secs(120);
                let _ = self.refresh_bans();
                if self.stop.load(Ordering::Acquire) { break; }
            }
            let at = crate::bans::now();
            if let Some(dest) = self.access().sharing(at) {
                // Never hold a game or database lock during a network request.
                if db.is_none() { db = crate::delivery::open(&self.delivery_store).ok(); }
                let ok = db.as_ref().is_some_and(|db| crate::delivery::send_one(
                    db, dest, &self.identity, &self.master, at.as_secs().try_into().unwrap_or(u32::MAX),
                ).is_ok());
                if !ok && !warned { eprintln!("Report sender cannot update the local queue. Check operator storage."); }
                warned = !ok;
                if !ok { db = None; }
            }
            let remaining = until.saturating_duration_since(Instant::now());
            thread::park_timeout(if self.config.moderation.share_reports {
                remaining.min(Duration::from_secs(4))
            } else { remaining });
        }
    }

    /// Unregisters the server (`DELETE /v1/servers/:id`) and stops the signaling thread
    /// (`async close()`).
    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.master.close();
        let moderation = self.moderation_worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = moderation {
            handle.thread().unpark();
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
        self.close_relays();
        let route = format!("/v1/servers/{}", self.id);
        let _ = self.master.request(&route, "DELETE", None, 0);
    }
}

impl Drop for OnlineServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.master.close();
    }
}

/// The first characters of a player identity, for the log.
fn short(id: &str) -> &str {
    id.get(..12).unwrap_or(id)
}

/// The local address the system would send from to reach `target` (no packet is sent).
fn route_address(target: SocketAddr) -> Option<String> {
    let any = if target.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let socket = std::net::UdpSocket::bind(any).ok()?;
    socket.connect(target).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then(|| ip.to_string())
}

/// The relay server's address, IPv4 first.
pub(crate) fn resolve_relay(host: &str, port: u16) -> Result<SocketAddr, String> {
    let addresses: Vec<SocketAddr> = bfe_transport::resolve::host(host, port, Instant::now() + Duration::from_secs(3))
        .map_err(|e| format!("relay address {host}: {e}"))?
        .collect();
    addresses
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addresses.first())
        .copied()
        .ok_or_else(|| format!("relay address {host}: not found"))
}

/// Validates a 32-character lowercase hex nonce or match probe token (`/^[a-f0-9]{32}$/`).
fn is_hex_32(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Extracts a parameter from a `?k=v&...` query string (`new URLSearchParams(this.query).get(name)`).
fn query_param(query: &str, name: &str) -> Option<String> {
    let trimmed = query.trim_start_matches('?');
    for pair in trimmed.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == name {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// The operator status's `network` object: the relay policy, whether the directory has the
/// listing, and for IPv4 and IPv6 the public address and port the relay service's address check
/// (STUN, sent from the game port) saw, with `own` when that address is one of this computer's
/// (players can reach the port directly unless a firewall stops them) and not a router's in
/// front of it (players then come through the relay unless the router forwards the port). A
/// family the check did not answer for is `null`.
pub fn reachability_json(policy: &str, listed: bool, reflexive: &ReflexiveMap, hosts: &HashSet<String>) -> Value {
    let family = |entry: &Option<CandidateEntry>| match entry {
        Some(e) => serde_json::json!({ "address": e.address, "port": e.port, "own": hosts.contains(&e.address) }),
        None => Value::Null,
    };
    serde_json::json!({
        "relayPolicy": policy,
        "listed": listed,
        "ipv4": family(&reflexive.ipv4),
        "ipv6": family(&reflexive.ipv6),
    })
}

/// Whether a logo upload may start at `now`, given the last one (when, and whether refused): at
/// least a minute after any upload, ten minutes after a refusal, so a directory that keeps asking
/// (or answers slowly) never has the server sending in a loop.
pub fn logo_upload_due(last: Option<(Instant, bool)>, now: Instant) -> bool {
    last.is_none_or(|(at, refused)| now.saturating_duration_since(at) >= Duration::from_secs(if refused { 600 } else { 60 }))
}

/// Text from the directory as the log shows it: no control or direction characters (no terminal
/// escapes, no false lines) and at most 200 characters.
pub fn logged_text(text: &str) -> String {
    bfe_online::text::display_text(text, 200)
}


/// The server's name as the directory lists it: at most 80 UTF-16 units (the directory's count;
/// most emoji are two), cut at a whole character. A longer name was refused there and the server
/// went unlisted.
pub fn listed_name(name: &str) -> String {
    let mut units = 0;
    name.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 80
        })
        .collect()
}

#[cfg(test)]
mod reachability_tests {
    use super::*;

    fn entry(address: &str, port: u16) -> Option<CandidateEntry> {
        Some(CandidateEntry { address: address.into(), port, kind: Some("srflx".into()) })
    }

    #[test]
    fn external_offers_only_tunnel_then_turn_and_never_server_addresses() {
        let config = ServerConfig::from_json_value(&serde_json::json!({
            "relayPolicy":"external","externalEndpoint":"1.1.1.1:31143",
            "bind":"127.0.0.1","password":"local-test","discovery":false,
            "master":"http://127.0.0.1:1","onlineNoticeAccepted":true,"maxPlayersPerAddress":1
        })).unwrap();
        let dir = std::env::temp_dir().join(format!("bfe-external-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let udp = UdpGameServer::bind(
            0, Some("127.0.0.1"), bfe_transport::crypto::Identity::from_seed([42;32]),
            12, 1, 100_000, "content".into(), "fingerprint".into(),
        ).unwrap();
        let addr = format!("127.0.0.1:{}", udp.port());
        let id = bfe_transport::crypto::Identity::from_seed([42;32]).id;
        let server = OnlineServer::new(
            config, &dir, &crate::network_contract::NetworkContract::current().to_json(),
            "?map=nab2".into(), Some(Arc::new(Mutex::new(udp))),
            Arc::new(BrowserInfo::default), Arc::new(|_| false),
        ).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        server.reflexive.lock().unwrap().ipv4 = entry("192.0.2.1",18451);
        assert_eq!(server.listing()["endpoints"], serde_json::json!([]));
        assert_eq!(server.listing()["relayPolicy"], "always");
        assert!(!server.listing().to_string().contains("1.1.1.1"));
        assert_eq!(server.reachability()["relayPolicy"], "external");
        assert_eq!(server.reachability()["tunnelSessionLimit"], 1);
        assert!(server.candidates(&[]).is_empty());
        let signals = server.master.capture_signals();
        let peer = "d".repeat(64);
        let nonce = "1".repeat(32);
        server.relays.lock().unwrap().insert(peer.clone(), RelayEntry {
            used:Instant::now(), nonce:String::new(), relayed:Some("192.0.2.2:40000".parse().unwrap()),
        });
        let offer = SignalEnvelope {
            from:peer.clone(), msg_type:"offer".into(),
            payload:serde_json::json!({"udp":1,"nonce":nonce,"candidates":[
                {"address":"192.0.2.55","port":9999,"kind":"host"}
            ]}).to_string(),
        };
        // Lobby pings never disclose a direct address or take a join slot.
        let ping = SignalEnvelope { from: peer.clone(), msg_type:"offer".into(),
            payload:serde_json::json!({"latency":1,"nonce":nonce,"ip":null}).to_string() };
        server.set_tunnel_offers(false).unwrap();
        server.handle_signal(&ping);
        assert!(signals.try_recv().is_err());
        server.set_tunnel_offers(true).unwrap();
        server.handle_signal(&ping);
        let wire: Value = serde_json::from_str(&signals.try_recv().unwrap()).unwrap();
        let ticket: Value = serde_json::from_str(wire["payload"].as_str().unwrap()).unwrap();
        assert_eq!(ticket["endpoint"], "1.1.1.1:31143");
        assert_eq!(ticket["nonce"], nonce);
        let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        probe.set_nonblocking(true).unwrap();
        probe.send_to(ticket["query"].as_str().unwrap().as_bytes(), &addr).unwrap();
        let mut buf = [0;64];
        // The test drives both ends. Keep polling for the one query while waiting for its reply.
        let sent = Instant::now();
        let len = loop {
            server.udp.as_ref().unwrap().lock().unwrap().poll(|_| false);
            match probe.recv_from(&mut buf) {
                Ok((len, _)) => break len,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && sent.elapsed() < Duration::from_secs(1) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("lobby ping reply: {e}"),
            }
        };
        assert_eq!(&buf[..len], ticket["reply"].as_str().unwrap().as_bytes());
        assert!(server.offers.lock().unwrap().is_empty());
        assert_eq!(server.reachability()["tunnelSessions"], 0);
        server.handle_signal(&offer);
        for (kind, addr) in [("answer","1.1.1.1:31143"),("candidate","192.0.2.2:40000")] {
            let wire: Value = serde_json::from_str(&signals.try_recv().unwrap()).unwrap();
            assert_eq!(wire["to"], peer);
            assert_eq!(wire["type"], kind);
            let payload: Value = serde_json::from_str(wire["payload"].as_str().unwrap()).unwrap();
            let endpoint: SocketAddr = addr.parse().unwrap();
            assert_eq!(payload,serde_json::json!({"type":kind,"udp":1,"battle":"?map=nab2",
                "nonce":nonce,"candidates":[{"address":endpoint.ip().to_string(),
                "port":endpoint.port(),"kind":"relay"}]}));
            let envelope = serde_json::json!({"from":server.id,"type":kind,"payload":wire["payload"]});
            let paths = bfe_online::rendezvous::parse_answer(
                &envelope.to_string(), &server.id, std::slice::from_ref(&nonce)
            ).unwrap();
            assert_eq!(paths, [endpoint]);
        }
        assert!(signals.try_recv().is_err());

        // Pausing directs new offers to TURN even with an empty tunnel.
        // Resuming restores the exact provider endpoint without a relist.
        for enabled in [false, true] {
            server.set_tunnel_offers(enabled).unwrap();
            assert_eq!(server.reachability()["tunnelOffersEnabled"], enabled);
            assert_eq!(server.reachability()["tunnelSessions"], 0);
            server.offers.lock().unwrap().clear();
            server.handle_signal(&offer);
            for (kind, expected) in [("answer", enabled.then_some("1.1.1.1")), ("candidate", Some("192.0.2.2"))] {
                let wire: Value = serde_json::from_str(&signals.try_recv().unwrap()).unwrap();
                assert_eq!(wire["type"], kind);
                let payload: Value = serde_json::from_str(wire["payload"].as_str().unwrap()).unwrap();
                let candidates = payload["candidates"].as_array().unwrap();
                assert_eq!(candidates.len(), usize::from(expected.is_some()));
                assert_eq!(candidates.first().and_then(|c| c["address"].as_str()), expected);
            }
            assert!(signals.try_recv().is_err());
        }

        // An existing player fills the tunnel. Another identity should get
        // battle metadata followed by just the already allocated TURN path.
        use bfe_transport::layout::network_contract as net;
        let hello = serde_json::json!({"protocol":net::PROTOCOL, "profile":net::PROFILE,
            "simulation":net::SIMULATION, "content":"fingerprint"}).to_string();
        let mut client = bfe_transport::endpoint::Endpoint::connect(
            &addr, bfe_transport::crypto::Identity::from_seed([5;32]), id, hello.as_bytes(),
        ).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.ready() {
            assert!(Instant::now() < deadline);
            client.pump(&mut |_, _, _, _| {}).unwrap();
            server.udp.as_ref().unwrap().lock().unwrap().poll(|_| false);
            std::thread::sleep(Duration::from_millis(1));
        }
        server.set_tunnel_offers(false).unwrap();
        assert_eq!(server.reachability()["tunnelSessions"], 1);
        assert_eq!(server.reachability()["turnSessions"], 0);
        server.set_tunnel_offers(true).unwrap();
        server.offers.lock().unwrap().clear();
        server.handle_signal(&offer);
        for expected in [vec![], vec!["192.0.2.2:40000".parse::<SocketAddr>().unwrap()]] {
            let wire: Value = serde_json::from_str(&signals.try_recv().unwrap()).unwrap();
            let envelope = serde_json::json!({"from":server.id,"type":wire["type"],"payload":wire["payload"]});
            let paths = bfe_online::rendezvous::parse_answer(
                &envelope.to_string(), &server.id, std::slice::from_ref(&nonce)
            ).unwrap();
            assert_eq!(paths, expected);
        }
        assert!(signals.try_recv().is_err());
    }

    #[test]
    fn logo_uploads_never_loop_whatever_the_directory_answers() {
        let start = Instant::now();
        assert!(logo_upload_due(None, start));
        // Taken, then asked again at once (a directory that keeps saying logoWanted): wait a minute.
        assert!(!logo_upload_due(Some((start, false)), start + Duration::from_secs(20)));
        assert!(logo_upload_due(Some((start, false)), start + Duration::from_secs(60)));
        // Refused: ten minutes.
        assert!(!logo_upload_due(Some((start, true)), start + Duration::from_secs(300)));
        assert!(logo_upload_due(Some((start, true)), start + Duration::from_secs(600)));
    }

    #[test]
    fn the_directory_s_words_are_logged_without_escapes_and_cut_short() {
        let hostile = format!("\u{1b}]0;owned\u{7}\u{1b}[2J\nFAKE: server stopped\r{}", "x".repeat(5000));
        let logged = logged_text(&hostile);
        assert!(!logged.chars().any(|c| c.is_control()), "{logged:?}");
        assert!(logged.chars().count() <= 200);
        assert!(!logged_text("evil\u{202e}txt").contains('\u{202e}'));
    }

    #[test]
    fn a_long_name_is_listed_cut_to_what_the_directory_takes() {
        assert_eq!(listed_name("Short"), "Short");
        assert_eq!(listed_name(&"n".repeat(81)), "n".repeat(80));
        assert_eq!(listed_name(&"\u{6226}".repeat(81)).chars().count(), 80);
        assert_eq!(listed_name(&"\u{1F680}".repeat(41)).chars().count(), 40, "two units each");
    }

    #[test]
    fn the_status_says_which_public_addresses_belong_to_this_computer() {
        let reflexive = ReflexiveMap { ipv4: entry("198.51.100.4", 40211), ipv6: entry("2001:db8::7", 18461) };
        let hosts: HashSet<String> = ["203.0.113.9".to_string(), "2001:db8::7".to_string()].into_iter().collect();
        let status = reachability_json("auto", true, &reflexive, &hosts);
        assert_eq!(status["relayPolicy"], "auto");
        assert_eq!(status["listed"], true);
        assert_eq!(status["ipv4"]["address"], "198.51.100.4");
        assert_eq!(status["ipv4"]["port"], 40211);
        assert_eq!(status["ipv4"]["own"], false, "behind a router: the public IPv4 address is not this computer's");
        assert_eq!(status["ipv6"]["own"], true, "the IPv6 address is this computer's own");
    }

    #[test]
    fn a_family_the_check_did_not_answer_for_is_null() {
        let status = reachability_json("never", false, &ReflexiveMap::default(), &HashSet::new());
        assert!(status["ipv4"].is_null() && status["ipv6"].is_null());
        assert_eq!(status["listed"], false);
        assert_eq!(status["relayPolicy"], "never");
    }
}
