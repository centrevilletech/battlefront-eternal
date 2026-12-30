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
/// Silences of two seconds, about one every half minute, by tick of play.
const SILENCE: u32 = 120;
const SILENCES: [u32; 3] = [1200, 3000, 4800];
/// The length of a silence in the runs where the connection itself measures the round trip: a second and a half.
/// After more than two seconds the server no longer sends the old acknowledgement, so nothing could be measured wrongly.
const SHORTER: u32 = 90;
const RUN: u32 = 5400;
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
        self.ends.as_ref().map(|ends| ends.at[0].rtt)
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

/// The soldier in the server's own world after its newest tick.
struct Truth { life: u32, position: [f64; 3], rounds: Vec<i32> }

fn truth(host: &bfe_server::world_worker::NativeWorldHost, id: u32) -> Option<Truth> {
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
        // The rounds left in each magazine.
        let rounds = unit.combat.weapons.iter()
            .map(|w| if w.per_shot > 0. { (w.clip / w.per_shot).round() as i32 } else { 0 }).collect();
        unit.alive.then_some(Truth { life: unit.generation as u32, position: soldier.position, rounds })
    })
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

/// Gives every class of the test battle a rifle and a thrown charge. No round hits anyone.
fn arm(content: &std::path::Path) {
    let gun = serde_json::json!({"slot": 1, "weapon": "yard_rifle", "class": "yard_rifle", "base": "cannon", "ammo": 900, "channel": 0,
        "properties": [], "RoundsPerClip": "20", "ReloadTime": "1.5", "ShotDelay": "0.2",
        "ordnance": {"class": "yard_bolt", "base": "bolt", "properties": [], "Velocity": "150.0", "LifeSpan": "0.8", "MaxDamage": "1"}});
    let charge = serde_json::json!({"slot": 4, "weapon": "yard_charge", "class": "yard_charge", "base": "grenade", "ammo": 900, "channel": 1,
        "properties": [], "RoundsPerClip": "1", "ReloadTime": "0.5", "ShotDelay": "1.0", "OffhandWeapon": "1",
        "ordnance": {"class": "yard_charge_thrown", "base": "grenade", "properties": [], "Velocity": "20.0", "LifeSpan": "2.0", "MaxDamage": "1"}});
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
    // A burst while standing, one that starts before a jump and ends after it, and single rounds while running.
    let single = (860..890).contains(&s) || (970..1060).contains(&s);
    if [540, 800].contains(&s) || single && s.is_multiple_of(15) {
        c.actions |= press(ClientAction::FirePrimary);
        c.primary_count = 1;
    }
    if within(&[(540, 660), (800, 850)]) || single && s % 15 < 3 { c.held |= hold(ClientHeld::Primary); }
    if s == 768 {
        c.actions |= press(ClientAction::FireSecondary);
        c.secondary_count = 1;
    }
    if within(&[(768, 776)]) { c.held |= hold(ClientHeld::Secondary); }
    let turn = if within(&[(60, 200)]) { 6. } else if within(&[(560, 640)]) { -4. } else if within(&[(900, 1000)]) && s.is_multiple_of(3) { 9. } else { 0. };
    (c, ClientLook { x: turn, y: 0. })
}

/// The same script, with the trigger held past the end of each silence: in the first from before it began, in the second
/// from just after the link is back, before the first state has arrived.
const HOLDS: [(u32, u32); 2] = [(SILENCES[0] + SILENCE - SHORTER - 20, SILENCES[0] + SILENCE + 45), (SILENCES[1] + SILENCE + 2, SILENCES[1] + SILENCE + 47)];
fn script_with_holds(t: u32) -> (ClientCommand, ClientLook) {
    let (mut c, look) = script(t);
    if HOLDS.iter().any(|(from, to)| (*from..*to).contains(&t)) { c.held |= 1 << ClientHeld::Primary as u8; }
    if HOLDS.iter().any(|(from, _)| *from == t) {
        c.actions |= 1 << ClientAction::FirePrimary as u8;
        c.primary_count = 1;
    }
    (c, look)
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
    /// Rounds the server fired in the second after each silence.
    fired_after: [usize; 3],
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

/// `measured`: uses the round trip a real connection measures and silences of `SHORTER`, and stops after the second.
fn play(family: GameFamily, plan: Plan, measured: bool) -> Counted {
    let dir = std::env::temp_dir().join(format!("bfe-client-poor-link-{}-{plan:?}-{measured}-{}", family.as_str(), std::process::id()));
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
    arm(&content);
    let mut battle = SteppedBattle::start(&root, &entry, "off");
    if !battle.host.world_admitted {
        println!("\ntest poor-link {} refused: {}", family.as_str(), refusal(&content, entry.trim_start_matches("swbf1/").split(':').next().unwrap()));
        panic!("the server did not take the battle in");
    }
    battle.join(&root, &entry, "off", "one", true, true, WAY * TICK_MS, false);
    battle.clients[0].up_ms = WAY * TICK_MS;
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
        let (command, look) = if first.is_some() && alive && t < run { if measured { script_with_holds(t) } else { script(t) } } else { Default::default() };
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
    for (count, from) in out.fired_after.iter_mut().zip(SILENCES) {
        let back = first + from + SILENCE;
        *count = fired.iter().filter(|round| (back..back + 60).contains(&round.0)).count();
    }
    out.never_shown = open.into_iter().map(|(tick, hand)| (tick - first, hand)).collect();
    if let Some((lost, _)) = out.never_fired.first() {
        let near = |tick: u32| (tick - first).abs_diff(*lost) < 150;
        out.around.0 = shots.iter().filter(|shot| near(shot.0)).map(|(tick, _, [t, own])| [tick - first, *t, own.saturating_sub(first)]).collect();
        out.around.1 = fired.iter().filter(|round| near(round.0)).map(|round| round.0 - first).collect();
    }
    drop(battle);
    let _ = std::fs::remove_dir_all(&dir);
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
            // The server keeps moving him by the keys it has until it releases them half a second later. The client learns of
            // the silence at most one state after that, and is a round trip ahead by then. That is the largest error. In the
            // second silence he also turns, which the server cannot know if his packets are lost (`Silent`, `Unheard`). In
            // `Unheard` every state corrects him, so there are more but smaller corrections. In `Unseen` the server receives
            // everything and the client cannot tell, so he must stand in the commands he sends as well.
            let (most, ticks) = match (plan, i) {
                (Plan::Silent, 1) => (2, LETS_GO),
                (Plan::Unheard, 1) => (LETS_GO / TOLD + 1, ROUND_TRIP + TOLD),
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

/// After a silence his screen goes on at the same pace, because the silence is not measured as a longer round trip. A
/// trigger held as the link returns fires, and every round shown is one the server fired.
fn even(family: GameFamily, plan: Plan) {
    let counted = play(family, plan, true);
    println!("\ntest poor-link {} {plan:?} ticks his screen got ahead in the second after each silence {:?}", family.as_str(), counted.ahead);
    let after = |rounds: &[(u32, u32)]| -> Vec<u32> {
        rounds.iter().map(|round| round.0).filter(|t| SILENCES[..2].iter().any(|from| (from + SILENCE..from + SILENCE + 120).contains(t))).collect()
    };
    let (never_fired, never_shown) = (after(&counted.never_fired), after(&counted.never_shown));
    println!("test poor-link {} {plan:?} trigger held as the link returns: fired {:?} shown and never fired {never_fired:?} fired and never shown {never_shown:?}",
        family.as_str(), counted.fired_after);
    assert!(counted.fired_after[..2].iter().all(|rounds| *rounds >= 3), "{plan:?}: a trigger held as the link returned fired {:?}", counted.fired_after);
    assert!(never_fired.is_empty() && never_shown.is_empty(), "{plan:?}: shown and never fired {never_fired:?}, fired and never shown {never_shown:?}");
    assert!(counted.ahead.iter().all(|ahead| ahead.is_some_and(|ticks| ticks <= f64::from(TOLD))), "{plan:?}: {:?} ticks ahead", counted.ahead);
}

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
