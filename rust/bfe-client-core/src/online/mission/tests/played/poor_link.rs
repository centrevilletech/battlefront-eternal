//! Plays one scripted soldier on our own server through a simulated bad connection. The link delays, drops and
//! reorders packets by a fixed plan. Each run compares the player's own prediction with the server's world tick by tick,
//! prints what it counted and checks it against limits.
use super::*;
use bfe_transport::{connection::{Connection, Sink}, crypto::Aead, handshake::Keys};
use std::{collections::BTreeMap, net::SocketAddr};

const TICK_MS: f64 = 1000. / 60.;
/// The delay each way in ticks: 75 ms.
const WAY: f64 = 4.5;
/// How far a jittered packet comes early or late, in ticks: 15 ms.
const JITTER: f64 = 0.9;
/// A lossy link loses one packet in this many, in each direction.
const LOST_IN: u32 = 40;
/// How much longer a shuffled state packet may be held, in ticks: up to three publications.
const HELD: [f64; 4] = [0., 3., 6., 9.];
/// Silences of two seconds, by tick of play.
const SILENCE: u32 = 120;
const SILENCES: [u32; 3] = [1200, 1500, 2560];
/// The length of a silence in the runs where the connection itself measures the round trip: a second and a half.
/// After more than two seconds the server no longer sends the old acknowledgement, so nothing could be measured wrongly.
const SHORTER: u32 = 90;
const RUN: u32 = 3300;
/// He dies this long before the third silence, so that he can already choose where to spawn when it begins. He asks to
/// spawn during the silence.
const FALLS: u32 = SILENCES[2] - 300;
const ASKS: u32 = SILENCES[2] + 30;
/// The tick in the second silence at which he turns to the side.
const TURNS: u32 = SILENCES[1] + 10;
/// A round shown and a round fired at most this many ticks apart count as the same round. It is less than half the time
/// between two rounds.
const SAME_ROUND: u32 = 5;
/// Ticks after the run in which he does nothing and the last packets arrive.
const DRAIN: u32 = 60;
/// The server releases the keys of a player it has not heard from for this many ticks. The client can tell when, to
/// within the three ticks between two states.
const LETS_GO: u32 = 30;
/// The client stands him still when nothing has come from the server for more than this many ticks.
const STOPS: u32 = 46;
const TOLD: u32 = 3;
const ROUND_TRIP: u32 = 9;
/// Half a second: how soon after a silence everything must be right again.
const RECOVERED: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Plan {
    Clean,
    Lossy,
    Silent,
    /// Silences in which only the player's packets are lost (`Unheard`), or only the server's (`Unseen`).
    Unheard,
    Unseen,
    Shuffled,
}

impl Plan {
    fn silent(self) -> bool { matches!(self, Self::Silent | Self::Unheard | Self::Unseen) }
}

/// The link of one client. All its chance comes from one seed, drawn in the order the packets are sent.
pub(super) struct Link {
    plan: Plan,
    dice: u32,
    /// Virtual ms, set when he first stands.
    silences: Vec<(f64, f64)>,
    /// When the last reliable message arrives, to him and from him. The next one never arrives before it.
    reliable: [f64; 2],
    lost: [u32; 2],
    /// The latest arrival among his state packets, and how many arrived before one that was sent earlier.
    newest: f64,
    overtaken: u32,
    ends: Option<Box<Ends>>,
}

/// A real transport connection at both ends of the link, player and server. It carries a few bytes for each packet of
/// the battle, so the round trip used is the one the player's end measures.
struct Ends {
    at: [Connection; 2],
    /// The packets on their way to each end, by arrival time.
    due: [Vec<(f64, Vec<u8>)>; 2],
}

/// The packets a connection sends.
#[derive(Default)]
struct Sent(Vec<Vec<u8>>);

impl Sink for Sent {
    fn packet(&mut self, bytes: &[u8], _: SocketAddr) { self.0.push(bytes.to_vec()); }
    fn message(&mut self, _: Lane, _: bool, _: &[u8]) {}
}

impl Ends {
    const NOWHERE: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 1);
    fn new(now: f64) -> Self {
        let end = |own: u8, other: u8| {
            let keys = Keys { send: Aead::new([own; 32]).unwrap(), receive: Aead::new([other; 32]).unwrap(), local: own.into(), remote: other.into() };
            Connection::new(keys, Self::NOWHERE, now, 2. * WAY * TICK_MS)
        };
        Self { at: [end(1, 2), end(2, 1)], due: Default::default() }
    }
    fn send(&mut self, to: usize, arrives: f64, bytes: Vec<u8>) {
        let row = self.due[to].partition_point(|(at, _)| *at <= arrives);
        self.due[to].insert(row, (arrives, bytes));
    }
}

impl Link {
    fn new(plan: Plan) -> Self {
        Self { plan, dice: 0x5eed_0503, silences: Vec::new(), reliable: [0.; 2], lost: [0; 2], newest: 0., overtaken: 0, ends: None }
    }
    /// The round trip as the player's end measures it, in runs with a real connection.
    pub(super) fn round_trip(&mut self, now: f64) -> Option<f64> {
        for end in 0..2 { self.serve(end, now); }
        self.ends.as_ref().map(|ends| ends.at[0].input_rtt)
    }
    /// One end receives what has arrived and sends what it wants to answer.
    fn serve(&mut self, end: usize, now: f64) {
        let Some(mut ends) = self.ends.take() else { return };
        let mut sent = Sent::default();
        while ends.due[end].first().is_some_and(|(at, _)| *at <= now) {
            let (at, bytes) = ends.due[end].remove(0);
            ends.at[end].receive(&bytes, Ends::NOWHERE, at, &mut sent);
        }
        ends.at[end].poll(now, &mut sent).unwrap();
        let arrives = now + WAY * TICK_MS;
        if self.end_of_silence(now, end == 0).or(self.end_of_silence(arrives, end == 0)).is_none() {
            for bytes in sent.0 { ends.send(1 - end, arrives, bytes); }
        }
        self.ends = Some(ends);
    }
    /// Sends a packet of the battle through the real connection. It arrives when that packet does, or is lost with it.
    fn carry(&mut self, now: f64, up: bool, arrives: Option<f64>) {
        let end = usize::from(!up);
        self.serve(end, now);
        let Some(ends) = &mut self.ends else { return };
        let mut sent = Sent::default();
        ends.at[end].queue(Lane::State, false, b"packet").unwrap();
        ends.at[end].flush(now, &mut sent).unwrap();
        if let Some(arrives) = arrives {
            for bytes in sent.0 { ends.send(1 - end, arrives, bytes); }
        }
    }
    fn roll(&mut self, sides: u32) -> u32 {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 17;
        self.dice ^= self.dice << 5;
        self.dice % sides
    }
    fn end_of_silence(&self, at: f64, up: bool) -> Option<f64> {
        if self.plan == if up { Plan::Unseen } else { Plan::Unheard } { return None; }
        self.silences.iter().find(|(from, to)| (*from..*to).contains(&at)).map(|(_, to)| *to)
    }
    /// The travel time of one packet in ms.
    fn way(&mut self) -> f64 {
        let jitter = if self.plan == Plan::Lossy { JITTER * (f64::from(self.roll(201)) / 100. - 1.) } else { 0. };
        (WAY + jitter) * TICK_MS
    }
    /// When a packet sent `now` arrives, or `None` if it is lost. `up`: it is the player's own.
    pub(super) fn packet(&mut self, now: f64, up: bool) -> Option<f64> {
        let arrives = self.fate(now, up);
        self.carry(now, up, arrives);
        arrives
    }
    fn fate(&mut self, now: f64, up: bool) -> Option<f64> {
        let mut at = now + self.way();
        if self.plan == Plan::Shuffled && !up { at += HELD[self.roll(4) as usize] * TICK_MS; }
        let hit = self.plan == Plan::Lossy && self.roll(LOST_IN) == 0;
        if hit || self.end_of_silence(now, up).is_some() || self.end_of_silence(at, up).is_some() {
            self.lost[usize::from(up)] += 1;
            return None;
        }
        if !up {
            if at < self.newest { self.overtaken += 1; }
            self.newest = self.newest.max(at);
        }
        Some(at)
    }
    /// When a reliable message arrives. A lost one is sent again a round trip later, or after the silence, and none
    /// overtakes the one before it.
    pub(super) fn message(&mut self, now: f64, up: bool) -> f64 {
        let mut at = now + self.way();
        if self.plan == Plan::Lossy && self.roll(LOST_IN) == 0 { at += 2. * WAY * TICK_MS; }
        if let Some(back) = self.end_of_silence(now, up).or(self.end_of_silence(at, up)) { at = back + 3. * WAY * TICK_MS; }
        let last = &mut self.reliable[usize::from(up)];
        *last = last.max(at);
        *last
    }
}

use bfe_sim::battle::rules::blast_probe::SoldierTruth as Truth;

fn truth(host: &bfe_server::world_worker::NativeWorldHost, id: u32) -> Option<Truth> {
    host.context.owned(|w| w.probe_soldier_truth(id)).ok().flatten()
}

/// Turns the shared 2004 fixture into a battle he can walk and fight in: 2 km of flat ground with one small block far
/// away, a command post with a spawn for each side, a body with one bone, and a roll. Returns the map's name.
fn field_2004(content: &std::path::Path) -> String {
    use serde_json::json;
    let floats = |values: &[f32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let words = |values: &[u32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let name = std::fs::read_dir(content.join("maps")).unwrap().next().unwrap().unwrap().file_name().into_string().unwrap();
    let put = |path: &str, bytes: Vec<u8>| std::fs::write(content.join(path.replace("{map}", &format!("maps/{name}"))), bytes).unwrap();
    let at = |x: f64, z: f64| json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, x, 0, z, 1]);
    let map = std::fs::read(content.join(format!("maps/{name}/map.json"))).unwrap();
    let mut map: serde_json::Value = serde_json::from_slice(&map).unwrap();
    map["meshes"] = json!([]);
    map["spawns"] = json!({"near": [[0, 1, 0, 0]], "far": [[0, 1, 60, 0]]});
    map["commandPosts"] = json!([{"name": "cp1", "team": 1, "spawnPath": "near", "matrix": at(0., -20.)},
        {"name": "cp2", "team": 2, "spawnPath": "far", "matrix": at(0., 80.)}]);
    // The server needs a vehicle list. This one is empty.
    for mission in map["missions"].as_object_mut().unwrap().values_mut() { mission["vehicles"] = "vehicles/vehicles.json".into(); }
    std::fs::create_dir_all(content.join(format!("maps/{name}/vehicles"))).unwrap();
    put("{map}/vehicles/vehicles.json", serde_json::to_vec(&json!({"models": {}, "extras": {}, "collision": {}, "classes": {}, "spawns": []})).unwrap());
    for file in ["models", "models_index", "extras", "extras_index"] { put(&format!("{{map}}/vehicles/{file}.bin"), Vec::new()); }
    put("{map}/map.json", serde_json::to_vec(&map).unwrap());
    put("{map}/geom.bin", Vec::new());
    put("{map}/index.bin", Vec::new());
    put("{map}/collision.bin", floats(&[500., 0., 500., 502., 0., 500., 501., 2., 502.]));
    put("{map}/collision_index.bin", words(&[0, 1, 2]));
    put("{map}/collision_poly.bin", words(&[0]));
    put("{map}/terrain_collision.bin", floats(&[-1000., 0., -1000., 1000., 0., -1000., 1000., 0., 1000., -1000., 0., 1000.]));
    put("{map}/terrain_collision_index.bin", words(&[0, 2, 1, 0, 3, 2]));
    const ROLL: usize = 37;
    put("common/anims.json", serde_json::to_vec(&json!({"fps": 30, "bones": ["DummyRoot"], "clips": {
        "human_rifle_diveforward": {"frames": ROLL, "offset": 0, "tracks": [0], "flags": 0, "travel": [0, 0, 0]}}})).unwrap());
    put("common/anims.bin", floats(&[0., 0., 0., 0., 0., 0., 1.].repeat(ROLL)));
    for side in ["rep", "cis"] {
        let path = format!("sides/{side}/units.json");
        let mut units: serde_json::Value = serde_json::from_slice(&std::fs::read(content.join(&path)).unwrap()).unwrap();
        for (name, unit) in units["units"].as_object_mut().unwrap() {
            unit["class"] = name.as_str().into();
            for (key, value) in [("MaxHealth", "300.0"), ("MaxSpeed", "6.5"), ("MaxStrafeSpeed", "4.5"), ("MaxTurnSpeed", "4.0")] { unit[key] = value.into(); }
        }
        put(&path, serde_json::to_vec(&units).unwrap());
        let body = format!("sides/{side}/actors/trooper");
        let mut rig: serde_json::Value = serde_json::from_slice(&std::fs::read(content.join(format!("{body}.json"))).unwrap()).unwrap();
        rig["parts"] = json!([{"vertexOffset": 0, "vertexCount": 3, "indexOffset": 0, "indexCount": 3}]);
        put(&format!("{body}.json"), serde_json::to_vec(&rig).unwrap());
        put(&format!("{body}.bin"), [-1f32, 0., 1.].iter().flat_map(|x| floats(&[*x, 0., 0., 0., 0., 0., 0., 0., 0.])).collect());
        put(&format!("{body}_index.bin"), words(&[0, 1, 2]));
    }
    name
}

/// Why the server refused the 2004 battle. The host itself only says that it is not ready.
fn refusal(root: &std::path::Path, map: &str) -> String {
    let options = bfe_sim::world::admit::Options { map: map.into(), side: "rep".into(), ..Default::default() };
    let files = bfe_content::files::DirFiles::from_resolved_root(root, GameFamily::Swbf1);
    bfe_sim::abi::context::Context::new().world_network_admit(&files, &options).err().map_or("taken in alone".into(), |e| e.to_string())
}

/// The weapon a test is about.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Arm {
    /// The rifle fires for as long as it is held.
    Automatic,
    /// One round for each press.
    Single,
    /// It charges while held and fires as it is let go.
    Charged,
    /// The thrown charge.
    Grenade,
    /// A 2005 pack: a press throws it, the next one sets it off.
    Pack,
}

impl Arm {
    fn second(self) -> bool { matches!(self, Self::Grenade | Self::Pack) }
}

/// Gives every class of the test battle a rifle and a thrown charge, one of them changed as `arm` says. No round hits
/// anyone.
fn arm(content: &std::path::Path, arm: Arm) {
    let mut gun = serde_json::json!({"slot": 1, "weapon": "yard_rifle", "class": "yard_rifle", "base": "cannon", "ammo": 900, "channel": 0,
        "properties": [], "RoundsPerClip": "20", "ReloadTime": "1.5", "ShotDelay": "0.2",
        "ordnance": {"class": "yard_bolt", "base": "bolt", "properties": [], "Velocity": "150.0", "LifeSpan": "0.8", "MaxDamage": "1"}});
    let mut charge = serde_json::json!({"slot": 4, "weapon": "yard_charge", "class": "yard_charge", "base": "grenade", "ammo": 900, "channel": 1,
        "properties": [], "RoundsPerClip": "1", "ReloadTime": "0.5", "ShotDelay": "1.0", "OffhandWeapon": "1",
        "ordnance": {"class": "yard_charge_thrown", "base": "grenade", "properties": [], "Velocity": "20.0", "LifeSpan": "2.0", "MaxDamage": "1"}});
    match arm {
        Arm::Automatic | Arm::Grenade => {}
        Arm::Single => gun["TriggerSingle"] = "1".into(),
        Arm::Charged => gun["MaxPressedTime"] = "0.5".into(),
        Arm::Pack => {
            for (key, value) in [("base", "detonator"), ("TriggerAll", "1"), ("MaxPressedTime", "0.5"), ("InitialSalvoDelay", "0.25")] { charge[key] = value.into(); }
            for (key, value) in [("base", "mine"), ("LifeSpan", "30.0")] { charge["ordnance"][key] = value.into(); }
        }
    }
    for side in ["rep", "cis"] {
        let path = content.join(format!("sides/{side}/units.json"));
        let mut units: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for unit in units["units"].as_object_mut().unwrap().values_mut() { unit["weapons"] = serde_json::json!([gun, charge]); }
        std::fs::write(path, serde_json::to_vec(&units).unwrap()).unwrap();
    }
}

/// What he does `t` ticks after he first stood: twenty seconds of play, repeated. Each repeat starts at a different point
/// of the plan, so every action meets every part of it. In the first silence he runs straight on, in the second he turns
/// to the side and fires.
fn script(t: u32) -> (ClientCommand, ClientLook) {
    let press = |action: ClientAction| 1u32 << action as u8;
    let hold = |held: ClientHeld| 1u32 << held as u8;
    let mut c = ClientCommand::default();
    let around = |silence: u32| (silence - 60..silence + SILENCE + 60).contains(&t);
    if around(SILENCES[0]) || around(SILENCES[1]) {
        let aside = around(SILENCES[1]) && t >= TURNS;
        c.held = hold(if aside { ClientHeld::Left } else { ClientHeld::Forward });
        // A burst in the middle of the silence.
        let burst = SILENCES[1] + SILENCE / 2;
        if (burst..burst + 30).contains(&t) { c.held |= hold(ClientHeld::Primary); }
        if t == burst {
            c.actions |= press(ClientAction::FirePrimary);
            c.primary_count = 1;
        }
        return (c, ClientLook::default());
    }
    let s = (t + t / 1200 * 97) % 1200;
    let within = |spans: &[(u32, u32)]| spans.iter().any(|(from, to)| (*from..*to).contains(&s));
    for (held, spans) in [
        (ClientHeld::Forward, &[(0, 262), (290, 430), (860, 1060)][..]),
        (ClientHeld::Backward, &[(690, 760)]),
        (ClientHeld::Right, &[(180, 240)]),
        (ClientHeld::Left, &[(1000, 1060)]),
        (ClientHeld::Sprint, &[(330, 430), (900, 960)]),
    ] {
        if within(spans) { c.held |= hold(held); }
    }
    if [240, 820, 930].contains(&s) { c.actions |= press(ClientAction::Jump); }
    if [300, 700].contains(&s) { c.actions |= press(ClientAction::Roll); }
    if [450, 510].contains(&s) { c.actions |= press(ClientAction::Crouch); }
    // A burst while walking and turning, one while standing, one that starts before a jump and ends after it, and single rounds while running.
    let single = (860..890).contains(&s) || (970..1060).contains(&s);
    if [80, 540, 800].contains(&s) || single && s.is_multiple_of(15) {
        c.actions |= press(ClientAction::FirePrimary);
        c.primary_count = 1;
    }
    if within(&[(80, 190), (540, 660), (800, 850)]) || single && s % 15 < 3 { c.held |= hold(ClientHeld::Primary); }
    if s == 768 {
        c.actions |= press(ClientAction::FireSecondary);
        c.secondary_count = 1;
    }
    if within(&[(768, 776)]) { c.held |= hold(ClientHeld::Secondary); }
    let turn = if within(&[(60, 200)]) { 6. } else if within(&[(560, 640)]) { -4. } else if within(&[(900, 1000)]) && s.is_multiple_of(3) { 9. } else { 0. };
    (c, ClientLook { x: turn, y: 0. })
}

/// What one run counted.
#[derive(Default)]
struct Counted {
    /// Metres between where he was first shown for a tick and where the server had him on it, smallest first. Leaves out
    /// the silences and the half second after each.
    apart: Vec<f64>,
    /// Each correction of more than 5 cm: the tick of play, the tick of the state that caused it, and its size in metres. The
    /// replay finds one when it reaches the tick it showed last again. If the state is newer than that tick, it is the step
    /// on the screen beyond the furthest he moves in one tick.
    pulls: Vec<(u32, u32, f64)>,
    snaps: u32,
    /// Ticks from the end of each silence until he is where the server has him for half a second.
    agreed: [Option<u32>; 3],
    /// Rounds shown to him that the server never fired, and rounds it fired that he was never shown: tick of play and hand.
    /// Rounds shown during a silence are counted in `unheard` instead.
    never_fired: Vec<(u32, u32)>,
    never_shown: Vec<(u32, u32)>,
    unheard: usize,
    matched: usize,
    /// The most ticks between a round as shown and as fired.
    round_off: u32,
    /// The most ticks in a row that he stood on the server and not on his screen while the link worked.
    bodiless: u32,
    /// The tick on which he asked to spawn, and those on which he stood on the server and on his screen.
    asked: Option<u32>,
    stands: [Option<u32>; 2],
    /// The most ticks his screen advanced in one step, once a silence is over and a new state has arrived.
    skip: f64,
    /// The most ticks his screen got ahead of its normal pace in the second after the first state that follows each of the
    /// first two silences.
    ahead: [Option<f64>; 2],
    /// The furthest he moved in one tick on the server, in metres.
    stride: f64,
    /// For the first two silences: the tick of play, and the metres from where he was when it began, on the server and on
    /// his screen.
    walked: [Vec<(u32, f64, f64)>; 2],
    /// Centimetres between the two places on each tick after a silence.
    after: [Vec<u32>; 2],
    /// The rounds near the first one shown and never fired. Shown: its tick, the tick of play it was drawn on and the state
    /// it was predicted from. Fired: its tick.
    around: (Vec<[u32; 3]>, Vec<u32>),
    late: u32,
    /// The packets he sent.
    sent: u32,
    dropped: f64,
    lost: [u32; 2],
    overtaken: u32,
}

fn metres(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt()
}

/// Whether tick `t` of play is in a silence, or within `after` ticks of its end.
fn in_silence(plan: Plan, t: u32, after: u32) -> bool {
    plan.silent() && SILENCES.iter().any(|from| (*from..from + SILENCE + after).contains(&t))
}

struct FixtureDir {
    root: std::path::PathBuf,
    entry: String,
}

fn fixture_slot(family: GameFamily, weapon: Arm) -> usize {
    usize::from(family == GameFamily::Swbf2) * 5 + weapon as usize
}

fn fixture(family: GameFamily, weapon: Arm) -> &'static FixtureDir {
    static FIXTURES: [std::sync::OnceLock<FixtureDir>; 10] = [const { std::sync::OnceLock::new() }; 10];
    FIXTURES[fixture_slot(family, weapon)].get_or_init(|| {
        let dir = std::env::temp_dir().join(format!(
            "bfe-client-poor-link-{}-{weapon:?}-{}",
            family.as_str(),
            std::process::id(),
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = common::minimal_content_dir(&dir);
        let content = family.content_dir(&root);
        let entry = match family {
            GameFamily::Swbf1 => {
                let map = field_2004(&content);
                format!("swbf1/{map}:rep:conquest")
            }
            GameFamily::Swbf2 => {
                common::invented_mission(&content, &["cw"]);
                common::replace_mission_script(&content, "cw", include_bytes!("../../../../../../../tests/fixtures/mission-scripts/vigil.luac"));
                "swbf2/yard:cw:eli".to_owned()
            }
        };
        arm(&content, weapon);
        FixtureDir { root, entry }
    })
}

/// Starts the test battle with one player whose connection has the usual delay.
fn begin(family: GameFamily, weapon: Arm) -> SteppedBattle {
    thread_local! {
        static KITS: std::cell::RefCell<[Option<LoadedKit>; 10]> = const { std::cell::RefCell::new([const { None }; 10]) };
    }
    let fixture = fixture(family, weapon);
    let mut battle = SteppedBattle::start(&fixture.root, &fixture.entry, "off");
    if !battle.host.world_admitted {
        let content = family.content_dir(&fixture.root);
        println!("\ntest poor-link {} refused: {}", family.as_str(), refusal(&content, fixture.entry.trim_start_matches("swbf1/").split(':').next().unwrap()));
        panic!("the server did not take the battle in");
    }
    let slot = fixture_slot(family, weapon);
    KITS.with(|kits| {
        let mut kits = kits.borrow_mut();
        let kit = kits[slot].get_or_insert_with(|| LoadedKit::load(&fixture.root, &fixture.entry, "off", family));
        battle.join_loaded(kit, "one", true, true, WAY * TICK_MS, false);
    });
    battle.clients[0].up_ms = WAY * TICK_MS;
    battle
}

/// `measured`: uses the round trip a real connection measures and silences of `SHORTER`, and stops after the second.
fn play(family: GameFamily, plan: Plan, measured: bool) -> Counted {
    let mut battle = begin(family, Arm::Automatic);
    let mut link = Link::new(plan);
    link.ends = measured.then(|| Box::new(Ends::new(battle.now)));
    battle.clients[0].link = Some(link);
    let run = if measured { SILENCES[1] + SILENCE + 120 } else { RUN };

    let mut out = Counted::default();
    let mut panel = Plain::default();
    // The server's tick on which he first stood on his own screen: tick 0 of play.
    let mut first = None::<u32>;
    let (mut corrected, mut bodiless) = (0f64, 0u32);
    // The life, tick and place he was last shown at.
    let mut last = None::<(u32, f64, [f64; 3])>;
    // By life and server tick: where he was first shown, and where the server had him.
    let mut shown = BTreeMap::<(u32, u32), [f64; 3]>::new();
    let mut stood = BTreeMap::<u32, (u32, [f64; 3])>::new();
    let mut reported = std::collections::BTreeSet::<(u32, u32)>::new();
    let (mut shots, mut fired) = (Vec::<(u32, u32, [u32; 2])>::new(), Vec::<(u32, u32)>::new());
    let mut before = None::<Truth>;
    // The most rounds seen in each magazine.
    let mut full = Vec::<i32>::new();
    // For each silence: the newest state when it ends, how far his screen was ahead of the server before the next one
    // arrived, and when that was.
    let mut paces = [None::<(f64, f64, Option<u32>)>; 2];
    for _ in 0..RUN + 3000 {
        let t = first.map_or(0, |first| battle.host.tick + 1 - first);
        if t > run + DRAIN { break; }
        let player = &mut battle.clients[0];
        let alive = player.receiver.own.alive;
        if t == FALLS { player.sender.request_suicide(&player.receiver); }
        let (command, look) = if first.is_some() && alive && t < run { script(t) } else { Default::default() };
        battle.step_with_rtt(Some(2. * WAY * TICK_MS), |_, _| (command.clone(), ClientLook { x: look.x, y: look.y }));

        let tick = battle.host.tick;
        let id = battle.clients[0].receiver.own.id as u32;
        let now = truth(&battle.host, id);
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        let alive = player.receiver.own.alive;
        if first.is_none() && alive {
            first = Some(tick);
            let link = player.link.as_mut().unwrap();
            if plan.silent() {
                link.silences = SILENCES.iter().map(|from| {
                    let from = battle.now + f64::from(*from) * TICK_MS;
                    let to = from + f64::from(SILENCE) * TICK_MS;
                    (if measured { to - f64::from(SHORTER) * TICK_MS } else { from }, to)
                }).collect();
            }
        }
        let SteppedClient { receiver, sender, replay, .. } = player;
        let Some(first) = first else { before = now; continue };
        let t = tick - first;

        // The correction of this frame.
        let mut pull = replay.correction_metres - corrected;
        corrected = replay.correction_metres;
        let here = replay.body.as_ref().filter(|_| alive).map(|body| (receiver.own.generation as u32, replay.predicted_tick(), body.position));
        if let (Some((life, tick, was)), Some((same, now, is))) = (last, here) {
            if life == same && !in_silence(plan, t, ROUND_TRIP) { out.skip = out.skip.max(now - tick); }
            if life == same && receiver.own.tick > tick { pull = pull.max(metres(was, is) - out.stride); }
        }
        for ((pace, ahead), silence) in paces.iter_mut().zip(&mut out.ahead).zip(SILENCES) {
            let (Some((_, shown, _)), true) = (here, t >= silence + SILENCE) else { continue };
            let lead = shown - f64::from(tick);
            let (state, before, came) = pace.get_or_insert((receiver.own.tick, lead, None));
            if came.is_none() && receiver.own.tick == *state { *before = lead; continue; }
            if t < *came.get_or_insert(t) + 60 { *ahead = Some(ahead.unwrap_or(0.).max(lead - *before)); }
        }
        last = here;
        if pull > 0.05 { out.pulls.push((t, (receiver.own.tick as u32).saturating_sub(first), pull)); }
        if alive {
            let life = receiver.own.generation as u32;
            reported.insert((life, receiver.own.tick as u32));
            if let Some(body) = &replay.body { shown.entry((life, replay.predicted_tick() as u32)).or_insert(body.position); }
            shots.extend(replay.shots.iter().map(|shot| (shot.tick as u32, shot.button, [t, receiver.own.tick as u32])));
        }
        // On the server: where he stands, and the rounds that left a magazine on this tick.
        if let Some(now) = &now {
            stood.insert(tick, (now.life, now.position));
            if let Some(was) = before.as_ref().filter(|was| was.life == now.life) {
                out.stride = out.stride.max(metres([was.position[0], 0., was.position[2]], [now.position[0], 0., now.position[2]]));
                full.resize(now.rounds.len(), 0);
                for (hand, (was, now)) in was.rounds.iter().zip(&now.rounds).enumerate() {
                    full[hand] = full[hand].max(*was).max(*now);
                    // A magazine that was refilled and fired on the same tick is one round short.
                    if now < was || now > was && *now < full[hand] { fired.push((tick, hand as u32)); }
                }
            }
        }
        for (walked, silence) in out.walked.iter_mut().zip(SILENCES) {
            if let (Some((_, from)), Some(now), Some((_, _, shown))) = (stood.get(&(first + silence)), &now, here) {
                if t <= silence + SILENCE + 60 { walked.push((t, metres(*from, now.position), metres(*from, shown))); }
            }
        }
        bodiless = if now.is_some() && !alive && !in_silence(plan, t, 0) { bodiless + 1 } else { 0 };
        out.bodiless = out.bodiless.max(bodiless);
        // He asks to spawn. In 2005 the spawn screen must be ready first.
        let lets = family == GameFamily::Swbf1 || receiver.mission_view.as_deref().is_some_and(|view| view.deploy_ready);
        if t >= ASKS && out.asked.is_none() && !alive && lets {
            sender.request_spawn(receiver, receiver.own.team, receiver.own.class, 0);
            out.asked = Some(t);
        }
        if out.asked.is_some_and(|asked| t > asked) && now.is_some() {
            out.stands[0].get_or_insert(t);
            if alive { out.stands[1].get_or_insert(t); }
        }
        before = now;
    }
    let first = first.expect("he stands in the battle");
    let player = &battle.clients[0];
    let link = player.link.as_ref().unwrap();
    (out.snaps, out.late, out.dropped) = (player.replay.snaps as u32, player.sender.late as u32, player.receiver.server_dropped);
    out.sent = player.sender.sent as u32;
    (out.lost, out.overtaken) = (link.lost, link.overtaken);

    // Where he was shown for a tick: the first place shown for it, or the last one before if his screen skipped it.
    let apart = |tick: u32| -> Option<f64> {
        let (life, at) = stood.get(&tick)?;
        let (_, seen) = shown.range((*life, 0)..=(*life, tick)).next_back()?;
        Some(metres(*seen, *at))
    };
    out.apart = reported.iter().filter(|(_, tick)| *tick >= first && !in_silence(plan, tick - first, RECOVERED)).filter_map(|(_, tick)| apart(*tick)).collect();
    out.apart.sort_by(f64::total_cmp);
    for (i, from) in SILENCES.iter().enumerate() {
        let back = first + from + SILENCE;
        out.agreed[i] = (back..=(first + run).saturating_sub(RECOVERED))
            .find(|start| (*start..start + RECOVERED).all(|tick| apart(tick).is_some_and(|metres| metres < 0.05)))
            .map(|start| start - back);
        if let Some(after) = out.after.get_mut(i) {
            *after = (back..back + 48).map(|tick| apart(tick).map_or(u32::MAX, |metres| (metres * 100.).round() as u32)).collect();
        }
    }
    // Match each round shown with the nearest one the server fired from the same hand.
    let mut open = fired.clone();
    for &(tick, hand, [pressed, _]) in &shots {
        let near = open.iter().enumerate().filter(|(_, (at, by))| *by == hand && at.abs_diff(tick) <= SAME_ROUND).min_by_key(|(_, (at, _))| at.abs_diff(tick)).map(|(i, _)| i);
        if let Some(i) = near {
            out.round_off = out.round_off.max(open.remove(i).0.abs_diff(tick));
            out.matched += 1;
        } else if in_silence(plan, pressed, 0) {
            out.unheard += 1;
        } else {
            out.never_fired.push((tick - first, hand));
        }
    }
    out.never_shown = open.into_iter().map(|(tick, hand)| (tick - first, hand)).collect();
    if let Some((lost, _)) = out.never_fired.first() {
        let near = |tick: u32| (tick - first).abs_diff(*lost) < 150;
        out.around.0 = shots.iter().filter(|shot| near(shot.0)).map(|(tick, _, [t, own])| [tick - first, *t, own.saturating_sub(first)]).collect();
        out.around.1 = fired.iter().filter(|round| near(round.0)).map(|round| round.0 - first).collect();
    }
    drop(battle);
    out
}

/// Prints the counts, each on a line starting with `test` so that a filtered log keeps them.
fn tell(family: GameFamily, plan: Plan, c: &Counted) {
    let game = family.as_str();
    let at = |part: f64| c.apart.get(((c.apart.len().max(1) - 1) as f64 * part) as usize).copied().unwrap_or(f64::NAN);
    let over = |metres: f64| c.pulls.iter().filter(|pull| pull.2 > metres).count();
    println!("\ntest poor-link {game} {plan:?} A apart on {} reports: middle {:.4} 99th {:.4} worst {:.4} m", c.apart.len(), at(0.5), at(0.99), at(1.));
    println!("test poor-link {game} {plan:?} B pulls over .05 m {} over .25 m {} jumps {}: {:.2?}", over(0.05), over(0.25), c.snaps, &c.pulls[..c.pulls.len().min(14)]);
    println!("test poor-link {game} {plan:?} C ticks to agreement {:?}", c.agreed);
    println!("test poor-link {game} {plan:?} D rounds matched {} (up to {} ticks off) shown and never fired {:?} fired and never shown {:?} unheard in a silence {}",
        c.matched, c.round_off, c.never_fired, c.never_shown, c.unheard);
    if !c.never_fired.is_empty() { println!("test poor-link {game} {plan:?} D rounds shown there {:?} fired there {:?}", c.around.0, c.around.1); }
    for ((walked, after), silence) in c.walked.iter().zip(&c.after).zip(SILENCES).filter(|_| plan.silent()) {
        println!("test poor-link {game} {plan:?} C silence at {silence}: cm apart tick by tick from its end {after:?}");
        let told = |t: u32| t < silence + 60 && t.is_multiple_of(6) || t.is_multiple_of(20) || (SILENCE - 4..SILENCE + 40).contains(&(t - silence));
        let rows: Vec<String> = walked.iter().filter(|row| told(row.0)).map(|(t, there, here)| format!("{t}:{there:.2}/{here:.2}")).collect();
        for rows in rows.chunks(12) { println!("test poor-link {game} {plan:?} silence at {silence}: metres on the server and on his screen {}", rows.join(" ")); }
    }
    println!("test poor-link {game} {plan:?} E most ticks in one step {} longest without a body {} asked at {:?} stood on the server and on his screen at {:?}", c.skip, c.bodiless, c.asked, c.stands);
    println!("test poor-link {game} {plan:?} link lost down/up {:?} overtaken {} packets sent {} commands late {} dropped {} furthest in a tick {:.3} m",
        c.lost, c.overtaken, c.sent, c.late, c.dropped, c.stride);
}

/// Checks the counts against the limits.
fn hold(family: GameFamily, plan: Plan, c: &Counted, clean: Option<&Counted>) {
    let mut wrong = Vec::new();
    let mut must = |ok: bool, what: String| if !ok { wrong.push(what) };
    let near = if matches!(plan, Plan::Clean | Plan::Shuffled) { 0.01 } else { 0.05 };
    let far = c.apart[(c.apart.len() - 1) * 99 / 100];
    must(far <= near, format!("A: {far:.3} m apart in one report of a hundred"));
    let small = c.pulls.iter().filter(|pull| !in_silence(plan, pull.0, RECOVERED)).count();
    let large = c.pulls.iter().filter(|pull| pull.2 > 0.25 && !in_silence(plan, pull.0, RECOVERED)).count();
    must(large == 0, format!("B: {large} pulls over .25 m"));
    must(small <= if plan == Plan::Lossy { 5 } else { 0 }, format!("B: {small} pulls over .05 m"));
    if plan.silent() {
        for (i, from) in SILENCES.iter().enumerate() {
            let pulls: Vec<f64> = c.pulls.iter().filter(|pull| (*from..from + SILENCE + RECOVERED).contains(&pull.0)).map(|pull| pull.2).collect();
            // `Silent`: the server walks on for half a second after his last command, and he walks on until he is stopped, a
            // round trip ahead. In the second silence he also turns, which the server cannot know. `Unheard`: states still
            // come and each corrects him a little. `Unseen`: the server receives everything, also that he stands.
            let (most, ticks) = match (plan, i) {
                (Plan::Silent, 1) => (2, STOPS + TOLD),
                (Plan::Silent, _) => (1, STOPS + TOLD + ROUND_TRIP - LETS_GO),
                (Plan::Unheard, _) => (SILENCE / TOLD + 1, ROUND_TRIP + TOLD),
                (..) => (1, ROUND_TRIP + TOLD),
            };
            // How far he walks in a tick as the first silence begins.
            let pace = c.walked[0].iter().find(|row| row.0 == SILENCES[0] + 12).map_or(0., |row| row.1 / 12.);
            let reach = pace * f64::from(ticks);
            must(pulls.len() <= most as usize && pulls.iter().all(|size| *size <= reach), format!("B: silence {}: {pulls:.2?} m, {most} of {reach:.2} at most", i + 1));
            // He is dead in the third.
            must(i == 2 || c.agreed[i].is_some_and(|ticks| ticks <= RECOVERED), format!("C: silence {}: {:?} ticks", i + 1, c.agreed[i]));
        }
    } else {
        must(c.snaps == 0, format!("B: {} jumps", c.snaps));
    }
    // The clocks drift by a tick or two, never by more than the ticks between two states.
    must(c.skip <= f64::from(TOLD), format!("C: his screen went on by {} ticks in one step", c.skip));
    must(c.never_fired.is_empty(), format!("D: shown and never fired {:?}", c.never_fired));
    must(c.never_shown.is_empty(), format!("D: fired and never shown {:?}", c.never_shown));
    must(c.matched > 50, format!("D: only {} rounds", c.matched));
    must(c.asked.is_some_and(|t| (SILENCES[2]..SILENCES[2] + SILENCE).contains(&t)), format!("E: he asked for his next life at {:?}", c.asked));
    must(c.stands[1].is_some(), "E: he never stood again".into());
    if let (Some(clean), Some(stands)) = (clean, c.stands[1]) {
        // The server receives his request when the link is back.
        let (soonest, grace) = if plan.silent() { (SILENCES[2] + SILENCE, RECOVERED) } else { (0, 12) };
        let due = clean.stands[1].expect("a next life on a clean link").max(soonest);
        must(c.bodiless <= clean.bodiless + grace, format!("E: {} ticks without a body, {} on a clean link", c.bodiless, clean.bodiless));
        must(stands <= due + grace, format!("E: he stood again at {stands}, due at {due}"));
    }
    for what in &wrong { println!("test poor-link {} {plan:?} NOT HELD {what}", family.as_str()); }
    assert!(wrong.is_empty(), "{plan:?}: {}", wrong.join("; "));
}

/// The run on a clean link, played once for all the tests of a game. The others are compared with its time without a body
/// and its spawn time.
fn clean(family: GameFamily) -> &'static Counted {
    static CLEAN: [std::sync::OnceLock<Counted>; 2] = [const { std::sync::OnceLock::new() }; 2];
    CLEAN[usize::from(family == GameFamily::Swbf2)].get_or_init(|| play(family, Plan::Clean, false))
}

/// Plays one plan, prints the counts and checks them.
fn poor(family: GameFamily, plan: Plan) {
    if plan == Plan::Clean {
        tell(family, plan, clean(family));
        return hold(family, plan, clean(family), None);
    }
    let counted = play(family, plan, false);
    tell(family, plan, &counted);
    hold(family, plan, &counted, Some(clean(family)));
}

/// After a silence his screen goes on at the same pace, because the silence is not measured as a longer round trip.
fn even(family: GameFamily, plan: Plan) {
    let counted = play(family, plan, true);
    println!("\ntest poor-link {} {plan:?} ticks his screen got ahead in the second after each silence {:?}", family.as_str(), counted.ahead);
    assert!(counted.ahead.iter().all(|ahead| ahead.is_some_and(|ticks| ticks <= f64::from(TOLD))), "{plan:?}: {:?} ticks ahead", counted.ahead);
}

/// What one short run with a single gap showed, by tick of play.
struct Lone {
    /// The rounds that left a magazine on the server, and those shown to him.
    fired: Vec<u32>,
    shown: Vec<u32>,
    /// The ticks on which a pack of his lay on the ground, on the server.
    pack: Vec<u32>,
    /// The corrections of more than 5 cm, in metres.
    pulls: Vec<(u32, f64)>,
    /// How far he was shown from where the server had him on the last ticks of the run, at most.
    apart: f64,
}

/// Plays `run` ticks on a link whose round trip a real connection measures, with one gap in it, from tick `gap.0` to `gap.1` of play, in which he does what `script` says.
fn lone(family: GameFamily, weapon: Arm, plan: Plan, gap: (u32, u32), run: u32, script: impl Fn(u32) -> ClientCommand) -> Lone {
    let mut battle = begin(family, weapon);
    battle.clients[0].link = Some(Link { ends: Some(Box::new(Ends::new(battle.now))), ..Link::new(plan) });
    let mut out = Lone { fired: Vec::new(), shown: Vec::new(), pack: Vec::new(), pulls: Vec::new(), apart: 0. };
    let mut panel = Plain::default();
    let (mut first, mut before, mut full) = (None::<u32>, None::<Truth>, Vec::<i32>::new());
    let (mut corrected, mut last, mut stride) = (0f64, None::<(f64, [f64; 3])>, 0f64);
    let mut shown = BTreeMap::<u32, [f64; 3]>::new();
    let mut stood = BTreeMap::<u32, [f64; 3]>::new();
    for _ in 0..run + 3000 {
        let t = first.map_or(0, |first| battle.host.tick + 1 - first);
        if t > run { break; }
        let command = if first.is_some() { script(t) } else { Default::default() };
        battle.step_with_rtt(Some(2. * WAY * TICK_MS), |_, _| (command.clone(), ClientLook::default()));
        let tick = battle.host.tick;
        let now = truth(&battle.host, battle.clients[0].receiver.own.id as u32);
        let player = &mut battle.clients[0];
        panel.read(&player.receiver);
        player.receiver.observe_mission(&panel, &player.replay);
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
        if first.is_none() && player.receiver.own.alive {
            first = Some(tick);
            let at = |t: u32| battle.now + f64::from(t) * TICK_MS;
            if plan.silent() { player.link.as_mut().unwrap().silences = vec![(at(gap.0), at(gap.1))]; }
        }
        let Some(first) = first else { before = now; continue };
        let t = tick - first;
        let mut pull = player.replay.correction_metres - corrected;
        corrected = player.replay.correction_metres;
        let here = player.replay.body.as_ref().map(|body| (player.replay.predicted_tick(), body.position));
        if let (Some((shown, was)), Some((_, is))) = (last, here) {
            if player.receiver.own.tick > shown { pull = pull.max(metres(was, is) - stride); }
        }
        last = here;
        if pull > 0.05 { out.pulls.push((t, pull)); }
        if let Some((tick, place)) = here { shown.entry(tick as u32).or_insert(place); }
        out.shown.extend(player.replay.shots.iter().map(|shot| (shot.tick as u32).saturating_sub(first)));
        let now = now.expect("he lives");
        stood.insert(tick, now.position);
        if let Some(was) = &before {
            stride = stride.max(metres(was.position, now.position));
            full.resize(now.rounds.len(), 0);
            for ((was, now), full) in was.rounds.iter().zip(&now.rounds).zip(&mut full) {
                *full = (*full).max(*was).max(*now);
                if now < was || now > was && *now < *full { out.fired.push(t); }
            }
        }
        if now.pack { out.pack.push(t); }
        before = Some(now);
    }
    let first = first.expect("he stands in the battle");
    out.apart = (first + run - 30..first + run - 10).map(|tick| metres(shown[&tick], stood[&tick])).fold(0., f64::max);
    drop(battle);
    out
}

/// The gap in the tests of a held trigger.
const GAP: (u32, u32) = (230, 320);

/// Holds the trigger of `weapon` over the given ticks and counts what the server did.
fn holds(family: GameFamily, weapon: Arm, plan: Plan, holds: &'static [(u32, u32)]) -> Lone {
    let (held, press) = if weapon.second() { (ClientHeld::Secondary, ClientAction::FireSecondary) } else { (ClientHeld::Primary, ClientAction::FirePrimary) };
    let seen = lone(family, weapon, plan, GAP, 560, |t| {
        let mut c = ClientCommand::default();
        if holds.iter().any(|(from, to)| (*from..*to).contains(&t)) { c.held = 1 << held as u8; }
        if holds.iter().any(|(from, _)| *from == t) {
            c.actions = 1 << press as u8;
            *(if weapon.second() { &mut c.secondary_count } else { &mut c.primary_count }) = 1;
        }
        c
    });
    println!("\ntest poor-link {} {plan:?} {weapon:?} held over {holds:?}: fired {:?} shown {:?} pack on the ground {:?} to {:?}",
        family.as_str(), seen.fired, seen.shown, seen.pack.first(), seen.pack.last());
    seen
}

/// The weapons that act once on each press, in the games that have them.
fn pressed(family: GameFamily) -> impl Iterator<Item = Arm> {
    [Arm::Single, Arm::Charged, Arm::Grenade, Arm::Pack].into_iter().filter(move |weapon| *weapon != Arm::Pack || family == GameFamily::Swbf2)
}

/// The server acts once for each press, whether one hold lasts through the gap or he lets go and presses again after it.
fn once_for_each_press(family: GameFamily, plan: Plan) {
    for weapon in pressed(family) {
        let seen = holds(family, weapon, plan, &[(160, 390)]);
        assert_eq!(seen.fired.len(), 1, "{plan:?} {weapon:?}: one press fired at {:?}", seen.fired);
        // Nothing sets the pack off: once it lies there it stays.
        if weapon == Arm::Pack { assert_eq!(seen.pack.last(), Some(&560), "{plan:?}: the pack went off by itself"); }
        // A pack leaves his hand as he lets go. Without a gap that is at 326, and the next press comes too soon to set it off.
        if weapon == Arm::Pack && plan == Plan::Clean { continue; }
        let seen = holds(family, weapon, plan, &[(160, 326), (332, 390)]);
        if weapon == Arm::Pack {
            // The second press sets off the pack the first one threw.
            assert_eq!(seen.fired.len(), 1, "{plan:?}: packs thrown at {:?}", seen.fired);
            assert!(seen.pack.last().is_some_and(|t| (GAP.1..GAP.1 + 60).contains(t)), "{plan:?}: the pack lay there until {:?}", seen.pack.last());
        } else {
            assert!(seen.fired.len() == 2 && seen.fired[1] >= GAP.1, "{plan:?} {weapon:?}: two presses fired at {:?}", seen.fired);
        }
    }
}

/// Until this tick a round he is shown may have been on its way to his screen before the first state after the gap arrived.
const HEARS: u32 = GAP.1 + ROUND_TRIP + TOLD;

/// He presses in the gap and holds on for a while after it. The server hears of that press too late, or takes it. If it has
/// refused it, it is pressed again by itself. For that he need not hold on for longer after the gap than two round trips: one
/// for the refusal and one for the new press. Either way it acts once, and he is shown no more than one act in the gap, before
/// he can know, and the one that is fired.
fn press_in_the_gap(family: GameFamily, plan: Plan) {
    const HOLDS: [&[(u32, u32)]; 3] = [&[(GAP.0 + 1, 390)], &[(GAP.1 - 20, 390)], &[(GAP.1 - 20, GAP.1 + 2 * ROUND_TRIP)]];
    for weapon in pressed(family) {
        for hold in HOLDS {
            let seen = holds(family, weapon, plan, hold);
            let after: Vec<u32> = seen.shown.iter().copied().filter(|t| *t >= HEARS).collect();
            assert_eq!(seen.fired.len(), 1, "{plan:?} {weapon:?} held over {hold:?}: one press fired at {:?}", seen.fired);
            assert!(!seen.shown.is_empty() && after.len() <= 1 && seen.shown.len() - after.len() <= 1, "{plan:?} {weapon:?} held over {hold:?}: shown at {:?}", seen.shown);
            assert!(after.iter().all(|t| seen.fired[0].abs_diff(*t) <= SAME_ROUND), "{plan:?} {weapon:?} held over {hold:?}: fired at {:?}, shown at {:?}", seen.fired, seen.shown);
            if weapon == Arm::Pack { assert_eq!(seen.pack.last(), Some(&560), "{plan:?}: the pack went off by itself"); }
        }
    }
}

/// The rounds of the first list that have none of the second beside them.
fn beside(a: &[u32], b: &[u32]) -> Vec<u32> { a.iter().filter(|a| !b.iter().any(|b| b.abs_diff(**a) <= SAME_ROUND)).copied().collect() }

/// He takes the rifle's trigger just as the gap begins, or late in it, and holds on. He is shown its rounds at the pace of the
/// weapon, each once. When only his own packets are lost the states tell him soon that he is not heard, and he is shown no
/// more. Once the link is back he is shown what the server fires, no more and no less. Only a press the server takes late fires
/// its first round after he has seen it. The press falls on each tick between two states.
fn rounds_in_the_gap(family: GameFamily, plan: Plan) {
    const PRESSES: [&[(u32, u32)]; 2 * TOLD as usize] = [&[(GAP.0 + 1, 390)], &[(GAP.0 + 2, 390)], &[(GAP.0 + 3, 390)],
        &[(GAP.1 - 20, 390)], &[(GAP.1 - 19, 390)], &[(GAP.1 - 18, 390)]];
    for press in PRESSES {
        let seen = holds(family, Arm::Automatic, plan, press);
        let within: Vec<u32> = seen.shown.iter().copied().filter(|t| *t < HEARS).collect();
        let after = |rounds: Vec<u32>| rounds.into_iter().filter(|t| *t >= HEARS).collect::<Vec<_>>();
        assert!(within.windows(2).all(|rounds| rounds[1] - rounds[0] >= 2 * SAME_ROUND), "{plan:?}: rounds shown more than once in the gap, at {within:?}");
        assert!(plan != Plan::Unheard || within.iter().all(|t| *t < press[0].0 + LETS_GO + TOLD + ROUND_TRIP), "{plan:?}: rounds shown at {within:?}");
        assert!(seen.fired.len() >= 3, "{plan:?}: fired at {:?}", seen.fired);
        assert_eq!([after(beside(&seen.shown, &seen.fired)), after(beside(&seen.fired, &seen.shown))], [Vec::<u32>::new(), Vec::new()], "{plan:?}: shown and never fired, fired and never shown");
    }
}

/// He holds the rifle's trigger from long before the gap until long after it. The server does not hear him for half a second
/// and lets go for him. That is so too when only its replies are lost, for his commands end when their stamps may not go
/// further past the last state. He is shown no more rounds as soon as he can know.
fn rounds_of_an_old_hold(family: GameFamily, plan: Plan) {
    let seen = holds(family, Arm::Automatic, plan, &[(160, 390)]);
    let from = if plan == Plan::Unheard { GAP.0 + 2 * LETS_GO } else { HEARS };
    let after = |rounds: &[u32]| rounds.iter().copied().filter(|t| *t >= from).collect::<Vec<_>>();
    assert!(!seen.fired.is_empty(), "{plan:?}: he fired before the gap");
    assert_eq!([after(&seen.fired), after(&seen.shown)], [Vec::<u32>::new(), Vec::new()], "{plan:?}: fired and shown after he can know");
}

/// He runs straight on through one gap of the given ticks. The largest correction and their sum, in metres, may be no more
/// than given. The two agree again at the end.
fn gaps(family: GameFamily, plan: Plan, rows: &[(u32, f64, f64)]) {
    let mut wrong = Vec::new();
    for &(gap, peak, total) in rows {
        let end = 200 + gap;
        let run = |t: u32| ClientCommand { held: if t < end + 100 { 1 << ClientHeld::Forward as u8 } else { 0 }, ..Default::default() };
        let seen = lone(family, Arm::Automatic, plan, (200, end), end + 130, run);
        let (most, sum) = seen.pulls.iter().fold((0f64, 0f64), |(most, sum), (_, metres)| (most.max(*metres), sum + metres));
        println!("\ntest poor-link {} {plan:?} gap of {gap} ticks: {} corrections, largest {most:.2} of {peak:.2} m, together {sum:.2} of {total:.2} m, {:.3} m apart at the end",
            family.as_str(), seen.pulls.len(), seen.apart);
        if most > peak || sum > total || seen.apart >= 0.05 { wrong.push((gap, most, sum, seen.apart)); }
    }
    assert!(wrong.is_empty(), "{plan:?}: gap, largest, together, apart at the end: {wrong:.2?}");
}

/// Ticks of silence.
const LENGTHS: [u32; 10] = [15, 20, 25, 30, 35, 45, 60, 90, 120, 180];

/// He runs straight on through one silence after another, his screen drawn once every `picture` ticks. For each: the furthest
/// he is drawn in one picture beyond what he runs in its time, in metres, and the most ticks beyond its time that his screen
/// goes on by in one. However long the silence and however few his pictures, none moves him far: what it makes up and how far
/// it pulls him back are eased.
fn drawn(family: GameFamily, plan: Plan, picture: u32) {
    let mut battle = begin(family, Arm::Automatic);
    battle.clients[0].link = Some(Link { ends: Some(Box::new(Ends::new(battle.now))), ..Link::new(plan) });
    let run = ClientCommand { held: 1 << ClientHeld::Forward as u32, ..Default::default() };
    for _ in 0..3000 {
        if battle.clients[0].receiver.own.alive { break; }
        battle.step_with_rtt(Some(2. * WAY * TICK_MS), |_, _| Default::default());
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
    }
    let mut out = Vec::new();
    for length in LENGTHS {
        let mut last = None::<([f64; 3], f64)>;
        let (mut pace, mut worst, mut skip, mut tale) = (0., (0f64, 0i32, 0f64), 0f64, Vec::new());
        for t in (-120..(length + 90) as i32).step_by(picture as usize) {
            if t == 0 {
                let now = battle.now;
                battle.clients[0].link.as_mut().unwrap().silences = vec![(now, now + f64::from(length) * TICK_MS)];
            }
            for _ in 0..picture { battle.step_with_rtt(Some(2. * WAY * TICK_MS), |_, _| (run.clone(), ClientLook::default())); }
            let player = &mut battle.clients[0];
            player.sender.preview(&player.receiver);
            player.replay.frame(&player.receiver, &player.sender);
            let before = player.replay.smoother.length();
            let dt = f64::from(picture) / 60.;
            player.replay.present(1., dt, &player.sender.history.loose, &player.receiver.own);
            // Even if an offset remains, later corrections use the ordinary decay again.
            if t >= length as i32 + 40 {
                assert!(player.replay.smoother.length() <= before * (-dt / 0.05).exp() + 1e-8,
                    "{plan:?}: still easing a gap of {length} after {} ticks", t - length as i32);
            }
            player.receiver.publications.clear();
            let Some(now) = player.replay.displayed.as_ref().map(|body| (body.position, player.replay.predicted_tick())) else {
                assert!(t < -60, "he is not drawn at {t} of {length}");
                continue;
            };
            if let Some((was, tick)) = last {
                let (went, ticks) = (metres([was[0], 0., was[2]], [now.0[0], 0., now.0[2]]), now.1 - tick - f64::from(picture));
                if t == -60 { pace = went; }
                if t >= 0 {
                    if went - pace > worst.0 { worst = (went - pace, t - length as i32, ticks); }
                    skip = skip.max(ticks);
                    if went - pace > 0.1 || ticks > 2. { tale.push(format!("{}: {:.2} m {ticks:+} ticks", t - length as i32, went - pace)); }
                }
            }
            last = Some(now);
        }
        println!("\ntest poor-link {} {plan:?} drawn every {picture} ticks, silence of {length}: runs {pace:.3} m in a picture, furthest beyond it {:.2} m ({} ticks from its end), most ticks beyond its time {skip}: {}",
            family.as_str(), worst.0, worst.1, tale.join(", "));
        out.push((worst.0, skip));
    }
    drop(battle);
    let most = if picture > 2 { 1.1 } else { 0.5 };
    assert!(out.iter().all(|(metres, _)| *metres <= most),
        "{plan:?}, a picture every {picture}: {out:.2?} m beyond his run and ticks beyond its time, silences of {LENGTHS:?} ticks, at most {most:.2} m");
}

// Up to 36 ticks (600 ms) and in every row of `Unheard` the limits are what the game did before soldiers were stopped, and
// 5 cm. Stopping him may not make a short gap worse. At 45 ticks one correction takes the place of seven: it is larger than
// the largest of those, and smaller than all together. Without the stop a gap of 180 ticks moved him back by up to 23 m.
#[test]
fn a_2004_gap_both_ways_moves_him_little() {
    gaps(GameFamily::Swbf1, Plan::Silent, &[(24, 0.52, 1.30), (27, 0.52, 1.63), (30, 0.52, 1.96), (33, 0.68, 2.39), (36, 1.09, 2.71), (45, 2.55, 3.80), (60, 3.69, 5.64), (90, 4., 5.), (180, 4., 5.)]);
}
#[test]
fn a_2005_gap_both_ways_moves_him_little() {
    gaps(GameFamily::Swbf2, Plan::Silent, &[(24, 0.70, 1.70), (27, 0.70, 2.15), (30, 0.70, 2.60), (33, 0.75, 3.20), (36, 1.40, 3.65), (45, 3.50, 5.15), (60, 5.00, 7.70), (90, 4., 5.), (180, 4., 5.)]);
}
#[test]
fn a_2004_gap_from_him_to_the_server_moves_him_little() {
    gaps(GameFamily::Swbf1, Plan::Unheard, &[(24, 0.05, 0.05), (27, 0.21, 0.33), (30, 0.52, 0.98), (33, 0.52, 1.20), (36, 0.52, 1.63), (60, 0.52, 4.23), (180, 0.52, 17.23)]);
}
#[test]
fn a_2005_gap_from_him_to_the_server_moves_him_little() {
    gaps(GameFamily::Swbf2, Plan::Unheard, &[(24, 0.05, 0.05), (27, 0.22, 0.36), (30, 0.58, 1.25), (33, 0.70, 1.55), (36, 0.70, 2.15), (60, 0.70, 5.75), (180, 0.70, 23.75)]);
}
#[test]
fn a_2004_gap_from_the_server_to_him_moves_him_little() {
    gaps(GameFamily::Swbf1, Plan::Unseen, &[(24, 0.05, 0.05), (27, 0.05, 0.05), (30, 0.05, 0.05), (33, 0.05, 0.05), (36, 0.05, 0.05), (45, 0.54, 1.09), (60, 1.30, 2.93), (90, 4., 5.), (180, 4., 5.)]);
}
#[test]
fn a_2005_gap_from_the_server_to_him_moves_him_little() {
    gaps(GameFamily::Swbf2, Plan::Unseen, &[(24, 0.05, 0.05), (27, 0.05, 0.05), (30, 0.05, 0.05), (33, 0.05, 0.05), (36, 0.05, 0.05), (45, 0.76, 1.40), (60, 1.70, 3.95), (90, 4., 5.), (180, 4., 5.)]);
}

#[test]
fn a_2004_weapon_acts_once_for_each_press_around_a_gap_clean() { once_for_each_press(GameFamily::Swbf1, Plan::Clean); }
#[test]
fn a_2004_weapon_acts_once_for_each_press_around_a_gap_silent() { once_for_each_press(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2004_weapon_acts_once_for_each_press_around_a_gap_unheard() { once_for_each_press(GameFamily::Swbf1, Plan::Unheard); }
#[test]
fn a_2004_weapon_acts_once_for_each_press_around_a_gap_unseen() { once_for_each_press(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_weapon_acts_once_for_each_press_around_a_gap_clean() { once_for_each_press(GameFamily::Swbf2, Plan::Clean); }
#[test]
fn a_2005_weapon_acts_once_for_each_press_around_a_gap_silent() { once_for_each_press(GameFamily::Swbf2, Plan::Silent); }
#[test]
fn a_2005_weapon_acts_once_for_each_press_around_a_gap_unheard() { once_for_each_press(GameFamily::Swbf2, Plan::Unheard); }
#[test]
fn a_2005_weapon_acts_once_for_each_press_around_a_gap_unseen() { once_for_each_press(GameFamily::Swbf2, Plan::Unseen); }

#[test]
fn a_2004_press_made_in_a_gap_acts_once_silent() { press_in_the_gap(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2004_press_made_in_a_gap_acts_once_unheard() { press_in_the_gap(GameFamily::Swbf1, Plan::Unheard); }
#[test]
fn a_2004_press_made_in_a_gap_acts_once_unseen() { press_in_the_gap(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_press_made_in_a_gap_acts_once_silent() { press_in_the_gap(GameFamily::Swbf2, Plan::Silent); }
#[test]
fn a_2005_press_made_in_a_gap_acts_once_unheard() { press_in_the_gap(GameFamily::Swbf2, Plan::Unheard); }
#[test]
fn a_2005_press_made_in_a_gap_acts_once_unseen() { press_in_the_gap(GameFamily::Swbf2, Plan::Unseen); }
#[test]
fn a_2004_rifle_taken_in_a_gap_shows_each_round_once_silent() { rounds_in_the_gap(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2004_rifle_taken_in_a_gap_shows_each_round_once_unheard() { rounds_in_the_gap(GameFamily::Swbf1, Plan::Unheard); }
#[test]
fn a_2004_rifle_taken_in_a_gap_shows_each_round_once_unseen() { rounds_in_the_gap(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_rifle_taken_in_a_gap_shows_each_round_once_silent() { rounds_in_the_gap(GameFamily::Swbf2, Plan::Silent); }
#[test]
fn a_2005_rifle_taken_in_a_gap_shows_each_round_once_unheard() { rounds_in_the_gap(GameFamily::Swbf2, Plan::Unheard); }
#[test]
fn a_2005_rifle_taken_in_a_gap_shows_each_round_once_unseen() { rounds_in_the_gap(GameFamily::Swbf2, Plan::Unseen); }
#[test]
fn a_2004_rifle_held_through_a_gap_shows_what_the_server_fires_silent() { rounds_of_an_old_hold(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2004_rifle_held_through_a_gap_shows_what_the_server_fires_unheard() { rounds_of_an_old_hold(GameFamily::Swbf1, Plan::Unheard); }
#[test]
fn a_2004_rifle_held_through_a_gap_shows_what_the_server_fires_unseen() { rounds_of_an_old_hold(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_rifle_held_through_a_gap_shows_what_the_server_fires_silent() { rounds_of_an_old_hold(GameFamily::Swbf2, Plan::Silent); }
#[test]
fn a_2005_rifle_held_through_a_gap_shows_what_the_server_fires_unheard() { rounds_of_an_old_hold(GameFamily::Swbf2, Plan::Unheard); }
#[test]
fn a_2005_rifle_held_through_a_gap_shows_what_the_server_fires_unseen() { rounds_of_an_old_hold(GameFamily::Swbf2, Plan::Unseen); }

#[test]
fn a_2004_soldier_on_a_clean_link_is_where_the_server_has_him() { poor(GameFamily::Swbf1, Plan::Clean); }
#[test]
fn a_2005_soldier_on_a_clean_link_is_where_the_server_has_him() { poor(GameFamily::Swbf2, Plan::Clean); }

#[test]
fn a_2004_soldier_on_a_link_that_loses_one_packet_in_forty_is_never_pulled() { poor(GameFamily::Swbf1, Plan::Lossy); }
#[test]
fn a_2005_soldier_on_a_link_that_loses_one_packet_in_forty_is_never_pulled() { poor(GameFamily::Swbf2, Plan::Lossy); }

#[test]
fn a_2004_soldier_comes_through_two_seconds_of_silence() { poor(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2005_soldier_comes_through_two_seconds_of_silence() { poor(GameFamily::Swbf2, Plan::Silent); }

#[test]
fn a_2004_soldier_comes_through_two_seconds_in_which_the_server_does_not_hear_him() { poor(GameFamily::Swbf1, Plan::Unheard); }
#[test]
fn a_2005_soldier_comes_through_two_seconds_in_which_the_server_does_not_hear_him() { poor(GameFamily::Swbf2, Plan::Unheard); }

#[test]
fn a_2004_soldier_comes_through_two_seconds_in_which_he_does_not_hear_the_server() { poor(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_soldier_comes_through_two_seconds_in_which_he_does_not_hear_the_server() { poor(GameFamily::Swbf2, Plan::Unseen); }

#[test]
fn a_2004_soldier_is_not_moved_by_states_that_come_out_of_order() { poor(GameFamily::Swbf1, Plan::Shuffled); }
#[test]
fn a_2005_soldier_is_not_moved_by_states_that_come_out_of_order() { poor(GameFamily::Swbf2, Plan::Shuffled); }

#[test]
fn a_2004_screen_goes_on_evenly_after_a_silence() { even(GameFamily::Swbf1, Plan::Silent); }
#[test]
fn a_2005_screen_goes_on_evenly_after_a_silence() { even(GameFamily::Swbf2, Plan::Silent); }
#[test]
fn a_2004_screen_goes_on_evenly_after_he_has_not_heard_the_server() { even(GameFamily::Swbf1, Plan::Unseen); }
#[test]
fn a_2005_screen_goes_on_evenly_after_he_has_not_heard_the_server() { even(GameFamily::Swbf2, Plan::Unseen); }

#[test]
fn a_2004_runner_is_drawn_through_a_silence_at_60_pictures() { drawn(GameFamily::Swbf1, Plan::Silent, 1); }
#[test]
fn a_2004_runner_is_drawn_through_a_silence_at_30_pictures() { drawn(GameFamily::Swbf1, Plan::Silent, 2); }
#[test]
fn a_2004_runner_is_drawn_through_not_hearing_the_server_at_60_pictures() { drawn(GameFamily::Swbf1, Plan::Unseen, 1); }
#[test]
fn a_2004_runner_is_drawn_through_not_hearing_the_server_at_30_pictures() { drawn(GameFamily::Swbf1, Plan::Unseen, 2); }
#[test]
fn a_2005_runner_is_drawn_through_a_silence_at_60_pictures() { drawn(GameFamily::Swbf2, Plan::Silent, 1); }
#[test]
fn a_2005_runner_is_drawn_through_a_silence_at_30_pictures() { drawn(GameFamily::Swbf2, Plan::Silent, 2); }
#[test]
fn a_2005_runner_is_drawn_through_not_hearing_the_server_at_60_pictures() { drawn(GameFamily::Swbf2, Plan::Unseen, 1); }
#[test]
fn a_2005_runner_is_drawn_through_not_hearing_the_server_at_30_pictures() { drawn(GameFamily::Swbf2, Plan::Unseen, 2); }
#[test]
fn a_2004_runner_is_drawn_through_a_silence_at_15_pictures() { drawn(GameFamily::Swbf1, Plan::Silent, 4); }
#[test]
fn a_2004_runner_is_drawn_through_not_hearing_the_server_at_15_pictures() { drawn(GameFamily::Swbf1, Plan::Unseen, 4); }
#[test]
fn a_2005_runner_is_drawn_through_a_silence_at_15_pictures() { drawn(GameFamily::Swbf2, Plan::Silent, 4); }
#[test]
fn a_2005_runner_is_drawn_through_not_hearing_the_server_at_15_pictures() { drawn(GameFamily::Swbf2, Plan::Unseen, 4); }

// A client wakes with old packets still queued. An acknowledgement can give
// it the current server tick before its own position arrives.
fn resume_before_position(family: GameFamily, pause: u32) {
    let mut battle = begin(family, Arm::Automatic);
    for _ in 0..300 {
        battle.step(|_, _| Default::default());
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.receiver.publications.clear();
    }
    let mut position = battle.clients[0].replay.body.as_ref().unwrap().position;
    // Only the oldest packets fit while the client is asleep.
    for _ in 0..6 { battle.step_host(None); }
    let mut queued = std::mem::take(&mut battle.clients[0].to_client);
    for _ in 0..pause {
        battle.step_host(None);
        battle.clients[0].to_client.clear();
    }
    for row in &mut queued { row.0 = battle.now; }
    battle.clients[0].to_client = queued;
    battle.clients[0].states_lost_until = battle.now + 18. * TICK_MS;
    let (mut behind, mut moved) = (0f64, 0f64);
    for _ in 0..100 {
        battle.step(|_, _| (ClientCommand { held: 1 << ClientHeld::Forward as u8, ..Default::default() }, ClientLook::default()));
        let player = &mut battle.clients[0];
        player.sender.preview(&player.receiver);
        player.replay.frame(&player.receiver, &player.sender);
        player.replay.present(1., 1. / 60., &player.sender.history.loose, &player.receiver.own);
        player.receiver.publications.clear();
        let here = player.replay.displayed.as_ref().unwrap().position;
        behind = behind.max(player.receiver.latest - player.receiver.own.tick);
        moved = moved.max(metres(here, position));
        position = here;
    }
    let player = &battle.clients[0];
    let caught_up = player.replay.predicted_tick() >= player.receiver.latest && player.receiver.own.tick >= player.receiver.latest - 3.;
    drop(battle);
    println!("{family:?} pause {pause} ticks, position behind by {behind} ticks, largest step {moved:.3} m");
    assert!(caught_up, "the soldier must resume prediction");
    assert!(behind >= f64::from(pause), "fresh timing must arrive before the soldier: {behind}");
    assert!(moved < 1., "{family:?} moved {moved:.2} m in one frame");
}

#[test]
fn a_2004_timing_update_does_not_run_an_old_body_into_the_future() {
    for pause in [60, 120, 180, 420] { resume_before_position(GameFamily::Swbf1, pause); }
}
#[test]
fn a_2005_timing_update_does_not_run_an_old_body_into_the_future() {
    for pause in [60, 120, 180, 420] { resume_before_position(GameFamily::Swbf2, pause); }
}

/// The server stands still for two seconds and goes on where it was, so the tick the player estimates is far ahead for a
/// while. It takes a press made meanwhile or soon after, and he is shown every round of that hold.
fn stands_still(family: GameFamily) {
    const STALL: (u32, u32) = (120, 240);
    for from in [STALL.0 + 60, STALL.1 + 30, STALL.1 + 60] {
        let mut battle = begin(family, Arm::Automatic);
        let (mut begun, mut before) = (None::<u32>, None::<Truth>);
        let (mut fired, mut shown) = (Vec::new(), Vec::new());
        for step in 0..4000 {
            let t = begun.map_or(0, |begun| step - begun);
            if t > STALL.1 + 300 { break; }
            if begun.is_some() && (STALL.0..STALL.1).contains(&t) { battle.now += TICK_MS; } else { battle.step_host(Some(2. * WAY * TICK_MS)); }
            let mut c = ClientCommand::default();
            if begun.is_some() && t >= from { c.held = 1 << ClientHeld::Primary as u8; }
            if begun.is_some() && t == from { (c.actions, c.primary_count) = (1 << ClientAction::FirePrimary as u8, 1); }
            battle.step_clients(Some(2. * WAY * TICK_MS), |_, _| (c.clone(), ClientLook::default()));
            let now = truth(&battle.host, battle.clients[0].receiver.own.id as u32);
            let player = &mut battle.clients[0];
            player.sender.preview(&player.receiver);
            player.replay.frame(&player.receiver, &player.sender);
            player.receiver.publications.clear();
            if player.receiver.own.alive { begun.get_or_insert(step); }
            shown.extend(player.replay.shots.iter().map(|shot| shot.tick as u32));
            if let (Some(was), Some(now)) = (&before, &now) {
                if now.rounds[0] < was.rounds[0] { fired.push(battle.host.tick); }
            }
            before = now;
        }
        let end = battle.host.tick;
        drop(battle);
        fired.retain(|tick| *tick + ROUND_TRIP < end);
        println!("\ntest poor-link {} the server stood still, pressed at {from}: fired {fired:?} shown {shown:?}", family.as_str());
        assert!(fired.len() > 5, "{family:?}, pressed at {from}: fired at {fired:?}");
        // By number: the player's ticks run ahead of the server's until his estimate has caught up.
        assert!(shown.len() >= fired.len(), "{family:?}, pressed at {from}: fired at {fired:?}, shown at {shown:?}");
    }
}

#[test]
fn a_2004_player_is_shown_his_rounds_after_the_server_stood_still() { stands_still(GameFamily::Swbf1); }
#[test]
fn a_2005_player_is_shown_his_rounds_after_the_server_stood_still() { stands_still(GameFamily::Swbf2); }

/// Compares `probe_soldier_truth` against legacy `export(KIND_UNIT, 1)` across movement,
/// shooting, pack deployment, death, and respawn in both 2004 and 2005 battles.
pub(super) fn verify_probe_soldier_truth_matches_full_export() {
    fn legacy_truth(host: &bfe_server::world_worker::NativeWorldHost, id: u32) -> Option<Truth> {
        use bfe_sim::gen::BlockHeader as B;
        let block = host.context.export(u32::from(bfe_sim::gen::KIND_UNIT), 1).ok()?;
        let (stride, rows, heap_at) = (block[B::STRIDE] as usize, block[B::ROWS] as usize, block[B::HEAP] as usize);
        let heap = &block[heap_at..heap_at + block[B::HEAP_WORDS] as usize];
        (0..rows).find_map(|i| {
            let row = &block[B::WORDS + i * stride..B::WORDS + (i + 1) * stride];
            if row[0] as u32 != id { return None; }
            let mut unit = bfe_sim::gen::Unit::default();
            unit.take_full(row, heap);
            let bfe_sim::gen::UnitBody::Soldier(soldier) = &unit.soldier else { return None };
            let rounds = unit.combat.weapons.iter()
                .map(|w| if w.per_shot > 0. { (w.clip / w.per_shot).round() as i32 } else { 0 }).collect();
            let pack = unit.combat.weapons.iter().any(|w| w.deployed);
            unit.alive.then_some(Truth { life: unit.generation as u32, position: soldier.position, rounds, pack })
        })
    }
    for (family, weapon) in [(GameFamily::Swbf1, Arm::Automatic), (GameFamily::Swbf2, Arm::Pack)] {
        let mut battle = begin(family, weapon);
        let mut saw_alive = false;
        let mut saw_dead = false;
        let mut saw_fire_or_pack = false;
        for step in 0..320u32 {
            let mut cmd = ClientCommand::default();
            if (60..140).contains(&step) {
                cmd.held = 1 << ClientHeld::Forward as u8;
                if weapon == Arm::Pack {
                    cmd.held |= 1 << ClientHeld::Secondary as u8;
                    if step == 80 { cmd.actions = 1 << ClientAction::FireSecondary as u8; cmd.secondary_count = 1; }
                } else {
                    cmd.held |= 1 << ClientHeld::Primary as u8;
                    if step == 80 { cmd.actions = 1 << ClientAction::FirePrimary as u8; cmd.primary_count = 1; }
                }
            }
            if step == 180 {
                let p = &mut battle.clients[0];
                p.sender.request_suicide(&p.receiver);
            }
            battle.step_with_rtt(Some(2. * WAY * TICK_MS), |_, _| (cmd.clone(), ClientLook::default()));
            let id = battle.clients[0].receiver.own.id as u32;
            let expected = legacy_truth(&battle.host, id);
            let actual = truth(&battle.host, id);
            assert_eq!(actual, expected, "{family:?} step {step} mismatch");
            if let Some(t) = &actual {
                saw_alive = true;
                if t.pack || t.rounds.iter().any(|&r| r > 0) { saw_fire_or_pack = true; }
            } else if saw_alive {
                saw_dead = true;
            }
            battle.clients[0].receiver.publications.clear();
        }
        assert!(saw_alive && saw_dead && saw_fire_or_pack, "{family:?} did not cover alive/dead/weapons");
    }
}
