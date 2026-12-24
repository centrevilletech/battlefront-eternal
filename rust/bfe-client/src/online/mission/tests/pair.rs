//! One world, two views: the observation an online client builds from what a
//! real server world sends it (`Mission::observe`) against the one the same
//! world gives a local client (`local::mission_view::History`), field by
//! field, tick by tick, in the launcher, alive and dead. The server's world
//! runs in this process (`NativeWorldHost`); the client is a real `Receiver`
//! fed the server's own messages and packets for its player.
use super::super::*;
use crate::local::mission_view::History;
use bfe_family::GameFamily;
use bfe_server::{udp_peer::INPUT_MAGIC, world_worker::NativeWorldHost};
use bfe_sim::wire::revisions::{self, Checks, Supports, Table, WRITES, WRITES_SPACE};
use bfe_test_gate::OPEN;
use std::collections::BTreeMap;

#[path = "../../../../../bfe-server/tests/common/mod.rs"]
mod common;

/// The parts of a HUD the observation reads: the player's spawn summary and
/// each unit life's roster slot, as the server sends them (a class's health
/// and a weapon's loadout come from the HUD's tables, which these comparisons
/// leave out).
#[derive(Default)]
struct Panel2005 {
    summary: HudOwnSummary,
    /// Per unit id: its life and its character's roster slot.
    units: std::collections::HashMap<u32, (u32, u16)>,
}
impl Panel for Panel2005 {
    fn summary(&self) -> &HudOwnSummary { &self.summary }
    fn health(&self, _: usize) -> f64 { 1. }
    fn loadout(&self, _: u32) -> Option<(Loadout, usize)> { None }
    fn unit_slot(&self, id: u32, generation: u32) -> Option<usize> {
        self.units.get(&id).filter(|(life, slot)| *life == generation && *slot != u16::MAX).map(|(_, slot)| usize::from(*slot))
    }
}
impl Panel2005 {
    fn read(&mut self, receiver: &Receiver) {
        for field in receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY)) {
            let bytes = &field.bytes[..field.length];
            if field.row[r::SCHEMA] == 3. && bytes.len() >= 24 {
                (self.summary.valid, self.summary.team, self.summary.phase, self.summary.ended) = (true, bytes[8], bytes[9], bytes[15] != 0);
                self.summary.dead_time = f64::from_le_bytes(bytes[16..24].try_into().unwrap());
            } else if field.row[r::SCHEMA] == 6. {
                if let Some((id, slot)) = crate::online::hud_feed::unit_slot(&field.row, bytes) {
                    self.units.insert(id, (field.row[r::GENERATION] as u32, slot));
                }
            }
        }
    }
}

/// What the player does on one tick: the codes he holds, his look (the
/// total turned, as a client sends it), edges as (kind, payload) and, in a
/// craft or a chair, his flight controls.
#[derive(Clone, Default)]
struct Act {
    held: Vec<usize>,
    look: [f64; 2],
    edges: Vec<(u8, Vec<u8>)>,
    pilot: Option<bfe_sim::space::local::PilotControls>,
}

/// One 2005 input packet as a client sends it: for `tick` of a life, its
/// sequence, the codes held, the look, `edges` as (id, kind, payload), the
/// newest state it has (`ack`, epoch and tick), and in a craft its controls.
#[allow(clippy::too_many_arguments)]
fn input_packet(epoch: u32, generation: u32, sequence: u32, tick: u32, act: &Act, edges: &[(u32, u8, Vec<u8>)], ack: Option<(u16, u32)>) -> Vec<u8> {
    use bfe_sim::wire::revisions::{write_section, Section, PILOT};
    use bfe_sim::wire::space::{write_pilot_entries, PilotEntry, REVISION};
    let mut bytes = INPUT_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&epoch.to_le_bytes());
    bytes.extend_from_slice(&generation.to_le_bytes());
    bytes.extend_from_slice(&[1, 1, edges.len() as u8, u8::from(ack.is_some()) | (u8::from(act.pilot.is_some()) << 1)]);
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&1.0f64.to_le_bytes());
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend_from_slice(&tick.to_le_bytes());
    bytes.push(0);
    let mut mask = [0u8; 16];
    for &held in &act.held {
        mask[held / 8] |= 1 << (held % 8);
    }
    bytes.extend_from_slice(&mask);
    bytes.extend_from_slice(&act.look[0].to_le_bytes());
    bytes.extend_from_slice(&act.look[1].to_le_bytes());
    for (id, kind, payload) in edges {
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.push(*kind);
        bytes.extend_from_slice(payload);
    }
    if let Some((epoch, tick)) = ack {
        bytes.extend_from_slice(&epoch.to_le_bytes());
        bytes.extend_from_slice(&tick.to_le_bytes());
    }
    if let Some(controls) = act.pilot {
        let mut entries = Vec::new();
        write_pilot_entries(&[PilotEntry { sequence, controls }], &mut entries).unwrap();
        write_section(&[Section { kind: PILOT, revision: REVISION, body: &entries }], &mut bytes).unwrap();
    }
    bytes
}

/// The server's world and one client of it, a tick at a time.
struct Pair {
    host: NativeWorldHost,
    receiver: Box<Receiver>,
    replay: Replay,
    panel: Panel2005,
    /// The local view of the same world: a conquest mission has none until its script has run.
    history: Option<History>,
    now: f64,
    life: u32,
    edge: u32,
    sequence: u32,
    class: String,
}

impl Pair {
    fn start(root: &std::path::Path, query: &str, bare_map: &str) -> Self {
        let host = NativeWorldHost::load_battle(root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
        Self::join(host, root, query, bare_map, 1000.)
    }

    /// A client joining `host`'s battle at `now` (ms) with a receiver of its
    /// own, as a client makes one for every battle it joins.
    fn join(host: NativeWorldHost, root: &std::path::Path, query: &str, bare_map: &str, now: f64) -> Self {
        Self::join_as(host, root, query, bare_map, now, false)
    }

    /// `join`, the receiver made from the server's own registry where `server_registry` is set: for a battle whose
    /// registry the client's content cannot yet make (a mission with ground craft), so what the server publishes can
    /// still be read.
    fn join_as(mut host: NativeWorldHost, root: &std::path::Path, query: &str, bare_map: &str, now: f64, server_registry: bool) -> Self {
        let content_query = bfe_family::swbf2::content_query(query, bare_map).unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let folder = GameFamily::Swbf2.content_dir(root);
        let content = crate::scene::Scene::online_content_swbf2(&folder, bare_map, &content_query, textures, None).unwrap();
        let replay = Replay::new(&content).unwrap();
        let defs = content.defs().unwrap();
        let descriptor = if server_registry { host.registry_descriptor.clone() } else { crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2) };
        let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf2, &content.content.battle.map_data).unwrap();
        let mut receiver = Box::new(Receiver::with_bounds(descriptor, bounds));
        receiver.clock = crate::online::clock::Clock::online();
        receiver.control_family = GameFamily::Swbf2;
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, bounds)));
        }
        // The match plan a client implementing this build's records makes of the server's table.
        let table = Table::of(if host.has_space() { WRITES_SPACE } else { WRITES });
        let plan = revisions::plan(&table, &Supports::of(revisions::SUPPORTS)).unwrap();
        receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), replay.swbf2_classes.clone())));
        receiver.swbf2_plan = Some(plan.clone());
        let text = |receiver: &mut Receiver, value: serde_json::Value| receiver.message(true, &serde_json::to_vec(&value).unwrap(), now);
        // As the server meets a player: the registry, the admission, the plan, the welcome.
        text(&mut receiver, host.registry_message());
        let welcome = host.add_player("one", "One", false, false, true).unwrap();
        host.set_plan("one", Some(plan));
        text(&mut receiver, host.welcome_message(&serde_json::json!({}), "server", &welcome));
        host.handle_start("one", now);
        assert_eq!(receiver.error(), None);
        let history = host.context.owned(|w| History::admit(w)).unwrap();
        Self { host, receiver, replay, panel: Panel2005::default(), history, now, life: welcome.generation, edge: 0, sequence: 0, class: welcome.class_name }
    }

    /// One tick: the player's input, the server's step, what it sends him, and
    /// both views of the tick.
    fn turn(&mut self, held: &[usize], edges: Vec<(u8, Vec<u8>)>) {
        self.act(&Act { held: held.to_vec(), edges, ..Default::default() });
    }

    fn act(&mut self, act: &Act) {
        let edges: Vec<_> = act.edges.iter().map(|(kind, payload)| { self.edge += 1; (self.edge, *kind, payload.clone()) }).collect();
        self.sequence += 1;
        // He says which state he has, as a client does with every input.
        let ack = (self.receiver.latest > 0.).then(|| (self.host.epoch as u16, self.receiver.latest as u32));
        let packet = input_packet(self.host.epoch, self.life, self.sequence, self.host.tick + 1, act, &edges, ack);
        self.host.handle_input("one", &packet, self.now);
        self.now += 1000. / 60.;
        // His transport link, as the server's loop reports it each tick: the
        // roster calls a character attached to one a player.
        let native = self.host.native_by_client["one"];
        self.host.links.clear();
        self.host.links.push(bfe_sim::gen::WirePublicationLink { id: native, discarded_actions: 0., rtt: 40., has_kind: true,
            relay: false, has_family: true, family_six: false });
        let publication = self.host.step(self.now, (1_700_000_000_000. + self.now) as _).unwrap().unwrap();
        assert!(publication.faults.is_empty(), "{:?}", publication.faults);
        let now = self.now;
        // His combat records first (the damage feedback among them), as the
        // server's loop sends them. (Its input receipts would move this
        // client's clock off the publication it is set against: left out, as
        // they always were here.)
        for event in publication.events.iter().filter(|e| e.peer_id == "one" && e.message["type"] == "gameplay-events") {
            self.receiver.message(true, &serde_json::to_vec(&event.message).unwrap(), now);
        }
        for own in publication.own_packets.iter().filter(|p| p.peer_id == "one") {
            self.receiver.message(false, &own.bytes, now);
        }
        for part in publication.shared.iter().filter(|g| g.clients.iter().any(|c| c == "one")).flat_map(|g| &g.parts) {
            self.receiver.message(false, part, now);
        }
        let receiver = &mut self.receiver;
        self.host.send_notices(|peer, bytes| {
            if peer == "one" { receiver.message(true, bytes, now); }
            true
        });
        assert_eq!(self.receiver.error(), None);
        // A new life counts its edges from one again, as a client does.
        if self.receiver.own.alive && self.receiver.own.generation as u32 != self.life {
            (self.life, self.edge) = (self.receiver.own.generation as u32, 0);
        }
        self.panel.read(&self.receiver);
        self.receiver.observe_mission(&self.panel, &self.replay);
        self.receiver.publications.clear();
        let tick = self.host.tick;
        if self.history.is_none() { self.history = self.host.context.owned(|w| History::admit(w)).unwrap(); }
        if let Some(history) = self.history.as_mut() { self.host.context.owned(|w| history.sample(w, tick)).unwrap(); }
    }
}

/// What a player of `team` is shown of the world, where the two views say it
/// in their own ways: a local view keeps every team's notices and names the
/// team, the server sends a player his own and everyone's, unnamed; and the
/// server's world keeps the character it was admitted with, which no peer
/// plays: the world calls it human, the wire (no one attached) does not. The
/// one player here is `own`; every other human of this world is that one.
#[derive(Clone, Copy)]
struct Seen {
    team: i32,
    own: Option<usize>,
}

/// The notices a view shows, oldest first, with the tick each stops at.
fn notices(o: &Observation, seen: Option<Seen>) -> Vec<(u32, String)> {
    let heard = |team: Option<i32>| seen.is_none_or(|seen| team.is_none_or(|team| team == seen.team));
    o.notices.iter().filter_map(|n| match n.value {
        Notice::Message { team, key } => heard(team).then(|| format!("message {key}")),
        Notice::Voice { team, sound } => heard(team).then(|| format!("voice {sound}")),
        // A kill by an unmanned ship gun names the gun in both views: the
        // local one from its world, the online one from the kill cue's gun.
        Notice::Kill { killer, victim, weapon } => Some(format!("kill {:?} {:?} {weapon}",
            killer.map(|k| (k.slot, k.human, k.class)), (victim.slot, victim.human, victim.class))),
    }.map(|text| (n.until, text))).collect()
}

/// Every field both views must agree on, as text, keyed by its name; `seen`
/// is given for the local view only.
fn shared(o: &Observation, seen: Option<Seen>) -> BTreeMap<&'static str, String> {
    let mut f = BTreeMap::new();
    f.insert("tick", o.tick.to_string());
    f.insert("score", format!("{:?} {:?} {:?} {} {} {}", o.score.teams, o.score.target, o.score.outcome, o.score.over, o.score.game_over, o.score.finished));
    f.insert("show_points", format!("{:?}", o.show_points));
    f.insert("reinforcements", format!("{:?}", o.reinforcements));
    f.insert("map_hidden", o.map_hidden.to_string());
    f.insert("posts_hidden", o.posts_hidden.to_string());
    f.insert("timer", format!("{:?}", o.timer.map(|(name, due)| (name.to_string(), due))));
    f.insert("class_room", format!("{:?}", o.class_room));
    f.insert("admission", format!("{:?}", o.admission.teams.iter().map(|t| (t.name.clone(), t.icon.clone(), t.classes.clone())).collect::<Vec<_>>()));
    f.insert("objectives", format!("{:?}", o.objectives.iter().map(|g| (g.id, g.team, g.key.to_string(), g.complete)).collect::<Vec<_>>()));
    // Points are looked up by slot: their order says nothing.
    let mut personal = o.personal.clone();
    personal.sort_unstable();
    f.insert("personal", format!("{personal:?}"));
    let attached = |slot: usize| seen.is_none_or(|seen| seen.own == Some(slot));
    f.insert("roster", format!("{:?}", o.roster.iter().map(|p| p.map(|p| (p.slot, p.human && attached(p.slot), p.class))).collect::<Vec<_>>()));
    f.insert("notices", format!("{:?}", notices(o, seen)));
    // The hit marker: the tick of his last hit and whether it was critical.
    f.insert("hit_marker", format!("{:?}", o.hit_marker));
    // His power lock: whom, on which team, as which participant and class,
    // and the size of its sphere (its place and health are set against each
    // other within a margin, `lock`; how far it was a tick before is the
    // local view's alone, the wire's state is every third tick).
    f.insert("locked", format!("{:?}", o.locked.map(|l| (l.life.slot, l.life.generation, l.team,
        l.participant.map(|p| (p.slot, p.human && attached(p.slot), p.class)), l.class, l.now.radius))));
    f
}

/// Where a view draws his power lock and the health it shows on it.
fn lock(o: &Observation) -> Option<([f64; 3], f32)> {
    o.locked.map(|l| (l.now.center, l.now.health))
}

/// Where two views disagree about the bodies on the battlefield, if they do:
/// the same lives, each on the same team, alive or not and his own or not
/// alike, within 5 cm of the same place and with the same health to half a
/// point. A life the host begins after its world's step is in the local view
/// from the next tick (its lives are counted at the end of the step) and on
/// the wire from this one: an online body the local view lacks must be in its
/// view of the next tick (`next`), as it is there. Two moments of a Space
/// battle are counted in `moments`, not differences: a soldier stepping into a
/// craft's seat, whom the local view moves to the seat in the tick before he
/// leaves the battlefield and the wire leaves where he stood (within 1 m, and
/// gone from the local view of the next tick); and the player's own body for
/// the publication after his craft is destroyed, which his correction calls
/// dying where the local world has no body of him (dead, his own). A life's
/// first step, between where the wire has it and where the local view first
/// does, is counted too.
fn bodies_differ(local: &[Body], online: &[Body], next: Option<&[Body]>, moments: &mut [u32; 3]) -> Option<String> {
    let key = |b: &Body| (b.life.slot, b.life.generation);
    let alike = |a: &Body, b: &Body| {
        let apart = ((a.now.position[0] - b.now.position[0]).powi(2) + (a.now.position[1] - b.now.position[1]).powi(2)).sqrt();
        (a.team == b.team && a.alive == b.alive && a.human == b.human && apart <= 0.05 && (a.now.health - b.now.health).abs() <= 0.5)
            .then_some(()).ok_or_else(|| format!("{:?} t{} {} {} at {:?} h{} | t{} {} {} at {:?} h{} ({apart:.3} m apart)", key(a),
                a.team, a.alive, a.human, a.now.position, a.now.health, b.team, b.alive, b.human, b.now.position, b.now.health))
    };
    let leaves = |b: &Body| next.is_some_and(|next| !next.iter().any(|a| key(a) == key(b)));
    for b in online {
        // A life that begins this tick: the wire has it where the host placed
        // it, the local view from the next tick, after its first step (up to
        // a metre on, as a Space hangar's spawn moves it).
        if !local.iter().any(|a| key(a) == key(b)) {
            if let Some(a) = next.and_then(|next| next.iter().find(|a| key(a) == key(b))) {
                let apart = ((a.now.position[0] - b.now.position[0]).powi(2) + (a.now.position[1] - b.now.position[1]).powi(2)).sqrt();
                if alike(a, b).is_err() {
                    if apart <= 1. && a.team == b.team && a.alive == b.alive && a.human == b.human { moments[2] += 1; } else { return alike(a, b).err(); }
                }
                continue;
            }
        }
        let seen = local.iter().find(|a| key(a) == key(b));
        match seen {
            Some(a) => if let Err(why) = alike(a, b) {
                let apart = ((a.now.position[0] - b.now.position[0]).powi(2) + (a.now.position[1] - b.now.position[1]).powi(2)).sqrt();
                if apart <= 1. && a.alive && b.alive && leaves(b) {
                    moments[0] += 1;
                } else {
                    return Some(why);
                }
            },
            None if b.human && !b.alive => moments[1] += 1,
            None => return Some(format!("{:?} online only: t{} {} {} at {:?} h{}", key(b), b.team, b.alive, b.human, b.now.position, b.now.health)),
        }
    }
    local.iter().find(|a| !online.iter().any(|b| key(a) == key(b))).map(|a| format!("{:?} local only", key(a)))
}

/// What one tick showed: the local view's fields, notices and bodies.
struct Local {
    fields: BTreeMap<&'static str, String>,
    notices: Vec<(u32, String)>,
    bodies: Vec<Body>,
    systems: Vec<String>,
    lock: Option<([f64; 3], f32)>,
}

/// What the online view showed at one tick of the server, and the tick of
/// the state it was made from.
struct Online {
    at: u32,
    of: u32,
    fields: BTreeMap<&'static str, String>,
    bodies: Vec<Body>,
    systems: Vec<String>,
    roster: bool,
    lock: Option<([f64; 3], f32)>,
}

/// Each critical system as a view shows it, and the pictures of the ships.
fn systems(o: &Observation) -> Vec<String> {
    o.systems.iter().map(|s| format!("{} {:?}", s.name, s.state)).chain([format!("{:?}", o.ships)]).collect()
}

/// Both views of one battle, tick by tick, judged at the end: per field, the
/// ticks at which they differed. The server publishes every third tick: each
/// online view is set against the local view of the tick it was published at.
#[derive(Default)]
struct Judge {
    local: BTreeMap<u32, Local>,
    online: Vec<Online>,
}

impl Judge {
    fn see(&mut self, pair: &Pair) {
        let seen = Seen { team: pair.host.player_team("one").unwrap() as i32, own: pair.receiver.roster.local };
        let view = &pair.history.as_ref().expect("a scripted battle has a mission view").current;
        self.local.insert(view.tick, Local { fields: shared(view, Some(seen)), notices: notices(view, Some(seen)), bodies: view.bodies.clone(),
            systems: systems(view), lock: lock(view) });
        let Some(online) = pair.receiver.mission_view.as_deref() else { return };
        self.online.push(Online { at: pair.host.tick, of: online.tick, fields: shared(online, None), bodies: online.bodies.clone(),
            systems: systems(online), roster: pair.receiver.roster.rows().next().is_some(), lock: lock(online) });
    }

    /// Per field, the ticks at which the views differed, with both values.
    fn differ(&self) -> (BTreeMap<&'static str, Vec<(u32, String, String)>>, u32, [u32; 3]) {
        let mut differ: BTreeMap<&'static str, Vec<(u32, String, String)>> = BTreeMap::new();
        let (mut compared, mut moments) = (0, [0; 3]);
        for online in &self.online {
            let (Some(then), Some(now)) = (self.local.get(&online.of), self.local.get(&online.at)) else { continue };
            let mut local = then.fields.clone();
            // A notice is a message, not state: it comes as soon as it is
            // posted, ahead of the state it is set against, and goes with
            // that state's tick.
            let posted_after = online.of + bfe_sim::wire::mission::NOTICE_TICKS;
            let heard: Vec<_> = then.notices.iter().chain(now.notices.iter().filter(|(until, _)| *until > posted_after)).collect();
            local.insert("notices", format!("{heard:?}"));
            // The roster's first rows come a moment after the match state: the
            // joining player has none for those few ticks, never more than half
            // a second.
            if !online.roster {
                assert!(online.at < 30, "no roster half a second after joining");
                local.remove("roster");
            }
            let next = self.local.get(&(online.of + 1)).map(|next| next.bodies.as_slice());
            if let Some(why) = bodies_differ(&then.bodies, &online.bodies, next, &mut moments) {
                differ.entry("bodies").or_default().push((online.at, why, String::new()));
            }
            // A system's record goes out once every 12 ticks while it changes
            // (`SYSTEM_SCHEMA`'s cadence): each system online is as the local
            // view showed it at most that long before.
            let cadence = (0..=12).filter_map(|back| online.of.checked_sub(back).and_then(|at| self.local.get(&at)));
            let shown: Vec<_> = cadence.collect();
            if online.systems.len() != then.systems.len()
                || online.systems.iter().enumerate().any(|(i, system)| !shown.iter().any(|l| l.systems.get(i) == Some(system))) {
                differ.entry("systems").or_default().push((online.at, format!("{:?}", then.systems), format!("{:?}", online.systems)));
            }
            // His lock drawn within 5 cm of the same place, with the same
            // health to half a point.
            let near = |(a, h): ([f64; 3], f32), (b, g): ([f64; 3], f32)| {
                ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt() <= 0.05 && (h - g).abs() <= 0.5
            };
            let alike = match (then.lock, online.lock) {
                (Some(a), Some(b)) => near(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            if !alike {
                differ.entry("lock").or_default().push((online.at, format!("{:?}", then.lock), format!("{:?}", online.lock)));
            }
            for (name, value) in &local {
                if online.fields.get(name) != Some(value) {
                    differ.entry(name).or_default().push((online.at, value.clone(), online.fields.get(name).cloned().unwrap_or_default()));
                }
            }
            compared += 1;
        }
        (differ, compared, moments)
    }

    /// What the local view showed of the three things the wire now carries
    /// for the 2005 HUD: ticks with a hit marker, with a critical one, with a
    /// power lock, the lock values, and kills by an unmanned ship gun.
    fn shown(&self) -> [usize; 5] {
        let marked = |critical: bool| self.local.values().filter(|l| l.fields.get("hit_marker").is_some_and(|m| m.contains(&format!("critical: {critical}")))).count();
        let locked = self.local.values().filter(|l| l.lock.is_some()).count();
        let targets = self.local.values().filter_map(|l| l.fields.get("locked")).filter(|l| *l != "None").collect::<std::collections::BTreeSet<_>>().len();
        let guns = self.local.values().flat_map(|l| &l.notices)
            .filter(|(_, n)| n.starts_with("kill None") && n.contains(crate::local::mission_view::AUTO_TURRET_KEY)).collect::<std::collections::BTreeSet<_>>().len();
        [marked(false) + marked(true), marked(true), locked, targets, guns]
    }

    /// Prints what differed and fails if anything did, or if the views were
    /// not both there for at least `ticks`.
    fn verdict(&self, ticks: u32) {
        let (differ, compared, moments) = self.differ();
        for (name, rows) in &differ {
            let (tick, local, online) = &rows[0];
            eprintln!("DIFFER {name}: {} ticks, first at {tick}: local {local} | online {online}", rows.len());
            let (tick, local, online) = &rows[rows.len() - 1];
            eprintln!("DIFFER-LAST {name}: at {tick}: local {local} | online {online}");
            eprintln!("DIFFER-TICKS {name}: {:?}", rows.iter().map(|r| r.0).collect::<Vec<_>>());
        }
        // What the run showed, so a pass says what it covered.
        let values = |name: &str| self.local.values().filter_map(|l| l.fields.get(name)).collect::<std::collections::BTreeSet<_>>().len();
        let kills: std::collections::BTreeSet<_> = self.local.values().flat_map(|l| &l.notices).filter(|(_, n)| n.starts_with("kill")).collect();
        let [marked, critical, locked, targets, guns] = self.shown();
        eprintln!("GUNS {guns} kills by an unmanned ship gun, named in both views");
        eprintln!("MARKED {marked} ticks with a hit marker, {critical} with a critical one; LOCKED {locked} ticks on {targets} lock values");
        let lives: std::collections::BTreeSet<_> = self.local.values().flat_map(|l| &l.bodies).map(|b| (b.life.slot, b.life.generation)).collect();
        let systems = self.local.values().map(|l| &l.systems).collect::<std::collections::BTreeSet<_>>().len();
        eprintln!("COVERED {} kills heard, {} lives, {} class room values, {} score values, {} objective values, {systems} system values, {} reinforcement values",
            kills.len(), lives.len(), values("class_room"), values("score"), values("objectives"), values("reinforcements"));
        eprintln!("MOMENTS {} ticks of a soldier stepping into a craft's seat, {} of his own body after his craft was destroyed, {} of a life's first step",
            moments[0], moments[1], moments[2]);
        eprintln!("COMPARED {compared} ticks");
        assert!(moments[0] <= 30 && moments[1] <= 3 && moments[2] <= 30, "only moments, never a state: {moments:?}");
        assert!(compared >= ticks, "both views were there for the run: {compared}");
        assert!(differ.is_empty(), "the views differ in {:?}", differ.keys().collect::<Vec<_>>());
    }
}

/// A fighting player's own state: his look's total, the tick of his last lock
/// press, where he stood a second ago, and the ticks left of a detour round
/// a wall and its side.
#[derive(Default)]
struct Fighter {
    look: [f64; 2],
    pressed: Option<u32>,
    stood: [f64; 3],
    detour: u32,
    side: f64,
}

/// What a fighting player does on one tick: turns toward the nearest living
/// enemy and walks at him while he is far (where a wall stops him, a second
/// and a half at right angles to his way, each time on the other side), taps
/// his trigger five times a second once in range, aimed from the enemy's chest
/// up to his head by turns as a client's fire edge aims, and, holding no power
/// lock, presses for one every second.
fn fight(pair: &Pair, fighter: &mut Fighter, tick: u32) -> Act {
    let codes = bfe_transport::layout::SWBF2_INPUT_CODES;
    let (forward, trigger) = (codes.iter().position(|c| *c == "KeyW").unwrap(), codes.iter().position(|c| *c == "Mouse0").unwrap());
    let lock = bfe_transport::layout::SWBF2_INPUT_ACTIONS.iter().position(|a| *a == "targetLock").unwrap() as u8;
    let own = &pair.receiver.own;
    let team = pair.host.player_team("one").unwrap_or(0.);
    let target = pair.receiver.active().filter(|row| own.alive && row[r::KIND] == f64::from(k::SOLDIER) && row[r::HEALTH] > 0.
            && row[r::TEAM] != 0. && row[r::TEAM] != team)
        .map(|row| {
            let at = [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]];
            (at, (at[0] - own.position[0]).hypot(at[2] - own.position[2]))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let mut act = Act { look: fighter.look, ..Default::default() };
    let Some((at, distance)) = target else { return act };
    let at = [at[0], at[2]];
    if tick % 60 == 0 {
        let moved = (own.position[0] - fighter.stood[0]).hypot(own.position[2] - fighter.stood[2]);
        if fighter.detour == 0 && distance > 8. && moved < 0.5 {
            fighter.side = if fighter.side > 0. { -1. } else { 1. };
            fighter.detour = 90;
        }
        fighter.stood = own.position;
    }
    let off = if fighter.detour > 0 { fighter.side * std::f64::consts::FRAC_PI_2 } else { 0. };
    fighter.detour = fighter.detour.saturating_sub(1);
    let (dx, dz) = (at[0] - own.position[0], at[1] - own.position[2]);
    let mut turn = dx.atan2(dz) + off - own.yaw;
    while turn > std::f64::consts::PI { turn -= std::f64::consts::TAU; }
    while turn < -std::f64::consts::PI { turn += std::f64::consts::TAU; }
    fighter.look[0] += (-turn * 120.).clamp(-80., 80.);
    act.look = fighter.look;
    if distance > 8. { act.held.push(forward); }
    if distance < 40. && off == 0. && tick % 12 < 2 {
        // A tap: pressed on one tick, released on the next.
        let pressed = tick % 12 == 0;
        // From the chest up to the head by turns: a hit on the head is critical.
        let height = [1., 1.5, 1.7, 1.85][(tick / 12 % 4) as usize];
        let rise = target.map_or(0., |(at, _)| at[1] + height - (own.position[1] + 1.6));
        let mut edge = vec![u8::from(pressed) << 1];
        for value in [pair.receiver.latest, dx.atan2(dz), rise.atan2(distance)] {
            edge.extend_from_slice(&value.to_le_bytes());
        }
        act.edges.push((1, edge));
        if pressed { act.held.push(trigger); }
    }
    if distance < 30. && own.power_lock.is_none() && fighter.pressed.is_none_or(|at| tick >= at + 60) {
        act.edges.push((0, vec![lock]));
        fighter.pressed = Some(tick);
    }
    act
}

/// One player of `query` through the launcher (`launcher` ticks), a life
/// walking forward (`walk`), his own death and the launcher again (`dead`),
/// and a second life fighting the nearest enemy (`fight`), as long as the
/// battle lets him.
fn play_soldier(root: &std::path::Path, query: &str, bare_map: &str, (launcher, walk, dead, fighting): (u32, u32, u32, u32)) -> Judge {
    let mut pair = Pair::start(root, query, bare_map);
    let classes = pair.host.registry_descriptor["classes"].as_array().unwrap().clone();
    let class_id = |name: &str| classes.iter().find(|entry| entry[1].as_str() == Some(name)).unwrap()[0].as_u64().unwrap() as u16;
    let welcome_class = pair.class.clone();
    let forward = bfe_transport::layout::SWBF2_INPUT_CODES.iter().position(|c| *c == "KeyW").unwrap();
    let mut judge = Judge::default();
    for _ in 0..launcher {
        pair.turn(&[], vec![]);
        judge.see(&pair);
    }
    pair.turn(&[], vec![(3, [class_id(&welcome_class).to_le_bytes(), 0u16.to_le_bytes()].concat())]);
    for _ in 0..walk {
        pair.turn(&[forward], vec![]);
        judge.see(&pair);
    }
    pair.turn(&[], vec![(4, vec![])]);
    for _ in 0..dead {
        pair.turn(&[], vec![]);
        judge.see(&pair);
    }
    if fighting > 0 {
        pair.turn(&[], vec![(3, [class_id(&welcome_class).to_le_bytes(), 0u16.to_le_bytes()].concat())]);
        let mut fighter = Fighter::default();
        for tick in 0..fighting {
            let act = fight(&pair, &mut fighter, tick);
            pair.act(&act);
            judge.see(&pair);
        }
    }
    judge
}

/// `ticks` of a battle no one has joined, as a server steps it: from `now` (ms).
fn idle(host: &mut NativeWorldHost, now: &mut f64, ticks: u32) {
    for _ in 0..ticks {
        *now += 1000. / 60.;
        host.links.clear();
        let publication = host.step(*now, (1_700_000_000_000. + *now) as _).unwrap();
        assert!(publication.is_none_or(|p| p.faults.is_empty()));
    }
}

// Two battles in rotation, as a dedicated server plays them: one with its
// player, then the next, admitted when the announced delay is over and
// ticking alone while he probes it and sits through his loading screen; its
// load announces its opening hint, whose 5 s are over before he can arrive.
// He joins it as a client joins every battle, with a receiver of its own (the
// first battle's refuses another battle's registry: a mission never outlives
// its battle), and is shown the second battle's opening hint from his
// arrival, for its span. The gap here is 6 s: past the hint's 5 s (a real
// one is longer, the loading screen alone is 13.5 s) and before this fixture
// battle's own end (its winch reaches the score limit at 7.5 s).
#[test]
fn a_player_rotated_to_the_next_battle_is_shown_its_opening() {
    let dir = std::env::temp_dir().join(format!("bfe-pair-rotation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let query = "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli";
    let hint = |pair: &Pair| pair.receiver.mission_view.as_deref()
        // Current: the message list keeps a notice on after its span.
        .is_some_and(|o| notices(o, None).iter().any(|(until, n)| *until > o.tick && n.starts_with("message") && n.contains("belfry.hint")));
    let mut first = Pair::start(&root, query, "yard");
    let mut shown = 0;
    for _ in 0..120 {
        first.turn(&[], vec![]);
        shown += u32::from(hint(&first));
    }
    assert!(shown > 100, "battle one's opening hint: {shown}");
    let mut second = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
    let mut now = first.now;
    idle(&mut second, &mut now, 6 * 60);
    let receiver = &mut first.receiver;
    receiver.message(true, &serde_json::to_vec(&second.registry_message()).unwrap(), now);
    assert_eq!(receiver.error().as_deref(), Some("duplicate entity registry"));
    let mut pair = Pair::join(second, &root, query, "yard", now);
    let arrived = pair.host.tick;
    let mut shown = Vec::new();
    for _ in 0..bfe_sim::wire::mission::NOTICE_TICKS + 60 {
        pair.turn(&[], vec![]);
        if hint(&pair) { shown.push(pair.host.tick - arrived); }
    }
    let _ = std::fs::remove_dir_all(&dir);
    eprintln!("ROTATION arrived at tick {arrived}; the opening hint shown {} ticks, from {:?} to {:?} after", shown.len(), shown.first(), shown.last());
    assert!(arrived > bfe_sim::wire::mission::NOTICE_TICKS + 1, "he arrived after the hint's first span: {arrived}");
    assert!(shown.first().is_some_and(|at| *at <= 6), "shown from his arrival: {shown:?}");
    assert!((bfe_sim::wire::mission::NOTICE_TICKS - 10..=bfe_sim::wire::mission::NOTICE_TICKS + 3).contains(&(shown.len() as u32)),
        "for its span: {}", shown.len());
}

#[test]
fn an_online_client_observes_what_the_local_world_shows_in_the_launcher_alive_and_dead() {
    let dir = std::env::temp_dir().join(format!("bfe-pair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = common::minimal_content_dir(&dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let judge = play_soldier(&root, "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli", "yard", (60, 240, 120, 0));
    let _ = std::fs::remove_dir_all(&dir);
    judge.verdict(300);
}

#[test]
fn the_local_view_shows_a_new_soldier_on_the_tick_he_spawns() {
    let dir = tempfile::tempdir().unwrap();
    let root = common::minimal_content_dir(dir.path());
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut pair = Pair::start(&root, "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli", "yard");
    for _ in 0..60 { pair.turn(&[], vec![]); }
    let place = pair.host.context.owned(|w| w.probe_place_named("One")).unwrap().unwrap();
    let classes = pair.host.registry_descriptor["classes"].as_array().unwrap();
    let class = classes.iter().find(|entry| entry[1].as_str() == Some(pair.class.as_str())).unwrap()[0].as_u64().unwrap() as u16;
    pair.turn(&[], vec![(3, [class.to_le_bytes(), 0u16.to_le_bytes()].concat())]);
    for _ in 0..120 {
        if let Some(soldier) = pair.host.context.owned(|w| w.probe_soldier(place)).unwrap() {
            let view = &pair.history.as_ref().unwrap().current;
            let body = view.bodies.iter().find(|b| b.human && b.alive && b.life.generation == soldier.generation as u32)
                .expect("the soldier is visible before his first movement step");
            assert_eq!(body.now.position, [soldier.position[0] as f32, soldier.position[2] as f32]);
            assert_eq!(body.now.energy, body.max_energy);
            assert!(!body.guarding);
            return;
        }
        pair.turn(&[], vec![]);
    }
    panic!("the soldier never deployed");
}

#[test]
fn scripted_max_health_follows_own_body_and_power_lock_until_respawn() {
    let dir = tempfile::tempdir().unwrap();
    let root = common::minimal_content_dir(dir.path());
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut pair = Pair::start(&root, "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli", "yard");
    for _ in 0..12 { pair.turn(&[], vec![]); }

    // The own correction is newer than the shared soldier record. Both
    // soldiers have a script-assigned maximum on their current lives.
    let receiver = &mut pair.receiver;
    receiver.own.alive = true;
    receiver.own.id = 45.;
    receiver.own.generation = 7.;
    receiver.own.health = 2000.;
    receiver.own.power_lock = Some((44, 2));
    let soldier = |slot, life, health| {
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = f64::from(k::SOLDIER);
        row[r::ID] = f64::from(slot);
        row[r::GENERATION] = f64::from(life);
        row[r::CLASS_ID] = 1.;
        row[r::HEALTH] = health;
        row
    };
    for (slot, life, health) in [(44, 2, 2000.), (45, 7, 1900.)] {
        receiver.set_test_row(slot as usize, soldier(slot, life, health));
        receiver.insert_swbf2_max_health(slot, life, 4000);
    }
    receiver.observe_mission(&pair.panel, &pair.replay);
    let view = receiver.mission_view.as_deref().unwrap();
    for slot in [44, 45] {
        let body = view.bodies.iter().find(|b| b.life.slot == slot).unwrap();
        assert_eq!((body.now.health, body.max_health), (2000., 4000.));
    }
    let locked = view.locked.unwrap();
    assert_eq!((locked.now.health, locked.max_health), (2000., 4000.));

    // Reuse the target's slot without a fresh override. The test panel
    // supplies a class maximum of one for every class.
    receiver.set_test_row(44, soldier(44, 3, 1.));
    receiver.own.power_lock = Some((44, 3));
    receiver.observe_mission(&pair.panel, &pair.replay);
    let view = receiver.mission_view.as_deref().unwrap();
    assert_eq!(view.bodies.iter().find(|b| b.life.slot == 44).unwrap().max_health, 1.);
    assert_eq!(view.locked.unwrap().max_health, 1.);
}

#[test]
fn a_zero_health_snapshot_keeps_a_living_soldier_and_his_name_until_death() {
    let dir = tempfile::tempdir().unwrap();
    let root = common::minimal_content_dir(dir.path());
    common::invented_mission(&GameFamily::Swbf2.content_dir(&root), &["cw"]);
    let mut pair = Pair::start(&root, "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli", "yard");
    for _ in 0..12 { pair.turn(&[], vec![]); }

    // A fraction of a point and a corpse both have zero health in a shared snapshot.
    for (kind, slot, states) in [
        (k::SOLDIER, 44, [(0., 0., true), (6., 0., true), (7., 0., false), (8., 0., false)]),
        (k::DROIDEKA, 45, [(0., 0., true), (0., 1., false), (7., 0., false), (7., 1., false)]),
    ] {
        pair.panel.units.insert(slot, (2, 1));
        for (state, dead, alive) in states {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = f64::from(kind);
            row[r::ID] = f64::from(slot);
            row[r::GENERATION] = 2.;
            row[r::STATE] = state;
            row[r::DEAD] = dead;
            pair.receiver.set_test_row(slot as usize, row);
            pair.receiver.observe_mission(&pair.panel, &pair.replay);
            let view = pair.receiver.mission_view.as_deref().unwrap();
            let body = view.bodies.iter().find(|body| body.life.slot == slot).unwrap();
            assert_eq!((body.now.health, body.alive), (0., alive), "kind {kind}, state {state}, dead {dead}");
            assert_eq!(view.name_points.iter().any(|name| name.life == body.life), alive);
        }
    }
}

/// The prepared 2005 content's root (`BFE_SWBF2_PREPARED` names its `swbf2/.content`).
fn prepared_root() -> std::path::PathBuf {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    prepared.parent().and_then(std::path::Path::parent).expect("BFE_SWBF2_PREPARED names <root>/swbf2/.content").to_path_buf()
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED"]
fn coruscant_rifle_hits_mark_enemies_in_both_views() {
    let query = "?map=swbf2/cor1&side=rep&era=cw&mode=con&seed=1&unit=rep_inf_ep3_rifleman";
    let mut pair = Pair::start(&prepared_root(), query, "cor1");
    for _ in 0..120 {
        pair.turn(&[], vec![]);
    }
    let classes = pair.host.registry_descriptor["classes"].as_array().unwrap();
    let class = classes.iter().find(|entry| entry[1].as_str() == Some(pair.class.as_str())).unwrap()[0].as_u64().unwrap() as u16;
    pair.turn(&[], vec![(3, [class.to_le_bytes(), 0u16.to_le_bytes()].concat())]);
    let mut fighter = Fighter::default();
    let mut seen = std::collections::BTreeMap::new();
    for tick in 0..3600 {
        pair.act(&fight(&pair, &mut fighter, tick));
        if let Some(hit) = pair.history.as_ref().unwrap().current.hit_marker {
            seen.insert(hit.tick, hit);
        }
        if let Some(hit) = pair.receiver.mission_view.as_deref().and_then(|v| v.hit_marker) {
            if hit.relation == bfe_battle_ui::battle2::AimRelation::Enemy && seen.contains_key(&hit.tick) {
                assert_eq!(seen[&hit.tick], hit);
                eprintln!("Coruscant confirmed {hit:?}");
                return;
            }
        }
    }
    panic!("no matching enemy hit for {}: {seen:?}", pair.class);
}

// Mos Eisley's hero battle with its bots: a hero in the launcher, alive and
// dead and fighting (his hits marked, critical or not, and his power lock),
// every field of his online view equal to the local view of the same server
// world.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_hero_observes_what_the_local_world_shows_in_mos_eisley() {
    let judge = play_soldier(&prepared_root(), "?map=swbf2/tat2&side=imp&mode=eli&seed=1", "tat2", (120, 600, 300, 3600));
    judge.verdict(4400);
    // How much of the fight reached the hit marker and the lock depends on
    // where the bots fight: said, not required (the fields are compared on
    // every tick either way).
    let [marked, _, locked, ..] = judge.shown();
    eprintln!("FOUGHT {marked} ticks with a hit marker, {locked} with a power lock");
}

// Mustafar as a server hosts it, one client: he spawns at an Imperial post and walks toward the platform's edge at
// (-65, -47), over the lava pit, until its damage region kills him, or 25 s pass. Both views of the server
// world agree on every tick, his death and the launcher after it among them. `BFE_LAVA_QUERY` may name another
// battle and side (default the Empire on Mustafar's Galactic Civil War Conquest).
/// An Imperial post whose way to the edge (-65, -47) crosses Mustafar's lava pit, by its number in the server's list.
const LAVA_POST: u16 = 2;

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_soldier_dies_in_a_region_in_both_views() {
    let query = std::env::var("BFE_LAVA_QUERY").unwrap_or_else(|_| "?map=swbf2/mus1&side=imp&mode=con&era=gcw&seed=1".into());
    let mut pair = Pair::start(&prepared_root(), &query, "mus1");
    let classes = pair.host.registry_descriptor["classes"].as_array().unwrap().clone();
    let class = classes.iter().find(|entry| entry[1].as_str() == Some(pair.class.as_str())).unwrap()[0].as_u64().unwrap() as u16;
    let forward = bfe_transport::layout::SWBF2_INPUT_CODES.iter().position(|c| *c == "KeyW").unwrap();
    let mut judge = Judge::default();
    for _ in 0..120 {
        pair.turn(&[], vec![]);
        judge.see(&pair);
    }
    // The post he asks for, by its number in the server's list (`BFE_LAVA_POST`; 0 lets the server choose).
    let post: u16 = std::env::var("BFE_LAVA_POST").ok().and_then(|v| v.parse().ok()).unwrap_or(LAVA_POST);
    pair.turn(&[], vec![(3, [class.to_le_bytes(), post.to_le_bytes()].concat())]);
    // A network spawn takes its point on the post's spawn path from the battle's gameplay stream, so where he
    // stands first depends on what the battle drew before. He is steered first to one point of that path,
    // (-3.6, 26.1), then along the walkway's sloped side (-20.4, -1.4), (-29.2, -13.4) toward the Imperial
    // platform's edge (-65, -47): the way crosses the lava pit. The steering has no way round an obstacle, so the
    // walkway is named point by point (the level tread beside the slope is a step up, and from it the straight
    // line meets a wall).
    let points = [[-3.6, 26.1], [-20.4, -1.4], [-29.2, -13.4], [-65.0, -47.0], [-65.0, -70.0]];
    let (mut alive_at, mut died, mut next, mut look) = (None, None, 0usize, [0.0f64; 2]);
    for tick in 0..1500u32 {
        let own = &pair.receiver.own;
        if own.alive && alive_at.is_none() { alive_at = Some((tick, own.position)); }
        if alive_at.is_some() && !own.alive { died = Some((tick, own.position)); break; }
        if tick % 15 == 0 && std::env::var_os("BFE_LAVA_TRACE").is_some() {
            eprintln!("LAVA trace {tick} at {:?}", own.position);
        }
        while next < points.len() && (points[next][0] - own.position[0]).hypot(points[next][1] - own.position[2]) < 1.5 { next += 1; }
        let target = points[next.min(points.len() - 1)];
        let mut turn = (target[0] - own.position[0]).atan2(target[1] - own.position[2]) - own.yaw;
        while turn > std::f64::consts::PI { turn -= std::f64::consts::TAU; }
        while turn < -std::f64::consts::PI { turn += std::f64::consts::TAU; }
        look[0] += (-turn * 120.).clamp(-80., 80.);
        pair.act(&Act { held: if turn.abs() < 0.3 { vec![forward] } else { vec![] }, look, ..Default::default() });
        judge.see(&pair);
    }
    for _ in 0..240 {
        pair.turn(&[], vec![]);
        judge.see(&pair);
    }
    eprintln!("LAVA {query}: alive from {alive_at:?}, died {died:?}, last at {:?}, waypoint {next}", pair.receiver.own.position);
    judge.verdict(600);
    // Over the pit, at the height of its damage region's top (59.6) and a soldier's radius above it.
    let (_, at) = died.expect("the walk ended in a death");
    assert!((-112.0..-10.0).contains(&at[0]) && (-57.0..41.0).contains(&at[2]) && at[1] < 62.0, "a death over the lava pit: {at:?}");
}

// Hoth Galactic Civil War Conquest as the Empire (team 1): before ScriptPostLoad runs, Empire owns
// only the invisible control zone with no spawn path; ScriptPostLoad hands CP3 and CP6 to team 1.
// Prove real online admission and spawn succeed in all three server timings:
//   (1) admitted before step 1,
//   (2) admitted in tick 1's tail after f3_step stamped tick 1 before ScriptPostLoad ran,
//   (3) admitted on a host that stepped once before accepting an opening player.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_empire_player_starts_on_hoth_before_and_after_step_one() {
    use bfe_sim::world::admit::Call as AdmitCall;
    let query = "?map=swbf2/hot1&side=imp&mode=con&era=gcw&seed=1";
    let near_empire_post = |at: [f64; 3]| {
        (at[0] + 213.0).hypot(at[2] - 192.0) < 35.0 || (at[0] - 16.3).hypot(at[2] + 15.8) < 35.0
    };
    let verify = |label: &str, host: NativeWorldHost, now: f64| {
        let mut pair = Pair::join(host, &prepared_root(), query, "hot1", now);
        let classes = pair.host.registry_descriptor["classes"].as_array().unwrap().clone();
        let class = classes.iter().find(|entry| entry[1].as_str() == Some(pair.class.as_str())).unwrap()[0].as_u64().unwrap() as u16;
        let mut judge = Judge::default();
        for _ in 0..30 {
            pair.turn(&[], vec![]);
            judge.see(&pair);
        }
        // Ask the server to spawn at an Empire post (post=0 lets the server choose).
        pair.turn(&[], vec![(3, [class.to_le_bytes(), 0u16.to_le_bytes()].concat())]);
        let mut spawned_at = None;
        for _ in 0..120 {
            pair.turn(&[], vec![]);
            judge.see(&pair);
            if pair.receiver.own.alive && spawned_at.is_none() {
                spawned_at = Some(pair.receiver.own.position);
            }
        }
        let at = spawned_at.unwrap_or_else(|| panic!("{label}: Empire player never spawned on Hoth"));
        assert!(near_empire_post(at), "{label}: expected Empire start (cp3 or cp6), spawned at {at:?}");
        eprintln!("HOTH ONLINE {label}: spawned at {at:?}");
        judge.verdict(120);
    };

    // 1. Admitted immediately before step 1.
    let host_pre = NativeWorldHost::load_battle(&prepared_root(), GameFamily::Swbf2, query, 1, OPEN).unwrap();
    verify("before_step_1", host_pre, 1000.);

    // 2. Admitted in tick 1's tail (f3_step stamped tick 1, ScriptPostLoad has not yet run).
    let host_tail = NativeWorldHost::load_battle(&prepared_root(), GameFamily::Swbf2, query, 1, OPEN).unwrap();
    host_tail.context.invoke_export("f3_step", &AdmitCall {
        args: vec![0.0, 1.0 / 60.0, f64::NAN, 1.0],
        ..Default::default()
    }).unwrap();
    verify("first_tick_tail_before_post_load", host_tail, 1000.);

    // 3. Admitted on a host that stepped once (ScriptPostLoad already ran) before an opening player joins.
    let mut host_post = NativeWorldHost::load_battle(&prepared_root(), GameFamily::Swbf2, query, 1, OPEN).unwrap();
    let pub1 = host_post.step(1000., 1_700_000_001_000).unwrap().unwrap();
    assert!(pub1.faults.is_empty(), "step 1 faults: {:?}", pub1.faults);
    verify("after_step_1", host_post, 1000. + 1000. / 60.);
}

// A hosted ground battle with hulls and its bots, one client in the launcher: what reaches the client of each hull
// the server's world has (its row and its place), of the seats its bots hold (the soldiers' seat fields) and of a
// hull's life. One `ONLINE` line says how many of each the server had and the client saw, tick by tick at the end.
// Read the two registries independently. The ordinary server query omits the
// selected unit and script that a developer rotation can supply explicitly.
fn assert_join_registry(host: &NativeWorldHost, bare: &str) {
    let content_query = bfe_family::swbf2::content_query(&host.query, bare).unwrap();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let folder = GameFamily::Swbf2.content_dir(&prepared_root());
    let content = crate::scene::Scene::online_content_swbf2(&folder, bare, &content_query, textures, None).unwrap();
    let defs = content.defs().unwrap();
    let client = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
    fn differences(server: &serde_json::Value, client: &serde_json::Value, path: &str, out: &mut Vec<String>) {
        use serde_json::Value::{Array, Object};
        match (server, client) {
            (Object(a), Object(b)) => {
                for key in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                    match (a.get(key), b.get(key)) {
                        (Some(x), Some(y)) => differences(x, y, &format!("{path}/{key}"), out),
                        (Some(_), None) => out.push(format!("{path}/{key}: server only")),
                        _ => out.push(format!("{path}/{key}: client only")),
                    }
                }
            }
            (Array(a), Array(b)) => {
                if a.len() != b.len() { out.push(format!("{path}: {} entries on the server, {} on the client", a.len(), b.len())); }
                for (i, (x, y)) in a.iter().zip(b).enumerate() { differences(x, y, &format!("{path}[{i}]"), out); }
            }
            (a, b) if a != b => out.push(format!("{path}: server {a} client {b}")),
            _ => {}
        }
    }
    let mut out = Vec::new();
    differences(&host.registry_descriptor, &client, "", &mut out);
    out.truncate(24);
    assert!(out.is_empty(), "{}: {}", host.query, out.join(" | "));
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn dedicated_mission_query_matches_the_joining_clients_registry() {
    let bare = std::env::var("BFE_ONLINE_MAP").unwrap_or_else(|_| "kas2".into());
    let mode = std::env::var("BFE_ONLINE_MODE").unwrap_or_else(|_| "con".into());
    let era = std::env::var("BFE_ONLINE_ERA").unwrap_or_else(|_| "cw".into());
    let side = if era == "cw" { "rep" } else { "all" };
    let query = format!("?map=swbf2/{bare}&side={side}&ai=classic&seed=1&mode={mode}&heroes=1");
    let host = NativeWorldHost::load_battle(&prepared_root(), GameFamily::Swbf2, &query, 1, OPEN).unwrap();
    assert_join_registry(&host, &bare);
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_client_is_shown_the_hulls_their_seats_and_a_boarded_bot() {
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let (bare, mode, era) = (std::env::var("BFE_ONLINE_MAP").unwrap_or_else(|_| "kas2".into()),
        std::env::var("BFE_ONLINE_MODE").unwrap_or_else(|_| "con".into()), std::env::var("BFE_ONLINE_ERA").unwrap_or_else(|_| "cw".into()));
    let options = Options { family: GameFamily::Swbf2, map: bare.clone(), mode: mode.clone(), side: if era == "cw" { "rep" } else { "all" }.into(), seed: 1,
        bots: Bots::read("classic", "medium", "full"), ..Default::default() };
    let selection = MissionSelection { family: GameFamily::Swbf2, map: bare.clone(), era, mode, seed: 1 };
    let content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let host = NativeWorldHost::developer_mission(&content, &options, &selection, MissionPreferences { bots_per_team: Some(8), ..Default::default() }, 1).unwrap();
    let query = host.query.clone();
    assert_join_registry(&host, &bare);
    let mut pair = Pair::join_as(host, &prepared_root(), &query, &bare, 1000., false);
    let (mut server_hulls, mut client_hulls, mut matched, mut server_seats, mut client_seats, mut seated_matched) = (0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    let (mut most_server_seats, mut most_client_seats, mut worst_place) = (0u32, 0u32, 0.0_f64);
    let mut classes: BTreeMap<String, [u32; 2]> = BTreeMap::new();
    for tick in 0..7200u32 {
        pair.turn(&[], vec![]);
        if tick % 60 != 59 { continue; }
        let hulls = pair.host.context.owned(|w| {
            let mut out = Vec::new();
            w.vehicle_positions(|_, name, alive, at, _| if alive { out.push((String::from_utf16_lossy(name), at)); });
            let mut held = 0u32;
            w.vehicle_census(|_, alive, seats| if alive { held += seats as u32; });
            (out, held)
        }).unwrap();
        let rows: Vec<[f64; 3]> = pair.receiver.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE))
            .map(|row| [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]]).collect();
        server_hulls += hulls.0.len() as u32;
        client_hulls += rows.len() as u32;
        for (name, at) in &hulls.0 {
            let near = rows.iter().map(|row| (row[0] - at[0]).hypot(row[2] - at[2])).fold(f64::INFINITY, f64::min);
            let entry = classes.entry(name.clone()).or_default();
            entry[0] += 1;
            if near < 3.0 { matched += 1; entry[1] += 1; }
            worst_place = worst_place.max(if near.is_finite() { near.min(1000.0) } else { 1000.0 });
        }
        let seen: u32 = pair.receiver.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE))
            .map(|row| pair.receiver.vehicle_seats(row[r::ID] as u32, row[r::GENERATION] as u32).count_ones()).sum();
        server_seats += hulls.1;
        client_seats += seen;
        most_server_seats = most_server_seats.max(hulls.1);
        most_client_seats = most_client_seats.max(seen);
        seated_matched += u32::from(hulls.1 > 0 && seen > 0);
    }
    let by_class: Vec<String> = classes.iter().map(|(name, [server, client])| format!("\"{name}\":[{server},{client}]")).collect();
    println!("ONLINE {{\"query\":\"{query}\",\"samples\":120,\"serverHullSamples\":{server_hulls},\"clientHullRows\":{client_hulls},\"hullsPlacedWithin3m\":{matched},\"worstPlaceMetres\":{worst_place:.1},\"serverSeatSamples\":{server_seats},\"clientSeatSamples\":{client_seats},\"mostSeatsServer\":{most_server_seats},\"mostSeatsClient\":{most_client_seats},\"secondsBothSawSeats\":{seated_matched},\"byClass\":{{{}}}}}", by_class.join(","));
    assert_eq!(pair.receiver.error(), None);
}

/// The craft the player sits in, from his own Space body: (craft, seat).
fn own_craft(pair: &Pair) -> Option<(u16, u8)> {
    use bfe_sim::wire::space::OwnSpaceBody;
    match pair.receiver.space_online.as_deref()?.own_body.as_ref()? {
        OwnSpaceBody::Pilot(own) => Some((own.fighter_id, own.seat)),
        OwnSpaceBody::Chair(_) => None,
    }
}

/// Whether the server's world has the player's craft outside the battlefield.
fn craft_outside_on_server(pair: &Pair, craft: u16) -> bool {
    pair.host.context.owned(|w| w.space().and_then(|space| space.fighters.iter().find(|f| f.id == usize::from(craft)))
        .is_some_and(|f| f.oob_timer >= 0.)).unwrap()
}

/// One player of Space Assault through the launcher, deployed on his hangar
/// deck, walking to the nearest free landed craft of his team and boarding
/// it, a while in its gunner seat on the deck if it has one, back in the
/// pilot's seat, taking off and flying straight on until the battlefield's
/// edge warns him and its countdown ends his life (shot down first, he
/// deploys and flies again, three lives at most), and the launcher again. Returns the judge and,
/// per tick he sat in a craft, whether his online view showed him leaving and
/// whether the server had his craft outside.
fn play_space(root: &std::path::Path) -> (Judge, Vec<(u32, bool, bool)>, [u32; 4]) {
    use bfe_sim::space::flight::SpacePilotInput;
    use bfe_sim::space::local::PilotControls;
    let mut pair = Pair::start(root, "?map=swbf2/spa6&side=rep&mode=ass&seed=41", "spa6");
    let classes = pair.host.registry_descriptor["classes"].as_array().unwrap().clone();
    let class_id = classes.iter().find(|entry| entry[1].as_str() == Some(pair.class.as_str())).unwrap()[0].as_u64().unwrap() as u16;
    let codes = bfe_transport::layout::SWBF2_INPUT_CODES;
    let (forward, sprint) = (codes.iter().position(|c| *c == "KeyW").unwrap(), codes.iter().position(|c| *c == "ShiftLeft").unwrap());
    let mut judge = Judge::default();
    let mut leaving = Vec::new();
    // Ticks spent: in the launcher, on foot, as a gunner, as a pilot.
    let mut spent = [0u32; 4];
    let controls = |pilot: PilotControls| Act { pilot: Some(pilot), ..Default::default() };
    type Leaving = Vec<(u32, bool, bool)>;
    fn step(pair: &mut Pair, judge: &mut Judge, act: &Act, leaving: &mut Leaving, spent: &mut [u32; 4]) {
        pair.act(act);
        judge.see(pair);
        let seat = own_craft(pair);
        spent[match seat { None if pair.receiver.own.alive => 1, None => 0, Some((_, 0)) => 3, Some(_) => 2 }] += 1;
        if let (Some((craft, _)), Some(view)) = (seat, pair.receiver.mission_view.as_deref()) {
            leaving.push((pair.host.tick, view.leaving, craft_outside_on_server(pair, craft)));
        }
    }
    // To the nearest free landed craft of his team on his own deck, and aboard:
    // its seats, or None if he could not board it. (A two-seat craft further
    // along the Republic deck could not be boarded by walking up to it and
    // pressing use.) `look` is his look's total, as his client sends it.
    #[allow(clippy::too_many_arguments)]
    fn board(pair: &mut Pair, judge: &mut Judge, leaving: &mut Leaving, spent: &mut [u32; 4], look: &mut [f64; 2], (forward, sprint): (usize, usize)) -> Option<u8> {
        let team = pair.host.player_team("one").unwrap() as i32;
        let start = pair.receiver.own.position;
        let (craft, seats) = pair.host.context.owned(|w| {
            let space = w.space().unwrap();
            let free = |f: &&bfe_sim::space::flight::SpaceFighter| f.alive && f.team == team && f.pilot.is_none()
                && f.state == bfe_sim::space::flight::SpaceFlightState::Landed && (f.position[1] - start[1]).abs() < 4.;
            let near = |a: &&bfe_sim::space::flight::SpaceFighter, b: &&bfe_sim::space::flight::SpaceFighter| {
                let da = (a.position[0] - start[0]).powi(2) + (a.position[2] - start[2]).powi(2);
                let db = (b.position[0] - start[0]).powi(2) + (b.position[2] - start[2]).powi(2);
                da.total_cmp(&db)
            };
            space.fighters.iter().filter(free).min_by(near).map(|f| (f.position, space.profiles[f.profile_index].seat_count))
        }).unwrap()?;
        for tick in 0..600u32 {
            if own_craft(pair).is_some() { return Some(seats); }
            let (dx, dz) = (craft[0] - pair.receiver.own.position[0], craft[2] - pair.receiver.own.position[2]);
            let distance = (dx * dx + dz * dz).sqrt();
            let mut turn = dx.atan2(dz) - pair.receiver.own.yaw;
            while turn > std::f64::consts::PI { turn -= std::f64::consts::TAU; }
            while turn < -std::f64::consts::PI { turn += std::f64::consts::TAU; }
            look[0] += (-turn * 120.).clamp(-80., 80.);
            let held = if distance > 5. { vec![forward, sprint] } else if distance > 1. { vec![forward] } else { vec![] };
            let pilot = bfe_sim::space::local::PilotControls { use_pressed: distance < 12. && tick % 6 == 0, ..Default::default() };
            step(pair, judge, &Act { held, look: *look, pilot: Some(pilot), ..Default::default() }, leaving, spent);
        }
        own_craft(pair).map(|_| seats)
    }
    for _ in 0..120 {
        step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
    }
    let deploy = Act { edges: vec![(3, [class_id.to_le_bytes(), 0u16.to_le_bytes()].concat())], pilot: Some(PilotControls::default()), ..Default::default() };
    step(&mut pair, &mut judge, &deploy, &mut leaving, &mut spent);
    for _ in 0..600 {
        if pair.receiver.own.alive { break; }
        step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
    }
    assert!(pair.receiver.own.alive, "he deploys on his hangar deck");
    let mut look = [0.; 2];
    let seats = board(&mut pair, &mut judge, &mut leaving, &mut spent, &mut look, (forward, sprint));
    assert!(seats.is_some(), "he boards the nearest craft: he is at {:?}", pair.receiver.own.position);
    let seats = seats.unwrap_or(1);
    // The seat keys move him to the gunner's seat and back, on the deck.
    if seats > 1 {
        step(&mut pair, &mut judge, &controls(PilotControls { cycle_weapon: 1, ..Default::default() }), &mut leaving, &mut spent);
        for _ in 0..300 {
            step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
        }
    }
    for _ in 0..6 {
        if own_craft(&pair).is_some_and(|(_, seat)| seat == 0) { break; }
        step(&mut pair, &mut judge, &controls(PilotControls { cycle_weapon: -1, ..Default::default() }), &mut leaving, &mut spent);
        for _ in 0..10 {
            step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
        }
    }
    // Off the deck and straight on until the edge ends his life. Shot down
    // before he gets there, he deploys, boards and flies again (three lives).
    let fly = |takeoff_or_land: bool| PilotControls { flight: SpacePilotInput { takeoff_or_land, throttle: 1., ..Default::default() }, ..Default::default() };
    for life in 0..3 {
        if life > 0 {
            for _ in 0..240 {
                step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
            }
            step(&mut pair, &mut judge, &deploy, &mut leaving, &mut spent);
            for _ in 0..600 {
                if pair.receiver.own.alive { break; }
                step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
            }
            if board(&mut pair, &mut judge, &mut leaving, &mut spent, &mut look, (forward, sprint)).is_none() { continue; }
        }
        step(&mut pair, &mut judge, &controls(fly(true)), &mut leaving, &mut spent);
        // Clear of the hangar and the fight first (boost, nose up for three seconds), then straight on: where the
        // bots fight depends on everything the battle did before, and a straight run through it may not live.
        for tick in 0..7200 {
            if !pair.receiver.own.alive { break; }
            let mut controls_now = fly(false);
            if tick < 180 {
                controls_now.flight.stick_y = 0.6;
                controls_now.flight.boost = true;
            }
            step(&mut pair, &mut judge, &controls(controls_now), &mut leaving, &mut spent);
        }
        if leaving.iter().any(|(_, _, server)| *server) { break; }
    }
    for _ in 0..300 {
        step(&mut pair, &mut judge, &controls(PilotControls::default()), &mut leaving, &mut spent);
    }
    (judge, leaving, spent)
}

// Space Assault over Mygeeto with its bots: in the launcher, on foot, as a
// gunner and as a pilot, alive and dead, every field of his online view equal
// to the local view of the same server world; and his leaving warning shown
// exactly while the server has his craft outside the battlefield.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_pilot_and_gunner_observe_what_the_local_world_shows_in_space() {
    let (judge, leaving, spent) = play_space(&prepared_root());
    let shown = leaving.iter().filter(|(_, online, _)| *online).count();
    let outside = leaving.iter().filter(|(_, _, server)| *server).count();
    // His own correction is a publication's: it may come one publication
    // after the server's craft crossed the edge.
    let late: Vec<_> = leaving.iter().filter(|(_, online, server)| online != server).map(|(tick, ..)| *tick).collect();
    eprintln!("SPACE ticks: launcher {} on foot {} gunner {} pilot {}; leaving shown {shown}, craft outside {outside}, differing at {late:?}",
        spent[0], spent[1], spent[2], spent[3]);
    judge.verdict(1000);
    assert!(spent[3] > 200, "he was a pilot: {spent:?}");
    assert!(outside > 0, "his craft reached the edge");
    assert!(late.len() <= 6, "his leaving warning follows his craft's: {late:?}");
}

/// One client of a `Crew`: his peer name, his receiver, and the life, edge and input counts his client keeps.
struct Member {
    peer: String,
    receiver: Box<Receiver>,
    life: u32,
    edge: u32,
    sequence: u32,
    class: String,
}

/// One server world and several real clients of it, a tick at a time, as `Pair` steps one.
struct Crew {
    host: NativeWorldHost,
    members: Vec<Member>,
    now: f64,
}

impl Crew {
    /// The clients `peers` joining `host`'s battle, each with a receiver of its own made from the content he loads.
    fn join(mut host: NativeWorldHost, root: &std::path::Path, query: &str, bare_map: &str, peers: &[&str]) -> Self {
        let content_query = bfe_family::swbf2::content_query(query, bare_map).unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let folder = GameFamily::Swbf2.content_dir(root);
        let content = crate::scene::Scene::online_content_swbf2(&folder, bare_map, &content_query, textures, None).unwrap();
        let replay = Replay::new(&content).unwrap();
        let defs = content.defs().unwrap();
        let descriptor = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
        let bounds = bfe_sim::wire::bounds::for_battle(GameFamily::Swbf2, &content.content.battle.map_data).unwrap();
        // The table the server names: a map without terrain (Mygeeto, the Death Star, Kamino...) is hosted
        // as a Space battlefield, whose table carries the Space records.
        let table = Table::of(if host.has_space() { WRITES_SPACE } else { WRITES });
        let plan = revisions::plan(&table, &Supports::of(revisions::SUPPORTS)).unwrap();
        let now = 1000.;
        let mut members = Vec::new();
        for peer in peers {
            let mut receiver = Box::new(Receiver::with_bounds(descriptor.clone(), bounds));
            receiver.clock = crate::online::clock::Clock::online();
            receiver.control_family = GameFamily::Swbf2;
            if let Some(space) = &replay.space {
                let meta = space.meta.clone();
                receiver.space = Some(crate::local::space::History::new(meta.counts));
                receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, bounds)));
            }
            receiver.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), replay.swbf2_classes.clone())));
            receiver.swbf2_plan = Some(plan.clone());
            let text = |receiver: &mut Receiver, value: serde_json::Value| receiver.message(true, &serde_json::to_vec(&value).unwrap(), now);
            text(&mut receiver, host.registry_message());
            let welcome = host.add_player(peer, peer, false, false, true).unwrap();
            host.set_plan(peer, Some(plan.clone()));
            text(&mut receiver, host.welcome_message(&serde_json::json!({}), "server", &welcome));
            host.handle_start(peer, now);
            assert_eq!(receiver.error(), None);
            members.push(Member { peer: peer.to_string(), receiver, life: welcome.generation, edge: 0, sequence: 0, class: welcome.class_name });
        }
        Self { host, members, now }
    }

    /// One tick: each client's input, the server's step, and what it sends each of them.
    fn act(&mut self, acts: &[Act]) {
        for (member, act) in self.members.iter_mut().zip(acts) {
            let edges: Vec<_> = act.edges.iter().map(|(kind, payload)| { member.edge += 1; (member.edge, *kind, payload.clone()) }).collect();
            member.sequence += 1;
            let ack = (member.receiver.latest > 0.).then(|| (self.host.epoch as u16, member.receiver.latest as u32));
            let packet = input_packet(self.host.epoch, member.life, member.sequence, self.host.tick + 1, act, &edges, ack);
            self.host.handle_input(&member.peer, &packet, self.now);
        }
        self.now += 1000. / 60.;
        self.host.links.clear();
        for member in &self.members {
            let id = self.host.native_by_client[&member.peer];
            self.host.links.push(bfe_sim::gen::WirePublicationLink { id, discarded_actions: 0., rtt: 40., has_kind: true,
                relay: false, has_family: true, family_six: false });
        }
        let publication = self.host.step(self.now, (1_700_000_000_000. + self.now) as _).unwrap().unwrap();
        assert!(publication.faults.is_empty(), "{:?}", publication.faults);
        let now = self.now;
        for member in &mut self.members {
            let peer = member.peer.as_str();
            for event in publication.events.iter().filter(|e| e.peer_id == peer && e.message["type"] == "gameplay-events") {
                member.receiver.message(true, &serde_json::to_vec(&event.message).unwrap(), now);
            }
            for own in publication.own_packets.iter().filter(|p| p.peer_id == peer) {
                member.receiver.message(false, &own.bytes, now);
            }
            for part in publication.shared.iter().filter(|g| g.clients.iter().any(|c| c == peer)).flat_map(|g| &g.parts) {
                member.receiver.message(false, part, now);
            }
        }
        let members = &mut self.members;
        self.host.send_notices(|peer, bytes| {
            if let Some(member) = members.iter_mut().find(|m| m.peer == peer) { member.receiver.message(true, bytes, now); }
            true
        });
        for member in &mut self.members {
            assert_eq!(member.receiver.error(), None, "{}", member.peer);
            if member.receiver.own.alive && member.receiver.own.generation as u32 != member.life {
                (member.life, member.edge) = (member.receiver.own.generation as u32, 0);
            }
            member.receiver.publications.clear();
        }
    }
}

// Two players online in one 2005 hull: one drives it, the other guns. The server hosts the battle as a developer's
// rotation does (as above) with two bots a team and three players: the server puts players one and three on team 1 (with two
// players it refused the second one's switch to team 1), and those two deploy at its post nearest a two-seat hull, walk to it and
// press use: one takes the driver's seat, then the other the gunner's. Then the driver holds forward and, for four
// seconds, boost, while the gunner holds his trigger. One `CREW` line says what the server did with the hull (how far
// it went, its top speed, its lowest energy, the rounds each seat fired) and what each client was shown of it (its
// place each second, both seats held, its energy).
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn two_online_players_drive_and_gun_one_hull() {
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let env = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.into());
    let (bare, era, class) = (env("BFE_CREW_MAP", "kas2"), env("BFE_CREW_ERA", "cw"), env("BFE_CREW_CLASS", "rep_hover_fightertank"));
    let team = 1.0;
    let options = Options { family: GameFamily::Swbf2, map: bare.clone(), mode: "con".into(), side: if era == "cw" { "rep" } else { "all" }.into(), seed: 1,
        bots: Bots::read("classic", "medium", "full"), ..Default::default() };
    let selection = MissionSelection { family: GameFamily::Swbf2, map: bare.clone(), era, mode: "con".into(), seed: 1 };
    let content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let host = NativeWorldHost::developer_mission(&content, &options, &selection, MissionPreferences { bots_per_team: Some(2), ..Default::default() }, 1).unwrap();
    let query = host.query.clone();
    let mut crew = Crew::join(host, &prepared_root(), &query, &bare, &["driver", "other", "gunner"]);
    let (driver, gunner) = (0, 2);
    assert_eq!([0, 2].map(|i| crew.host.player_team(&crew.members[i].peer)), [Some(team); 2], "players one and three are on team 1");
    let idle = vec![Act::default(); 3];
    for _ in 0..120 { crew.act(&idle); }
    // The hull: a living one of the class nearest a post of the team, with two seats or more.
    let (hull, post) = crew.host.context.owned(|w| {
        let mut posts = Vec::new();
        w.post_census(|name, owner, at, active| if owner == team && active { posts.push((String::from_utf16_lossy(name), at)); });
        let mut hulls = Vec::new();
        w.vehicle_positions(|slot, name, alive, at, _| if alive && String::from_utf16_lossy(name) == class { hulls.push((slot, at)); });
        let mut best: Option<(f64, u32, String)> = None;
        for (slot, at) in hulls {
            let mut seats = 0;
            w.vehicle_seats(slot, |_, _, _, _, _, _, _, _| seats += 1);
            if seats < 2 { continue; }
            for (name, p) in &posts {
                let d = (p[0] - at[0]).hypot(p[2] - at[2]);
                if best.as_ref().is_none_or(|b| d < b.0) { best = Some((d, slot, name.clone())); }
            }
        }
        best.map(|(_, slot, name)| (slot, name))
    }).unwrap().expect("a two-seat hull of the class near a post of the team");
    let id_of = |table: &str, name: &str| crew.host.registry_descriptor[table].as_array().unwrap().iter()
        .find(|e| e[1].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))).map(|e| e[0].as_u64().unwrap() as u16);
    let soldier = crew.members[driver].class.clone();
    let (class_id, post_id) = (id_of("classes", &soldier).unwrap(), id_of("posts", &post).unwrap());
    let deploy = Act { edges: vec![(3, [class_id.to_le_bytes(), post_id.to_le_bytes()].concat())], ..Default::default() };
    crew.act(&[deploy.clone(), Act::default(), deploy]);
    for _ in 0..600 {
        if [driver, gunner].iter().all(|&i| crew.members[i].receiver.own.alive) { break; }
        crew.act(&idle);
    }
    let states: Vec<_> = crew.members.iter().map(|m| (m.peer.clone(), m.receiver.own.alive, crew.host.player_team(&m.peer))).collect();
    println!("CREW deploy: hull {hull} post {post} ({post_id}) class {soldier} ({class_id}): {states:?}");
    assert!([driver, gunner].iter().all(|&i| crew.members[i].receiver.own.alive), "both deploy");
    let codes = bfe_transport::layout::SWBF2_INPUT_CODES;
    let code = |name: &str| codes.iter().position(|c| *c == name).unwrap();
    let (forward, sprint, trigger) = (code("KeyW"), code("ShiftLeft"), code("Mouse0"));
    let use_key = bfe_transport::layout::SWBF2_INPUT_ACTIONS.iter().position(|a| *a == "use").unwrap() as u8;
    let place = |crew: &Crew| crew.host.context.owned(|w| {
        let mut out = [0.; 3];
        w.vehicle_positions(|slot, _, _, at, _| if slot == hull { out = at; });
        out
    }).unwrap();
    let held = |crew: &Crew| crew.host.context.owned(|w| {
        let mut out = Vec::new();
        w.vehicle_seats(hull, |i, held, _, _, _, _, _, _| if held { out.push(i); });
        out
    }).unwrap();
    // To the hull, one after the other: the driver first, then the gunner. Where something stops him, a second and a
    // half at right angles to his way, each time on the other side.
    let mut looks = [[0.; 2]; 3];
    for (n, who) in [driver, gunner].into_iter().enumerate() {
        let mut boarded = false;
        let (mut stood, mut detour, mut side) = (crew.members[who].receiver.own.position, 0u32, 1.0_f64);
        for tick in 0..1500u32 {
            if held(&crew).len() > n { boarded = true; break; }
            let at = place(&crew);
            let own = &crew.members[who].receiver.own;
            let (dx, dz) = (at[0] - own.position[0], at[2] - own.position[2]);
            let distance = dx.hypot(dz);
            if tick % 60 == 59 {
                if detour == 0 && distance > 7. && (own.position[0] - stood[0]).hypot(own.position[2] - stood[2]) < 0.5 {
                    (side, detour) = (-side, 90);
                }
                stood = own.position;
            }
            let off = if detour > 0 { side * std::f64::consts::FRAC_PI_2 } else { 0. };
            detour = detour.saturating_sub(1);
            let mut turn = dx.atan2(dz) + off - own.yaw;
            while turn > std::f64::consts::PI { turn -= std::f64::consts::TAU; }
            while turn < -std::f64::consts::PI { turn += std::f64::consts::TAU; }
            looks[who][0] += (-turn * 120.).clamp(-80., 80.);
            let mut acts: Vec<Act> = looks.iter().map(|look| Act { look: *look, ..Default::default() }).collect();
            acts[who].held = if distance > 3. || off != 0. { vec![forward] } else { vec![] };
            if distance < 7. && tick % 10 == 0 { acts[who].edges.push((0, vec![use_key])); }
            crew.act(&acts);
        }
        let at = place(&crew);
        let p = crew.members[who].receiver.own.position;
        assert!(boarded, "{} boards the hull: {:.1} m from it", crew.members[who].peer, (at[0] - p[0]).hypot(at[2] - p[2]));
    }
    assert_eq!(held(&crew), [0, 1], "the driver holds seat 0, the gunner seat 1");
    // Drive and gun for ten seconds; boost from the second to the sixth.
    let (start, bar) = (place(&crew), crew.host.context.owned(|w| w.vehicle_boost(hull).map(|b| b.0)).unwrap());
    let rounds_now = |crew: &Crew| crew.host.context.owned(|w| {
        let mut f = [0u32; 4];
        w.vehicle_weapons(hull, |seat, _, n, _, _| if seat < 4 { f[seat] += n; });
        f
    }).unwrap();
    let fired_at_start = rounds_now(&crew);
    let (mut top, mut lowest, mut boosted, mut samples) = (0.0_f64, f64::INFINITY, 0u32, 0u32);
    let (mut placed, mut both_seats, mut shown_low) = ([0u32; 2], [0u32; 2], [f64::INFINITY; 2]);
    for tick in 0..600u32 {
        let mut acts: Vec<Act> = looks.iter().map(|look| Act { look: *look, ..Default::default() }).collect();
        acts[driver].held.push(forward);
        if (60..300).contains(&tick) { acts[driver].held.push(sprint); }
        acts[gunner].look[0] += 2. * f64::from(tick % 120) - 120.;
        if tick % 12 < 6 { acts[gunner].held.push(trigger); }
        if tick % 6 == 0 {
            let mut edge = vec![u8::from(tick % 12 == 0) << 1];
            for value in [crew.members[gunner].receiver.latest, 0., 0.] { edge.extend_from_slice(&value.to_le_bytes()); }
            acts[gunner].edges.push((1, edge));
        }
        crew.act(&acts);
        let (speed, energy) = crew.host.context.owned(|w| (w.vehicle_heading(hull).map_or(0., |h| h.1), w.vehicle_boost(hull))).unwrap();
        top = top.max(speed);
        if let Some((e, boosting, _)) = energy { lowest = lowest.min(e); boosted += u32::from(boosting); }
        if tick % 60 == 59 {
            samples += 1;
            let at = place(&crew);
            for (i, who) in [driver, gunner].into_iter().enumerate() {
                let receiver = &crew.members[who].receiver;
                let apart = |row: &[f64]| (row[r::POSITION] - at[0]).hypot(row[r::POSITION + 2] - at[2]);
                let Some(row) = receiver.active().filter(|row| row[r::KIND] == f64::from(k::VEHICLE)).min_by(|a, b| apart(&a[..]).total_cmp(&apart(&b[..]))) else { continue };
                if apart(&row[..]) < 3. { placed[i] += 1; }
                if receiver.vehicle_seats(row[r::ID] as u32, row[r::GENERATION] as u32).count_ones() == 2 { both_seats[i] += 1; }
                shown_low[i] = shown_low[i].min(row[r::POWER]);
            }
        }
    }
    let end = place(&crew);
    let fired = rounds_now(&crew);
    let rounds: Vec<u32> = fired.iter().zip(fired_at_start).map(|(a, b)| a - b).collect();
    let went = (end[0] - start[0]).hypot(end[2] - start[2]);
    println!("CREW {{\"query\":\"{query}\",\"class\":\"{class}\",\"seats\":{:?},\"metres\":{went:.1},\"topSpeed\":{top:.2},\"bar\":{bar:?},\"lowestEnergy\":{lowest:.1},\"ticksBoosting\":{boosted},\"roundsBySeat\":{rounds:?},\"samples\":{samples},\"placedWithin3m\":{placed:?},\"bothSeatsShown\":{both_seats:?},\"lowestEnergyShown\":{shown_low:?}}}", held(&crew));
    assert!(went > 20., "the driver drove it: {went:.1} m");
    assert!(boosted > 60 && lowest < bar.unwrap_or(0.), "it boosted on the driver's hold: {boosted} ticks, lowest {lowest}");
    assert!(rounds[1] > 0 && rounds[0] == 0, "the gunner's trigger fired the gunner's weapon only: {rounds:?}");
    for i in 0..2 {
        assert!(placed[i] + 1 >= samples && both_seats[i] + 1 >= samples, "client {i} was shown the hull and both seats: {placed:?} {both_seats:?} of {samples}");
        assert!(shown_low[i] < bar.unwrap_or(0.), "client {i} was shown the hull's energy fall: {shown_low:?}");
    }
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn an_online_gunner_mans_a_turret_and_both_clients_see_its_aim() {
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let env = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.into());
    // Kashyyyk by default: on Mygeeto the turret nearest a post of the team stands where the walk below (straight
    // on, a sidestep when stopped) cannot reach it (it ends 12.6 m short); `BFE_CREW_MAP` picks another map.
    let (bare, era) = (env("BFE_CREW_MAP", "kas2"), env("BFE_CREW_ERA", "cw"));
    let team = 1.0;
    let options = Options { family: GameFamily::Swbf2, map: bare.clone(), mode: "con".into(), side: if era == "cw" { "rep" } else { "all" }.into(), seed: 1,
        bots: Bots::read("classic", "medium", "full"), ..Default::default() };
    let selection = MissionSelection { family: GameFamily::Swbf2, map: bare.clone(), era, mode: "con".into(), seed: 1 };
    let content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let host = NativeWorldHost::developer_mission(&content, &options, &selection, MissionPreferences { bots_per_team: Some(2), ..Default::default() }, 1).unwrap();
    let query = host.query.clone();
    let mut crew = Crew::join(host, &prepared_root(), &query, &bare, &["gunner", "other", "watcher"]);
    let (gunner, watcher) = (0, 2);
    assert_eq!([0, 2].map(|i| crew.host.player_team(&crew.members[i].peer)), [Some(team); 2], "players one and three are on team 1");
    let idle = vec![Act::default(); 3];
    for _ in 0..120 { crew.act(&idle); }
    // The turret: a standing one nearest a post of the team.
    let (turret, post) = crew.host.context.owned(|w| {
        let mut posts = Vec::new();
        w.post_census(|name, owner, at, active| if owner == team && active { posts.push((String::from_utf16_lossy(name), at)); });
        let mut best: Option<(f64, usize, String)> = None;
        w.turret_aims(|index, at, alive, _, _| {
            if !alive { return; }
            for (name, p) in &posts {
                let d = (p[0] - at[0]).hypot(p[2] - at[2]);
                if best.as_ref().is_none_or(|b| d < b.0) { best = Some((d, index, name.clone())); }
            }
        });
        best.map(|(_, index, name)| (index, name))
    }).unwrap().expect("a standing turret near a post of the team");
    let aim = |crew: &Crew| crew.host.context.owned(|w| {
        let mut out = ([0.; 3], false, [0.; 4]);
        w.turret_aims(|index, at, _, gunner, aim| if index == turret { out = (at, gunner.is_some(), aim); });
        out
    }).unwrap();
    let id_of = |table: &str, name: &str| crew.host.registry_descriptor[table].as_array().unwrap().iter()
        .find(|e| e[1].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))).map(|e| e[0].as_f64().unwrap() as u16);
    let soldier = crew.members[gunner].class.clone();
    let (class_id, post_id) = (id_of("classes", &soldier).unwrap(), id_of("posts", &post).unwrap());
    let deploy = Act { edges: vec![(3, [class_id.to_le_bytes(), post_id.to_le_bytes()].concat())], ..Default::default() };
    crew.act(&[deploy.clone(), Act::default(), deploy]);
    for _ in 0..600 {
        if [gunner, watcher].iter().all(|&i| crew.members[i].receiver.own.alive) { break; }
        crew.act(&idle);
    }
    assert!([gunner, watcher].iter().all(|&i| crew.members[i].receiver.own.alive), "both deploy");
    let codes = bfe_transport::layout::SWBF2_INPUT_CODES;
    let code = |name: &str| codes.iter().position(|c| *c == name).unwrap();
    let (forward, trigger) = (code("KeyW"), code("Mouse0"));
    let use_key = bfe_transport::layout::SWBF2_INPUT_ACTIONS.iter().position(|a| *a == "use").unwrap() as u8;
    // To the turret: where something stops him, a second and a half at right angles, each time on the other side.
    let mut looks = [[0.; 2]; 3];
    let (mut stood, mut detour, mut side, mut manned) = (crew.members[gunner].receiver.own.position, 0u32, 1.0_f64, false);
    for tick in 0..1800u32 {
        let own = &crew.members[gunner].receiver.own;
        if aim(&crew).1 && own.mount.is_some() && own.mount_kind == k::TURRET { manned = true; break; }
        let at = aim(&crew).0;
        let own = &crew.members[gunner].receiver.own;
        let (dx, dz) = (at[0] - own.position[0], at[2] - own.position[2]);
        let distance = dx.hypot(dz);
        if tick % 60 == 59 {
            if detour == 0 && distance > 5. && (own.position[0] - stood[0]).hypot(own.position[2] - stood[2]) < 0.5 {
                (side, detour) = (-side, 90);
            }
            stood = own.position;
        }
        let off = if detour > 0 { side * std::f64::consts::FRAC_PI_2 } else { 0. };
        detour = detour.saturating_sub(1);
        let mut turn = dx.atan2(dz) + off - own.yaw;
        while turn > std::f64::consts::PI { turn -= std::f64::consts::TAU; }
        while turn < -std::f64::consts::PI { turn += std::f64::consts::TAU; }
        looks[gunner][0] += (-turn * 120.).clamp(-80., 80.);
        let mut acts: Vec<Act> = looks.iter().map(|look| Act { look: *look, ..Default::default() }).collect();
        acts[gunner].held = if distance > 2. || off != 0. { vec![forward] } else { vec![] };
        if distance < 6. && tick % 10 == 0 { acts[gunner].edges.push((0, vec![use_key])); }
        crew.act(&acts);
    }
    let at = aim(&crew).0;
    let p = crew.members[gunner].receiver.own.position;
    assert!(manned, "the gunner mans the turret: {:.1} m from it", (at[0] - p[0]).hypot(at[2] - p[2]));
    for _ in 0..30 { crew.act(&idle); }
    // Turn slowly one way, fast the other, fire, then rest for a second: both clients are shown the turret's aim.
    let start = aim(&crew).2;
    let (mut most, mut mounted_weapon, mut seen, mut ask_seen) = ([0.0_f64; 2], 0u32, [0u32; 2], 0u32);
    let mut previous: [Option<f64>; 2] = [None; 2];
    for tick in 0..480u32 {
        let mut acts: Vec<Act> = looks.iter().map(|look| Act { look: *look, ..Default::default() }).collect();
        let counts = if tick < 180 { 4. } else if tick < 300 { -20. } else { 0. };
        looks[gunner][0] += counts;
        acts[gunner].look = looks[gunner];
        if (300..360).contains(&tick) && tick % 20 < 10 { acts[gunner].held.push(trigger); }
        crew.act(&acts);
        let lease = crew.members[gunner].receiver.own.mount;
        assert_eq!(crew.members[watcher].receiver.own.turret_ask, None, "watcher must never receive TURRET_AIM");
        assert!(
            crew.members[watcher].receiver.publications.iter().all(|f| f.row[r::SCHEMA] != bfe_sim::wire::turret_aim::SCHEMA),
            "watcher stream must hold no TURRET_AIM record"
        );
        if crew.members[gunner].receiver.own.mount_kind == k::TURRET {
            let receiver = &crew.members[gunner].receiver;
            if let Some((id, _, _)) = lease {
                if receiver.own.turret_ask.is_some_and(|(ask_tick, cur_id, _)| ask_tick == receiver.own.tick && cur_id == id) {
                    ask_seen += 1;
                }
            }
            if let Ok(Some(m)) = bfe_sim::prediction::corrections::own_mounted(&receiver.checkpoint[..receiver.checkpoint_length]) {
                assert_eq!((m.flags, m.value_count), (0, 6), "own mounted envelope keeps its released shape");
                if m.mode == 3 && m.weapon_count == 1 { mounted_weapon += 1; }
            }
        }
        for (i, who) in [gunner, watcher].into_iter().enumerate() {
            let Some((id, generation, _)) = lease else { continue };
            let Some(row) = crew.members[who].receiver.active().find(|row| row[r::KIND] == f64::from(k::TURRET)
                && row[r::ID] == f64::from(id) && row[r::GENERATION] == f64::from(generation)) else { continue };
            seen[i] += 1;
            if let Some(before) = previous[i] {
                let mut step = row[r::YAW] - before;
                while step > std::f64::consts::PI { step -= std::f64::consts::TAU; }
                while step < -std::f64::consts::PI { step += std::f64::consts::TAU; }
                most[i] = most[i].max(step.abs());
            }
            previous[i] = Some(row[r::YAW]);
        }
    }
    let end = aim(&crew).2;
    let shown: Vec<f64> = [gunner, watcher].iter().map(|&who| {
        let (id, generation, _) = crew.members[gunner].receiver.own.mount.unwrap();
        crew.members[who].receiver.active().find(|row| row[r::KIND] == f64::from(k::TURRET) && row[r::ID] == f64::from(id)
            && row[r::GENERATION] == f64::from(generation)).map_or(f64::NAN, |row| row[r::YAW])
    }).collect();
    let mut turned = end[0] - start[0];
    while turned > std::f64::consts::PI { turned -= std::f64::consts::TAU; }
    while turned < -std::f64::consts::PI { turned += std::f64::consts::TAU; }
    println!("TURRET {{\"query\":\"{query}\",\"turret\":{turret},\"post\":\"{post}\",\"serverStart\":{start:?},\"serverEnd\":{end:?},\"shownYaw\":{shown:?},\"largestStepPerTick\":{most:?},\"ticksSeen\":{seen:?},\"ticksWithMountedWeapon\":{mounted_weapon},\"ticksWithAskField\":{ask_seen}}}");
    assert!(turned.abs() > 0.2, "the gunner's mouse turned the turret: {turned:.3} rad");
    assert!(mounted_weapon >= 400, "the gunner's checkpoint carries the turret's weapon (its HUD): {mounted_weapon} of 480 ticks");
    assert!(ask_seen >= 400, "the gunner received TURRET_AIM for the manned 2005 turret: {ask_seen} of 480 ticks");
    let class_cap = match bare.as_str() { "kas2" | "myg1" => 1.5, "geo1" => 1.85, _ => 2.85 };
    let max_step = class_cap * 3. / 60. + 0.015;
    for i in 0..2 {
        assert!(seen[i] >= 470, "client {i} was shown the turret: {seen:?}");
        // Shared snapshots arrive at 20 Hz (3 ticks per sample); the cap catches any return to the old 3.8 rad/s rate (0.19 rad / 3 ticks).
        assert!(most[i] <= max_step, "client {i} yaw step {:.4} exceeded class cap {:.4} ({class_cap} rad/s)", most[i], max_step);
        let mut apart = shown[i] - end[0];
        while apart > std::f64::consts::PI { apart -= std::f64::consts::TAU; }
        while apart < -std::f64::consts::PI { apart += std::f64::consts::TAU; }
        assert!(apart.abs() < 1e-3, "client {i} rests on the server's aim: {:.4} against {:.4}", shown[i], end[0]);
    }
}

// Bot gunners at 2005 turrets in a server world with full bots and no player: how long bots man
// turrets and what their rounds hit, per map, three seeds of three minutes each. One `TURRETBOTS`
// line per map; run before and after a change to the turret's turn rule.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn bot_gunners_at_2005_turrets_census() {
    use bfe_sim::units::infantry::contact::Outcome;
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let maps = std::env::var("BFE_TURRET_MAPS").unwrap_or_else(|_| "myg1,kas2".into());
    for bare in maps.split(',') {
        let (mut manned, mut hits, mut damage, mut hull_hits, mut kills) = (0u32, 0u32, 0.0_f64, 0u32, 0u32);
        for seed in [1, 2, 3] {
            let options = Options { family: GameFamily::Swbf2, map: bare.into(), mode: "con".into(), side: "rep".into(), seed,
                bots: Bots::read("classic", "medium", "full"), ..Default::default() };
            let selection = MissionSelection { family: GameFamily::Swbf2, map: bare.into(), era: "cw".into(), mode: "con".into(), seed };
            let host = NativeWorldHost::developer_mission(&content, &options, &selection, MissionPreferences { bots_per_team: Some(16), ..Default::default() }, 1).unwrap();
            let query = host.query.clone();
            let mut crew = Crew::join(host, &prepared_root(), &query, bare, &[]);
            let (mut contacts, mut strikes) = crew.host.context.owned(|w| (w.infantry_contacts().map_or(0, |c| c.latest), w.hull_strikes().map_or(0, |s| s.latest))).unwrap();
            for _ in 0..10_800 {
                crew.act(&[]);
                crew.host.context.owned(|w| {
                    let mut gunners = Vec::new();
                    w.turret_aims(|_, _, _, gunner, _| if let Some(g) = gunner { gunners.push(g); });
                    manned += gunners.len() as u32;
                    if let Some(c) = w.infantry_contacts() {
                        for event in c.since(contacts) {
                            if event.outcome == Outcome::Hit && event.source.is_some_and(|s| gunners.contains(&s.slot)) && event.after < event.before {
                                hits += 1;
                                damage += event.before - event.after;
                                kills += u32::from(event.after <= 0.);
                            }
                        }
                        contacts = c.latest;
                    }
                    if let Some(s) = w.hull_strikes() {
                        hull_hits += s.since(strikes).filter(|h| h.source.is_some_and(|s| gunners.contains(&s.slot))).count() as u32;
                        strikes = s.latest;
                    }
                }).unwrap();
            }
        }
        let minutes = f64::from(manned) / 3600.;
        println!("TURRETBOTS {{\"map\":\"{bare}\",\"mannedMinutes\":{minutes:.2},\"soldierHits\":{hits},\"soldierKills\":{kills},\"soldierDamage\":{damage:.0},\"hullHits\":{hull_hits},\"hitsPerMannedMinute\":{:.2}}}",
            if minutes > 0. { f64::from(hits + hull_hits) / minutes } else { 0. });
    }
}

/// A server world's animated props now: per prop instance, its place.
fn server_props(host: &NativeWorldHost) -> BTreeMap<usize, [f64; 16]> {
    host.context.owned(|w| {
        let mut out = BTreeMap::new();
        w.world_animation_props(|_, instance, live, _| { out.insert(instance, *live); });
        out
    }).unwrap()
}

/// One battle of `query` run twice for 900 ticks, the mission's `first`
/// calls made at tick 300 and its `second` at 560: alone, and with a client
/// joining at tick 420. The client is sent the group clocks and places every
/// animated prop exactly where the server's world has it, tick by tick (a
/// change reaches him with the next publication); the joined battle's props
/// are the lone battle's. Returns the ticks he placed every prop exactly.
fn join_mid_battle(query: &str, bare: &str, first: &[(&str, bfe_sim::battle::ground_anims::AnimationCall)],
    second: &[(&str, bfe_sim::battle::ground_anims::AnimationCall)]) -> u32 {
    let root = prepared_root();
    let calls = |host: &NativeWorldHost, steps: &[(&str, bfe_sim::battle::ground_anims::AnimationCall)]| {
        host.context.owned(|w| for (group, call) in steps { assert!(w.world_animation_call(group, *call), "{group}"); }).unwrap();
    };
    let mut alone = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
    let groups = alone.context.owned(|w| w.world_animation_groups()).unwrap();
    let mut now = 1000.;
    let mut track_alone = Vec::new();
    for tick in 1..=900u32 {
        idle(&mut alone, &mut now, 1);
        track_alone.push(server_props(&alone));
        if tick == 300 { calls(&alone, first); }
        if tick == 560 { calls(&alone, second); }
    }
    let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
    let mut now = 1000.;
    let mut track = Vec::new();
    for tick in 1..=420u32 {
        idle(&mut host, &mut now, 1);
        track.push(server_props(&host));
        if tick == 300 { calls(&host, first); }
    }
    let mut pair = Pair::join(host, &root, query, bare, now);
    let content_query = bfe_family::swbf2::content_query(query, bare).unwrap();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    let content = crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root), bare, &content_query, textures, None).unwrap();
    let (mut client, _) = bfe_sim::space::build_space_world_anims(&content.content.battle, &[], &[]);
    assert!(!client.objects.is_empty(), "{bare} animates placed props");
    let (mut joined, mut exact, mut late) = (None, 0u32, 0u32);
    let mut server_clocks = Vec::new();
    while pair.host.tick < 900 {
        pair.turn(&[], vec![]);
        let tick = pair.host.tick;
        track.push(server_props(&pair.host));
        if tick == 560 { calls(&pair.host, second); }
        pair.host.context.owned(|w| w.world_animation_clocks(&mut server_clocks)).unwrap();
        let Some(clocks) = pair.receiver.world_anim_clocks.clone() else { continue };
        joined.get_or_insert(tick);
        // The clocks may differ from the server's own and place the same
        // (the Space record sends a group another covers whole as stopped):
        // what counts is every prop placed where the server has it.
        client.pose_from_clocks(&clocks, f64::from(tick));
        let server = server_props(&pair.host);
        if !client.objects.iter().all(|object| server.get(&object.prop_instance) == Some(&object.live_matrix)) {
            late += 1;
            continue;
        }
        exact += 1;
    }
    let named: Vec<String> = server_clocks.iter().map(|&(g, state, origin)| format!("{}:{state}@{origin}", groups[usize::from(g)])).collect();
    eprintln!("JOIN {bare}: {} props, clocks first held at tick {joined:?}; {exact} ticks every prop exact, {late} ticks waiting for a change; clocks at the end {named:?}",
        client.objects.len());
    assert!(joined.is_some_and(|at| at <= 430), "the clocks arrive with the join: {joined:?}");
    assert!(late <= 8, "a change arrives within a publication or two: {late}");
    assert_eq!(track.len(), track_alone.len());
    for (tick, (with_client, alone)) in track.iter().zip(&track_alone).enumerate() {
        assert_eq!(with_client, alone, "tick {}: the joined battle's props are the lone battle's", tick + 1);
    }
    assert_eq!(pair.receiver.error(), None);
    exact
}

// Mustafar (a map without terrain: its clocks travel in the Space record):
// the mission raises the lava platform as the battle begins; at tick 300 it
// drops (as when the mission's control post dies), at 560 it rises again.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_client_joining_mid_battle_places_the_animated_props_where_the_server_has_them() {
    use bfe_sim::battle::ground_anims::AnimationCall::{Pause, Play, Rewind};
    let exact = join_mid_battle("?map=swbf2/mus1&side=imp&mode=con&seed=1", "mus1",
        &[("lava_bridge_raise", Pause), ("lava_bridge_drop", Rewind), ("lava_bridge_drop", Play)],
        &[("lava_bridge_drop", Pause), ("lava_bridge_raise", Rewind), ("lava_bridge_raise", Play)]);
    assert!(exact >= 460, "{exact}");
    // Kashyyyk (a map with terrain: its own record): the sea gate goes down
    // at tick 300 (as when its panel dies) and up again at 560.
    let exact = join_mid_battle("?map=swbf2/kas2&side=imp&mode=con&seed=1", "kas2",
        &[("thegateup", Pause), ("thegatedown", Rewind), ("thegatedown", Play)],
        &[("thegatedown", Pause), ("thegateup", Rewind), ("thegateup", Play)]);
    assert!(exact >= 460, "{exact}");
}

// The real mission callbacks in the real phase order: Mustafar's DingDong callbacks (PlayAnimRise, PlayAnimDrop) and the
// Death Star's Panel-Chasm ones (PlayAnimExtend, PlayAnimRetract) run in a
// tick's tail, at every phase of the publication cadence and both ways. The
// server names the world animation record on these maps without terrain too,
// and on every tick a publication reaches him, a client of this build places
// every animated prop where the server has it, while a client released before
// (the Space record's groups in their order) shows each there or where it was
// placed, never a pose the server no longer gives it.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn mission_calls_in_the_tick_tail_reach_every_client_as_the_server_places() {
    use bfe_sim::wire::revisions::{Use, WORLD_ANIM};
    let root = prepared_root();
    for (query, bare, up, down) in [("?map=swbf2/mus1&side=imp&mode=con&seed=1", "mus1", "PlayAnimRise", "PlayAnimDrop"),
        ("?map=swbf2/dea1&side=imp&mode=con&seed=1", "dea1", "PlayAnimExtend", "PlayAnimRetract")] {
        let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
        let mut now = 1000.;
        idle(&mut host, &mut now, 60);
        let mut pair = Pair::join(host, &root, query, bare, now);
        let named = pair.receiver.swbf2_plan.as_ref().is_some_and(|plan| plan.kinds.iter().any(|(kind, used)| *kind == WORLD_ANIM && matches!(used, Use::Revision(_))));
        assert!(named, "{bare}: the server names the world animation record");
        let content_query = bfe_family::swbf2::content_query(query, bare).unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root), bare, &content_query, textures, None).unwrap();
        let (cold, _) = bfe_sim::space::build_space_world_anims(&content.content.battle, &[], &[]);
        let base: BTreeMap<usize, [f64; 16]> = cold.objects.iter().map(|o| (o.prop_instance, o.base_matrix)).collect();
        let (mut fresh, mut followed) = (0u32, 0u32);
        for step in 0..640u32 {
            if step % 100 == 0 && step <= 500 {
                let name = if (step / 100) % 2 == 0 { up } else { down };
                assert!(pair.host.context.owned(|w| w.mission_call(name)).unwrap(), "{bare} {name}");
            }
            pair.turn(&[], vec![]);
            let tick = pair.host.tick;
            if pair.receiver.latest as u32 != tick { continue; }
            let Some(clocks) = pair.receiver.world_anim_clocks.clone() else { continue };
            fresh += 1;
            let server = server_props(&pair.host);
            let mut client = cold.clone();
            client.pose_from_clocks(&clocks, f64::from(tick));
            let record = pair.receiver.space_online.as_ref().map(|s| s.frigate_clocks().to_vec()).unwrap_or_default();
            let in_order: Vec<(u16, u8, u32)> = record.iter().enumerate().filter(|(_, c)| c.0 != 0).map(|(g, &(s, o))| (g as u16, s, o)).collect();
            let mut old = cold.clone();
            old.pose_from_clocks(&in_order, f64::from(tick));
            for (new, released) in client.objects.iter().zip(&old.objects) {
                let held = server.get(&new.prop_instance);
                assert_eq!(Some(&new.live_matrix), held, "{bare} tick {tick}: {} placed as the server has it", new.name);
                let space_pose = pair.receiver.space_online.as_ref()
                    .and_then(|s| s.world_anim_matrix(new.prop_instance))
                    .map(|(m, _)| m);
                assert_eq!(space_pose.as_ref(), held, "{bare} tick {tick}: OnlineSpace pose and collision for {} match server", new.name);
                assert!(Some(&released.live_matrix) == held || Some(&released.live_matrix) == base.get(&released.prop_instance),
                    "{bare} tick {tick}: an old client shows {} where the server no longer has it", released.name);
                followed += u32::from(Some(&released.live_matrix) == held);
            }
        }
        eprintln!("TAIL {bare}: {fresh} ticks with a publication, every prop placed as the server has it; an old client followed {followed} prop ticks of {}", fresh as usize * cold.objects.len());
        assert!(fresh >= 150, "{bare}: {fresh}");
        assert_eq!(pair.receiver.error(), None);
    }
}

/// A prop's first collision body's world box now, by name.
fn prop_box(host: &NativeWorldHost, name: &str) -> [f64; 6] {
    host.context.owned(|w| {
        let mut found = None;
        w.world_animation_props(|n, _, _, body| if n.eq_ignore_ascii_case(name) { found = found.or(body); });
        found
    }).unwrap().unwrap_or_else(|| panic!("{name} has a body"))
}

fn within(b: &[f64; 6], p: [f64; 3]) -> bool { (0..3).all(|k| p[k] > b[k] && p[k] < b[k + 3]) }

/// A soldier's slot (a bot's) that can be stood somewhere.
fn a_soldier(host: &NativeWorldHost, at: [f64; 3]) -> u32 {
    (0..64).find(|&slot| host.context.owned(|w| w.probe_place(slot, at, 0.)).unwrap()).expect("a soldier to stand")
}

fn call(host: &NativeWorldHost, name: &str) { assert!(host.context.owned(|w| w.mission_call(name)).unwrap(), "{name}"); }

/// Runs until `name`'s box jumps (moves more than a metre in one tick) or
/// `ticks` pass, standing the soldier in `slot` at `at` every tick before;
/// the box before and after the jump.
fn until_jump(host: &mut NativeWorldHost, now: &mut f64, name: &str, slot: u32, at: [f64; 3], ticks: u32) -> ([f64; 6], [f64; 6]) {
    let mut before = prop_box(host, name);
    for _ in 0..ticks {
        host.context.owned(|w| w.probe_place(slot, at, 0.)).unwrap();
        idle(host, now, 1);
        let after = prop_box(host, name);
        if (0..6).any(|k| (after[k] - before[k]).abs() > 1.0) { return (before, after); }
        before = after;
    }
    panic!("{name} never jumped");
}

// Kashyyyk's sea gate rises (PlayAnimUp) under vehicles parked across its
// line while it was down: moving world props are not vehicle hulls, so every
// ground vehicle kind on Kashyyyk (hover tank, speederbike, treaded tank) is
// carried/pushed by it and ends outside the gate, never straddling it nor
// perched atop the 1 m blade (walkers are also covered by sim's `moving_world_props_carry_hovers_and_push_walkers_unlike_vehicle_hulls`).
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_rising_sea_gate_leaves_every_vehicle_kind_beside_it() {
    let root = prepared_root();
    let mut errors = Vec::new();
    for (label, side, prefer_sub) in [
        ("hover tank", "imp", "fightertank"),
        ("combat speeder", "imp", "combatspeeder"),
        ("speederbike", "imp", "speederbike"),
        ("treaded tank", "cis", "snail"),
    ] {
        let query = format!("?map=swbf2/kas2&side={side}&mode=con&seed=1&bots=0");
        let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, &query, 1, OPEN).unwrap();
        let mut now = 1000.;
        idle(&mut host, &mut now, 30);
        let shut = prop_box(&host, "gate01");
        call(&host, "PlayAnimDown");
        idle(&mut host, &mut now, 220);
        let down = prop_box(&host, "gate01");
        assert!(down[4] < shut[4] - 5.0, "the gate went down: {down:?}");
        let picked = host.context.owned(|w| {
            let mut found = None;
            w.vehicle_places(|i, name, at, _, _| {
                if at == [0.0; 3] || found.is_some() { return; }
                if name.to_ascii_lowercase().contains(prefer_sub) {
                    found = Some((i, name.to_string()));
                }
            });
            found
        }).unwrap();
        let Some((vehicle, class_name)) = picked else {
            panic!("no {label} ({prefer_sub}) vehicle found on kas2 ({side})");
        };
        let thin_z = shut[5] - shut[2] < shut[3] - shut[0];
        let across = [0.5 * (shut[0] + shut[3]), shut[1] + 1.5, 0.5 * (shut[2] + shut[5])];
        assert!(host.context.owned(|w| w.place_vehicle(vehicle, across)).unwrap());
        idle(&mut host, &mut now, 15);
        let before_rise = host.context.owned(|w| { let mut p = [0.0; 3]; w.vehicle_places(|i, _, at, _, _| if i == vehicle { p = at; }); p }).unwrap();
        call(&host, "PlayAnimUp");
        idle(&mut host, &mut now, 220);
        let up = prop_box(&host, "gate01");
        let at = host.context.owned(|w| { let mut p = [0.0; 3]; w.vehicle_places(|i, _, at, _, _| if i == vehicle { p = at; }); p }).unwrap();
        let (axis, half) = if thin_z { (2, 0.5 * (up[5] - up[2])) } else { (0, 0.5 * (up[3] - up[0])) };
        let off = (at[axis] - 0.5 * (up[axis] + up[axis + 3])).abs();
        eprintln!("GATE {label} ({class_name}) before_rise {before_rise:?} -> after {at:?}, gate {up:?}: {off:.2} m off the gate's middle");
        if (up[4] - shut[4]).abs() >= 0.5 { errors.push(format!("{label}: gate did not rise: {up:?}")); }
        if !(off > half + 0.8 && off < 12.0) { errors.push(format!("{label} ({class_name}) ends beside the gate, not across it or driven off: {off:.2} m")); }
        if at[1] >= up[4] - 2.0 { errors.push(format!("{label} ({class_name}) is not perched on the gate's top: {at:?}")); }
    }
    assert!(errors.is_empty(), "gate vehicle failures:\n{}", errors.join("\n"));
}

// A prop that jumps in one tick never leaves a soldier or deployed item inside
// it, tested on all three maps' real props with the
// scripts' real call orders:
// - Kashyyyk (gate01): PlayAnimUp -> PlayAnimDown (rewinds lowering, snaps shut
//   through the breach where the soldier stands): put out past nearest side;
// - Mustafar (lavatrap): PlayAnimDrop -> PlayAnimRise (mid-rise) -> PlayAnimDrop
//   (rewinds drop, real catwalk at local y = -1.0 jumps up 3+ m under the
//   soldier and mine standing on the catwalk): both end on the raised catwalk;
// - Death Star (bridge1 AND takbridgeleft): retract -> mid-extend -> retract
//   (rewinds retraction, bridge jumps out through where the soldier stands):
//   stood on the deck.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn a_jumping_prop_never_leaves_a_soldier_or_item_inside_it() {
    let root = prepared_root();
    // 1. Kashyyyk's sea gate.
    let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, "?map=swbf2/kas2&side=imp&mode=con&seed=1", 1, OPEN).unwrap();
    let mut now = 1000.;
    idle(&mut host, &mut now, 30);
    let shut = prop_box(&host, "gate01");
    call(&host, "PlayAnimDown");
    idle(&mut host, &mut now, 900);
    let breach = [0.5 * (shut[0] + shut[3]), shut[1] + 0.1, 0.5 * (shut[2] + shut[5])];
    let slot = a_soldier(&host, breach);
    call(&host, "PlayAnimUp");
    idle(&mut host, &mut now, 30);
    call(&host, "PlayAnimDown");
    let (_, jumped) = until_jump(&mut host, &mut now, "gate01", slot, breach, 30);
    let feet = host.context.owned(|w| w.probe_feet(slot)).unwrap().expect("the soldier lives");
    eprintln!("JUMP kas2 gate {jumped:?}: feet {feet:?}");
    assert!(within(&jumped, breach), "the gate jumped through where he stood");
    assert!(![0.3, 1.2].iter().any(|up| within(&jumped, [feet[0], feet[1] + up, feet[2]])), "left inside the gate: {feet:?}");

    // 2. Mustafar's lava platform on its REAL catwalk deck (local y = -1.0,
    //    world x in [-52.65, -48.71], z in [-38.23, 6.78], y = box[1] + 0.1).
    let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, "?map=swbf2/mus1&side=imp&mode=con&seed=1", 1, OPEN).unwrap();
    let mut now = 1000.;
    idle(&mut host, &mut now, 30);
    call(&host, "PlayAnimDrop");
    idle(&mut host, &mut now, 400);
    call(&host, "PlayAnimRise");
    idle(&mut host, &mut now, 100);
    let mid = prop_box(&host, "lavatrap");
    let catwalk_y = mid[1] + 0.1;
    let deck = [-50.7, catwalk_y + 0.05, -16.0];
    let slot = a_soldier(&host, deck);
    let mine = host.context.owned(|w| w.place_test_item([-50.7, catwalk_y + 0.06, -14.0])).unwrap().expect("placed test mine");
    idle(&mut host, &mut now, 1);
    let on = host.context.owned(|w| w.probe_feet(slot)).unwrap().unwrap();
    call(&host, "PlayAnimDrop");
    let (before, jumped) = until_jump(&mut host, &mut now, "lavatrap", slot, on, 30);
    let feet = host.context.owned(|w| w.probe_feet(slot)).unwrap().expect("the soldier lives");
    let mine_after = host.context.owned(|w| w.item_position(mine)).unwrap().expect("mine still live");
    let raised_catwalk = jumped[1] + 0.1;
    eprintln!("JUMP mus1 catwalk {before:?} -> {jumped:?} (deck y={raised_catwalk:.2}): feet {feet:?}, mine {mine_after:?}");
    assert!(jumped[1] > before[1] + 1.0, "the catwalk jumped up");
    assert!(feet[1] >= raised_catwalk - 0.15 && feet[1] <= raised_catwalk + 1.0,
        "soldier stood on the raised catwalk (y={raised_catwalk:.2}), not dropped underneath or thrown onto overhead pipes: {feet:?}");
    assert!((mine_after[1] - raised_catwalk).abs() < 0.5,
        "mine rode up onto the raised catwalk (y={raised_catwalk:.2}): {mine_after:?}");

    // 3. Death Star's main bridge (bridge1) and Tak bridge (takbridgeleft).
    for (prop_name, extend_fn, retract_fn, wait_retract, mid_ticks) in [
        ("bridge1", "PlayAnimExtend", "PlayAnimRetract", 400u32, 20u32),
        ("takbridgeleft", "PlayAnimTakExtend", "PlayAnimTakRetract", 400u32, 20u32),
    ] {
        let mut host = NativeWorldHost::load_battle(&root, GameFamily::Swbf2, "?map=swbf2/dea1&side=imp&mode=con&seed=1", 1, OPEN).unwrap();
        let mut now = 1000.;
        idle(&mut host, &mut now, 300);
        let out = prop_box(&host, prop_name);
        call(&host, retract_fn);
        idle(&mut host, &mut now, wait_retract);
        let back = prop_box(&host, prop_name);
        call(&host, extend_fn);
        idle(&mut host, &mut now, mid_ticks);
        let long = if out[3] - out[0] > out[5] - out[2] { 0 } else { 2 };
        let far_high = (out[long + 3] - back[long + 3]).abs() > (out[long] - back[long]).abs();
        let mut tip = [0.5 * (out[0] + out[3]), out[4] - 0.2, 0.5 * (out[2] + out[5])];
        tip[long] = if far_high { out[long + 3] - 0.6 } else { out[long] + 0.6 };
        let slot = a_soldier(&host, tip);
        call(&host, retract_fn);
        let (_, jumped) = until_jump(&mut host, &mut now, prop_name, slot, tip, 30);
        let feet = host.context.owned(|w| w.probe_feet(slot)).unwrap().expect("the soldier lives");
        eprintln!("JUMP dea1 {prop_name} {jumped:?}: feet {feet:?}");
        assert!(within(&jumped, [tip[0], tip[1] + 0.15, tip[2]]), "{prop_name} jumped through where he stood");
        assert!(![0.15, 1.2].iter().any(|up| within(&jumped, [feet[0], feet[1] + up, feet[2]])), "left inside {prop_name}: {feet:?}");
        assert!(feet[1] >= jumped[4] - 0.1, "stood on {prop_name}'s deck: {feet:?}");
    }
}

#[test]
fn a_client_and_server_join_across_optional_attached_set_pieces() {
    use bfe_content::files::DirFiles;
    use bfe_content_native::fingerprint::hash_for_family;
    let base_dir = std::env::temp_dir().join(format!("bfe-pair-attached-base-{}", std::process::id()));
    let with_dir = std::env::temp_dir().join(format!("bfe-pair-attached-with-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let _ = std::fs::remove_dir_all(&with_dir);
    let base_root = common::minimal_content_dir(&base_dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&base_root), &["cw"]);
    let with_root = common::minimal_content_dir(&with_dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&with_root), &["cw"]);
    let attached_dir = GameFamily::Swbf2.content_dir(&with_root).join("attached/yard");
    std::fs::create_dir_all(&attached_dir).unwrap();
    let verts: [f32; 24] = [0., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 1., 0., 0., 1., 0., 0., 1., 0., 0., 1.];
    let vbytes: Vec<u8> = verts.iter().flat_map(|v| v.to_le_bytes()).collect();
    let ibytes: Vec<u8> = [0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
    std::fs::write(attached_dir.join("props.bin"), &vbytes).unwrap();
    std::fs::write(attached_dir.join("props_index.bin"), &ibytes).unwrap();
    std::fs::write(
        attached_dir.join("props.json"),
        r#"{"family":"swbf2","models":{"statue":[{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"flags":1}]},"skeletons":{"statue":[{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]},"textures":{},"instances":[{"base":"prop","model":"statue","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#,
    )
    .unwrap();

    let query = "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli";
    let content_query = bfe_family::swbf2::content_query(query, "yard").unwrap();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    for (server_root, client_root, client_expects_attached) in [
        (&base_root, &with_root, true),
        (&with_root, &base_root, false),
    ] {
        let host = NativeWorldHost::load_battle(server_root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
        let client_folder = GameFamily::Swbf2.content_dir(client_root);
        let client_fp = hash_for_family(&DirFiles::from_resolved_root(&client_folder, GameFamily::Swbf2), GameFamily::Swbf2, &content_query).unwrap();
        assert_eq!(host.fingerprint, client_fp, "optional attached pack must not change the 2005 fingerprint");
        let content = crate::scene::Scene::online_content_swbf2(&client_folder, "yard", &content_query, textures, None).unwrap();
        assert_eq!(content.attached_props.is_some(), client_expects_attached);
        let mut pair = Pair::join(host, client_root, query, "yard", 1000.);
        let mut judge = Judge::default();
        for _ in 0..60 {
            pair.turn(&[], vec![]);
            judge.see(&pair);
        }
        judge.verdict(50);
    }
    let _ = std::fs::remove_dir_all(&base_dir);
    let _ = std::fs::remove_dir_all(&with_dir);
}

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and BFE_SWBF2_PREPARED_WITH_ATTACHED"]
fn a_client_and_server_join_across_optional_attached_set_pieces_on_jabbas_palace() {
    use bfe_content::files::DirFiles;
    use bfe_content_native::fingerprint::hash_for_family;
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let base_content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let with_content = std::path::PathBuf::from(
        std::env::var_os("BFE_SWBF2_PREPARED_WITH_ATTACHED").expect("BFE_SWBF2_PREPARED_WITH_ATTACHED"),
    );
    let root_of = |p: &std::path::Path| p.parent().and_then(std::path::Path::parent).expect("<root>/swbf2/.content").to_path_buf();
    let (base_root, with_root) = (root_of(&base_content), root_of(&with_content));
    let options = Options {
        family: GameFamily::Swbf2,
        map: "tat3".into(),
        mode: "con".into(),
        side: "imp".into(),
        seed: 1,
        bots: Bots::read("classic", "medium", "full"),
        ..Default::default()
    };
    let selection = MissionSelection { family: GameFamily::Swbf2, map: "tat3".into(), era: "gcw".into(), mode: "con".into(), seed: 1 };
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };

    for (label, server_content, client_root, client_expects_attached) in [
        ("client-with-attached -> server-without-attached", &base_content, &with_root, true),
        ("client-without-attached -> server-with-attached", &with_content, &base_root, false),
    ] {
        let host = NativeWorldHost::developer_mission(
            server_content,
            &options,
            &selection,
            MissionPreferences { bots_per_team: Some(4), ..Default::default() },
            1,
        )
        .unwrap();
        let query = host.query.clone();
        let content_query = bfe_family::swbf2::content_query(&query, "tat3").unwrap();
        let client_folder = GameFamily::Swbf2.content_dir(client_root);
        let client_fp = hash_for_family(
            &DirFiles::from_resolved_root(&client_folder, GameFamily::Swbf2),
            GameFamily::Swbf2,
            &content_query,
        )
        .unwrap();
        assert_eq!(host.fingerprint, client_fp, "{label}: fingerprint mismatch");
        let content = crate::scene::Scene::online_content_swbf2(&client_folder, "tat3", &content_query, textures, None).unwrap();
        assert_eq!(content.attached_props.is_some(), client_expects_attached, "{label}: attached pack presence");
        if client_expects_attached {
            let models: Vec<String> = content
                .attached_props
                .as_ref()
                .unwrap()
                .props
                .get("instances")
                .and_then(bfe_content::Value::as_array)
                .unwrap()
                .iter()
                .filter_map(|i| i.get("model").and_then(bfe_content::Value::as_str).map(str::to_owned))
                .collect();
            assert!(models.iter().any(|m| m == "tat3_bldg_jabba"), "{label}: Jabba missing: {models:?}");
            assert!(models.iter().any(|m| m == "tat3_bldg_rancor"), "{label}: Rancor missing: {models:?}");
        }
        let defs = content.defs().unwrap();
        let client_registry = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
        assert_eq!(host.registry_descriptor, client_registry, "{label}: registry mismatch");
        let mut pair = Pair::join_as(host, client_root, &query, "tat3", 1000., false);
        let mut judge = Judge::default();
        for _ in 0..180 {
            pair.turn(&[], vec![]);
            judge.see(&pair);
        }
        assert_eq!(pair.receiver.error(), None, "{label}: receiver error");
        judge.verdict(120);
        println!("ATTACHED_CROSS_JOIN OK {label} fp={client_fp}");
    }
}

/// A map's haze pack (haze/<map>/) is drawing only: a client with it joins a server without
/// it and the reverse, the fingerprints equal, and only the client with the pack has the haze.
#[test]
fn a_client_and_server_join_across_the_optional_haze_pack() {
    use bfe_content::files::DirFiles;
    use bfe_content_native::fingerprint::hash_for_family;
    let base_dir = std::env::temp_dir().join(format!("bfe-pair-haze-base-{}", std::process::id()));
    let with_dir = std::env::temp_dir().join(format!("bfe-pair-haze-with-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let _ = std::fs::remove_dir_all(&with_dir);
    let base_root = common::minimal_content_dir(&base_dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&base_root), &["cw"]);
    let with_root = common::minimal_content_dir(&with_dir);
    common::invented_mission(&GameFamily::Swbf2.content_dir(&with_root), &["cw"]);
    let haze_dir = GameFamily::Swbf2.content_dir(&with_root).join("haze/yard");
    std::fs::create_dir_all(haze_dir.join("textures")).unwrap();
    std::fs::write(haze_dir.join("textures/fluffy.png"), [0u8; 8]).unwrap();
    std::fs::write(
        haze_dir.join("haze.json"),
        r#"{"atmosphere":{"fogCloud":{"texture":"fluffy","range":[60,100],"color":[168,172,180,128],"velocity":[5,0],"rotation":0.1,"height":16,"size":28,"density":60,"cell":256},"dust":null},"textures":{"fluffy":"textures/fluffy.png"}}"#,
    )
    .unwrap();

    let query = "?map=swbf2/yard&side=rep&ai=off&seed=1&mode=eli";
    let content_query = bfe_family::swbf2::content_query(query, "yard").unwrap();
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    for (server_root, client_root, client_has_haze) in [(&base_root, &with_root, true), (&with_root, &base_root, false)] {
        let host = NativeWorldHost::load_battle(server_root, GameFamily::Swbf2, query, 1, OPEN).unwrap();
        let client_folder = GameFamily::Swbf2.content_dir(client_root);
        let client_fp = hash_for_family(&DirFiles::from_resolved_root(&client_folder, GameFamily::Swbf2), GameFamily::Swbf2, &content_query).unwrap();
        assert_eq!(host.fingerprint, client_fp, "the optional haze pack must not change the 2005 fingerprint");
        let content = crate::scene::Scene::online_content_swbf2(&client_folder, "yard", &content_query, textures, None).unwrap();
        assert_eq!(content.map["atmosphere"].is_object(), client_has_haze);
        if client_has_haze {
            assert_eq!(content.texture_paths.get("fluffy").map(String::as_str), Some("haze/yard/textures/fluffy.png"));
        }
        let mut pair = Pair::join(host, client_root, query, "yard", 1000.);
        let mut judge = Judge::default();
        for _ in 0..60 {
            pair.turn(&[], vec![]);
            judge.see(&pair);
        }
        judge.verdict(50);
    }
    let _ = std::fs::remove_dir_all(&base_dir);
    let _ = std::fs::remove_dir_all(&with_dir);
}

/// The same on real prepared content: Dagobah (its FogCloud band) and Kamino (its placed
/// mist), each way round, 180 ticks of play.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED and BFE_SWBF2_PREPARED_WITH_HAZE"]
fn a_client_and_server_join_across_the_optional_haze_pack_on_prepared_maps() {
    use bfe_content::files::DirFiles;
    use bfe_content_native::fingerprint::hash_for_family;
    use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
    let base_content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let with_content = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED_WITH_HAZE").expect("BFE_SWBF2_PREPARED_WITH_HAZE"));
    let root_of = |p: &std::path::Path| p.parent().and_then(std::path::Path::parent).expect("<root>/swbf2/.content").to_path_buf();
    let (base_root, with_root) = (root_of(&base_content), root_of(&with_content));
    let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
    for (map, era, side) in [("dag1", "cw", "rep"), ("kam1", "cw", "rep")] {
        let options = Options {
            family: GameFamily::Swbf2,
            map: map.into(),
            mode: "con".into(),
            side: side.into(),
            seed: 1,
            bots: Bots::read("classic", "medium", "full"),
            ..Default::default()
        };
        let selection = MissionSelection { family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: "con".into(), seed: 1 };
        for (label, server_content, client_root, client_has_haze) in [
            ("client-with-haze -> server-without-haze", &base_content, &with_root, true),
            ("client-without-haze -> server-with-haze", &with_content, &base_root, false),
        ] {
            let host = NativeWorldHost::developer_mission(server_content, &options, &selection, MissionPreferences { bots_per_team: Some(4), ..Default::default() }, 1).unwrap();
            let query = host.query.clone();
            let content_query = bfe_family::swbf2::content_query(&query, map).unwrap();
            let client_folder = GameFamily::Swbf2.content_dir(client_root);
            let client_fp = hash_for_family(&DirFiles::from_resolved_root(&client_folder, GameFamily::Swbf2), GameFamily::Swbf2, &content_query).unwrap();
            assert_eq!(host.fingerprint, client_fp, "{map} {label}: fingerprint mismatch");
            let content = crate::scene::Scene::online_content_swbf2(&client_folder, map, &content_query, textures, None).unwrap();
            assert_eq!(content.map["atmosphere"].is_object(), client_has_haze, "{map} {label}: haze presence");
            let defs = content.defs().unwrap();
            let client_registry = crate::online::replicas::registry_descriptor(&defs.registry, GameFamily::Swbf2);
            assert_eq!(host.registry_descriptor, client_registry, "{map} {label}: registry mismatch");
            let mut pair = Pair::join_as(host, client_root, &query, map, 1000., false);
            let mut judge = Judge::default();
            for _ in 0..180 {
                pair.turn(&[], vec![]);
                judge.see(&pair);
            }
            assert_eq!(pair.receiver.error(), None, "{map} {label}: receiver error");
            judge.verdict(120);
            println!("HAZE_CROSS_JOIN OK {map} {label} fp={client_fp}");
        }
    }
}
