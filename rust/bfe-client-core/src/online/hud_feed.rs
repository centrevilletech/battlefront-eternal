//! Battle HUD events raised by received network facts. presentFeedback
//! calls BattleHud.hit, damageFrom
//! and killMessage; presentEntityEvent's "shot"
//! calls BattleHud.noteShot.
//! HudModel owns every ring, arc, line, fade and radar flash; this module
//! only decides which command a fact raises and with which arguments.
use super::hud::HudOwnSummary;
use super::radar::Teams;
use super::receiver::Receiver;
use super::roster::Character;
use bfe_content::defs::Defs;
use bfe_presentation::network::Session;
use bfe_presentation::network_layout::{net_kind as k, net_limits as l, net_record as r};
use bfe_render::hud_model::{layout::HudCommand as C, HudModel};
use bfe_sim::host::journal::SQUAD_LABELS;
use std::collections::HashMap;

/// Where the commands go: the battle's HudModel. Tests record them instead,
/// since the model's rings, arcs and lines are private to its own crate.
pub trait Sink {
    fn event(&mut self, kind: u32, a: f64, b: f64, c: f64, d: f64);
    /// An uppercase text handle (HudInput.text(value, true)).
    fn text(&mut self, value: &str) -> u32;
    fn player_name(&mut self, name: &str) -> u32 { self.text(name) }
    /// Whether a sensor, or a rule that shows it in full, had this unit on the map in the last frame.
    fn sighted(&self, _unit: usize, _generation: f64) -> bool {
        false
    }
    /// Marks the kill line just emitted via [`C::KILL`] as not involving the local player, so
    /// switching to `KILL FEED: MY KILLS AND DEATHS` can hide it immediately.
    fn mark_other_kill(&mut self) {}
}
impl Sink for HudModel {
    fn event(&mut self, kind: u32, a: f64, b: f64, c: f64, d: f64) {
        HudModel::event(self, kind, a, b, c, d);
    }
    fn text(&mut self, value: &str) -> u32 {
        self.add_text(value, true)
    }
    // Capitals as every line of this feed, but not the text language's: its rules are not the name's.
    fn player_name(&mut self, name: &str) -> u32 { self.add_text(&name.to_uppercase(), false) }
    fn sighted(&self, unit: usize, generation: f64) -> bool {
        HudModel::sighted(self, unit, generation)
    }
    fn mark_other_kill(&mut self) {
        HudModel::mark_other_kill(self);
    }
}

// decodeFeedback: damage (3) and death (4) records are 78 bytes, and their
// expiry is the record tick plus 18.
const FEEDBACK_BYTES: usize = 78;
const FEEDBACK_EXPIRY: f64 = 18.;
// decodePresentation: a presentation event may wait 120 ticks for its unit.
const PRESENTATION_EXPIRY: f64 = 120.;
// a unit's state summary is 100000 plus its id, and
// 65535 is a unit without a Character.
const UNIT_STATE_ID: f64 = 100000.;
const NO_SLOT: u16 = 65535;
// captureUnitState's header: id u32, flags u8, two f32 clocks, then the
// roster slot.
const UNIT_STATE_SLOT: usize = 13;
// The repair key's length byte, after the slot, two selected weapons (u16
// each) and the weapon count; its text follows.
const UNIT_STATE_REPAIR: usize = 20;
// a building's state summary is 200000 plus its number.
pub(crate) const BUILDING_STATE_ID: u32 = 200_000;
// humanName() for the client's own player without a name.
const HUMAN_NAME: &str = "Player 1";
// killMessage's last name fallback.
const SOLDIER: &str = "Soldier";
// A burst of fire from units this client has not built yet is bounded.
const WAITING: usize = 64;
// The publisher writes a player's own spawn list every sixth tick and sends
// that one for the ticks between, so it can be this much older than its tick.
const LIST_AGE: f64 = 5.;
// isCommandClass: the vehicle bases that are command
// posts while they live, and how many of them one frame may lose.
const COMMAND_BASES: [&str; 2] = ["commandwalker", "commandhover"];
pub const LOST: usize = 4;
// A hull's record while it burns out (ENTITY_VEHICLE_STATES' "dying").
const DYING: f64 = 6.;

/// decodeFeedback's fields in wire order. Generations and ids stay integers
/// so identity checks compare exactly what the server wrote.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feedback {
    pub target: (u32, u32),
    pub attacker: (u32, u32),
    pub position: [f64; 3],
    pub team: i32,
    pub attacker_team: i32,
    pub source: Option<[f64; 3]>,
}

// The presentation fields a "shot" needs. Unknown fields are ignored, as
// the client reads only the ones it names.
#[derive(serde::Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct Shot {
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    mount_generation: u32,
    #[serde(default)]
    seat: usize,
    #[serde(default)]
    weapon_id: u32,
    // When it was fired: its record's tick, not when it came.
    #[serde(skip)]
    tick: f64,
}

#[derive(serde::Deserialize)]
struct Kind<'a> {
    kind: &'a str,
}

// A "squad" event: the unit whose order the AI took, and which order.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Squad<'a> {
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    label: &'a str,
}

/// A repair lock as PlayerCombat keeps it (repairLockKey):
/// "l3" is the building numbered 3, "v12" the vehicle entity id 12, "" none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RepairLock {
    Building(usize),
    Vehicle(usize),
}

fn repair_lock(key: &[u8]) -> Option<RepairLock> {
    let (kind, digits) = key.split_first()?;
    let index = std::str::from_utf8(digits).ok()?.parse().ok()?;
    match kind {
        b'l' => Some(RepairLock::Building(index)),
        b'v' => Some(RepairLock::Vehicle(index)),
        _ => None,
    }
}

// A building's persistent state (captureWorldPresentation,
// src/runtime/entity-world-state.js): its number, its look and its health
// (null for one that cannot be hurt), its team, then seven facts the HUD does not read.
#[derive(serde::Deserialize)]
struct BuildingState<'a>(
    usize,
    &'a str,
    Option<f64>,
    Option<f64>,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
    serde::de::IgnoredAny,
);

// One vehicle, for one life: every one of a 2004 battle, and the command
// vehicles of a 2005 one.
struct Hull {
    key: (u32, u32),
    class: usize,
    // A command vehicle is a post: empty, it stays its last crew's until
    // another hull replaces it, as MobilePost keeps it. Any other is
    // nobody's, as its record (`spawned`) says.
    command: bool,
    spawned: u8,
    // The seats taken, one bit each, the first of them with its rider's team
    // and the tick of his record, and who holds the hull by that.
    aboard: u16,
    crew: Option<(usize, u8, f64)>,
    team: u8,
    // The latest tick the holder's crew is known aboard at, the latest known to
    // be before that crew, the latest whole tick with nobody aboard, and when
    // the hull was first seen empty since its crew.
    since: f64,
    before: f64,
    vacant: f64,
    empty: Option<f64>,
    // How often another crew has had it, as far as is known. One side's can
    // follow another of the same.
    changes: u32,
    // The latest tick a shot or a sensor showed the hull at.
    shown: f64,
    // The first taken seat and its rider's team in the whole tick being read.
    then: Option<(usize, u8)>,
    seen: bool,
    living: bool,
    lost: bool,
}
impl Hull {
    fn take(&mut self, team: u8, tick: f64) {
        if self.team != team {
            self.before = self.before.max(self.since);
            self.team = team;
            (self.since, self.shown) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            self.changes += 1;
        }
        self.since = self.since.max(tick);
    }

    // Someone has boarded it empty: another crew, though maybe of the same side.
    // A shot from after the last tick it is known to have stood empty is their
    // own, come before the record of them, and what it showed stays.
    fn board(&mut self) {
        self.before = self.before.max(self.since).max(self.vacant);
        self.changes += u32::from(self.shown <= self.before);
    }

    // What a tick that has come whole says of who was aboard then, though no
    // frame showed that tick and it may be of long before.
    fn recall(&mut self, tick: f64) {
        let crew = self.then.map(|(_, team)| team);
        if self.crew.is_some() {
            if crew != Some(self.team) && tick > self.before {
                // The present crew came after that tick. What was found of the
                // hull later than it is still so.
                self.before = tick;
                self.changes += u32::from(self.shown <= tick);
            }
            return;
        }
        let Some(team) = crew else {
            self.vacant = self.vacant.max(tick);
            if tick < self.since {
                // The last crew came after that tick.
                self.before = self.before.max(tick);
            }
            return;
        };
        if let Some(empty) = self.empty.filter(|empty| tick > *empty) {
            // A crew came and went since it was first seen empty.
            self.before = self.before.max(empty);
            self.empty = Some(tick);
            self.changes += u32::from(self.shown <= tick);
        }
        if self.command && tick > self.since {
            // A post stays that crew's.
            self.take(team, tick);
        }
        if team == self.team {
            self.since = self.since.max(tick);
        } else {
            self.before = self.before.max(tick);
        }
    }
}

// What applyUnitState leaves on a unit that the kill
// feed reads: its Character slot and the hero flag, for one life.
#[derive(Clone, Copy)]
struct UnitState {
    generation: u32,
    slot: u16,
    hero: bool,
}

/// A unit as game.units.byId finds it: one life, what kind of thing it is,
/// its class or building, its team, and the radar's handle for it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Unit {
    pub id: u32,
    pub generation: u32,
    pub kind: u32,
    pub source: usize,
    pub team: f64,
    pub radar: usize,
}

/// The authored facts the events name: classDef.Label by class, and each
/// weapon's ShotDelay as the shooter's own arsenal, seat or turret holds it.
#[derive(Default)]
pub struct Tables {
    labels: Vec<String>,
    soldier_shots: HashMap<(usize, u32), f64>,
    seat_shots: HashMap<(usize, usize, u32), f64>,
    turret_shots: HashMap<usize, f64>,
    // A command vehicle class's post label (MobilePost.refresh: the
    // vehicle's label, else its class name), by registry class id.
    posts: Vec<Option<String>>,
}

impl Tables {
    // `buildings`: the props that are live buildings, in the order a
    // turret record counts them (LiveObjects.buildings).
    pub fn new(defs: &Defs, buildings: &[usize]) -> Self {
        let delay = |record: &bfe_content::Value| record.get("ShotDelay").and_then(bfe_content::Value::as_f64).unwrap_or(0.);
        let mut labels = vec![String::new(); defs.registry.classes.len() + 1];
        let mut soldier_shots = HashMap::new();
        for class in &defs.classes {
            let Some(id) = class.registry_id else { continue };
            if let Some(label) = class.record.get("Label").and_then(bfe_content::Value::as_str) {
                labels[id as usize] = label.to_string();
            }
            // arsenal.weapons.find(w => w.name === name): the first of a name.
            for weapon in class
                .weapons
                .iter()
                .chain(&class.award_weapons)
                .filter_map(|&index| defs.weapons.get(index))
            {
                if let Some(weapon_id) = weapon.registry_id {
                    soldier_shots.entry((id as usize, weapon_id as u32)).or_insert_with(|| delay(&weapon.record));
                }
            }
        }
        let mut seat_shots = HashMap::new();
        let mut posts = vec![None; defs.registry.classes.len() + 1];
        for vehicle in &defs.vehicles {
            let Some(id) = vehicle.registry_id else { continue };
            if vehicle.base.is_some_and(|base| COMMAND_BASES.contains(&defs.names.text(base))) {
                let label = vehicle.record.get("label").and_then(bfe_content::Value::as_str).filter(|label| !label.is_empty());
                posts[id as usize] = Some(label.unwrap_or(defs.names.text(vehicle.name)).to_string());
            }
            for (seat, def) in vehicle.seats.iter().enumerate() {
                for (weapon, weapon_id) in def.weapons.iter().zip(&def.weapon_ids) {
                    if let (Some(record), Some(weapon_id)) = (weapon.get("def"), weapon_id) {
                        seat_shots.entry((id as usize, seat, *weapon_id as u32)).or_insert_with(|| delay(record));
                    }
                }
            }
        }
        let mut turret_shots = HashMap::new();
        for prop in &defs.props {
            if let (Some(record), Some(building)) = (prop.record.get("weapon"), buildings.iter().position(|source| *source == prop.index)) {
                turret_shots.insert(building, delay(record));
            }
        }
        Self { labels, soldier_shots, seat_shots, turret_shots, posts }
    }

    /// Tables that name only one command vehicle class, and weapon 5 of soldier class 0.
    #[cfg(test)]
    pub fn with_command_class(class: usize) -> Self {
        let mut posts = vec![None; class + 1];
        posts[class] = Some(String::new());
        Self { posts, soldier_shots: HashMap::from([((0, 5), 0.2)]), ..Self::default() }
    }

    // presentEntityEvent's weapon: the mount's seat weapon of that name, a
    // turret's own weapon, else the shooter's own weapon of that name.
    fn shot_delay(&self, shot: &Shot, owner: Option<Unit>, mount: Option<Unit>) -> Option<f64> {
        let seat = mount
            .filter(|unit| unit.kind == k::VEHICLE)
            .and_then(|unit| self.seat_shots.get(&(unit.source, shot.seat, shot.weapon_id)));
        let turret = mount.filter(|unit| unit.kind == k::TURRET).and_then(|unit| self.turret_shots.get(&unit.source));
        let own = owner
            .filter(|unit| matches!(unit.kind, k::SOLDIER | k::DROIDEKA))
            .and_then(|unit| self.soldier_shots.get(&(unit.source, shot.weapon_id)));
        seat.or(turret).or(own).copied()
    }
}

pub struct Feed {
    tables: Tables,
    pub(super) squad_lines: [String; 4],
    units: HashMap<u32, UnitState>,
    // A player can be named exactly like a caption. Keep the two handles
    // separate so a caption's wording or casing rules never reach a player's name.
    texts: HashMap<String, u32>,
    names: HashMap<String, u32>,
    // Shots whose unit this client does not have yet, with their expiry tick.
    waiting: Vec<(f64, Shot)>,
    // The vehicles, and whether they go by their crews (2004), in the battle
    // (epoch) they belong to.
    hulls: Vec<Hull>,
    by_crew: bool,
    // The live record slots of the others who sit in something (2004).
    seated: [bool; l::SLOTS],
    // How many whole ticks have been read for crews that came and went.
    read: u32,
    // The player's team, and the newest tick received when he joined it.
    viewer: Option<(u8, f64)>,
    epoch: f64,
    // The own soldier's repair lock, for the life it was reported for.
    repair: Option<((u32, u32), RepairLock)>,
    // Each building's health by its number (NaN until its state arrives).
    buildings: Vec<f64>,
    building_teams: Vec<Option<u8>>,
    // BFE_HUD_TRACE names each hit, arc, kill line and message on stderr as
    // it is raised, for checking a battle's HUD against its log.
    trace: bool,
    // BFE_HUD_TRACE: the newest world tick received and the displayed tick, at this frame.
    trace_tick: [f64; 2],
    /// Whether the player's squad orders show: with no bots (aiMode off) there is no squad to order and the
    /// browser's game has no `ai.playerCommand`, so nothing shows.
    pub squads: bool,
    /// The killFeed setting: whether only the local player's kills and deaths show in the feed.
    pub own_kills_only: bool,
}

impl Feed {
    /// The roster slot of the character whose unit life (`id`, `generation`)
    /// the unit summaries named; none for a unit without one.
    pub(crate) fn unit_slot(&self, id: u32, generation: u32) -> Option<usize> {
        self.units.get(&id).filter(|unit| unit.generation == generation && unit.slot != u16::MAX).map(|unit| usize::from(unit.slot))
    }

    pub fn new(tables: Tables) -> Self {
        Self {
            tables,
            squad_lines: ["Follow me", "Move out", "Get in", "Get out"].map(String::from),
            // A battle admits a few hundred unit lives at once; the maps
            // grow only for a battle beyond that.
            units: HashMap::with_capacity(1024),
            texts: HashMap::with_capacity(256),
            names: HashMap::new(),
            waiting: Vec::with_capacity(WAITING),
            hulls: Vec::with_capacity(l::SLOTS),
            by_crew: false,
            seated: [false; l::SLOTS],
            read: 0,
            viewer: None,
            epoch: f64::NAN,
            repair: None,
            buildings: Vec::with_capacity(256),
            building_teams: Vec::with_capacity(256),
            trace: std::env::var_os("BFE_HUD_TRACE").is_some(),
            trace_tick: [0.; 2],
            squads: true,
            own_kills_only: false,
        }
    }

    // A new battle (epoch) forgets the old one's unit identities, hulls, buildings and seats.
    // Whichever of frame and follow runs first in a frame does it, so
    // the first frame's records are kept.
    fn sync_epoch(&mut self, epoch: f64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.units.clear();
            self.hulls.clear();
            self.waiting.clear();
            self.viewer = None;
            self.read = 0;
            self.repair = None;
            self.buildings.clear();
            self.building_teams.clear();
        }
    }

    /// Reads who is aboard each vehicle, once a frame and before anything asks.
    /// The first occupied seat's team holds a hull, as the simulation counts it
    /// (`bfe_sim::seats::hulls::lease_views`). Its record gives the same side, but
    /// not when the crew changed.
    pub fn follow(&mut self, receiver: &Receiver) {
        self.sync_epoch(receiver.epoch);
        self.by_crew = receiver.control_family == bfe_family::GameFamily::Swbf1;
        let team = receiver.own.team;
        if self.viewer.is_none_or(|(known, _)| known != team) {
            self.viewer = Some((team, self.viewer.map_or(f64::NEG_INFINITY, |_| receiver.latest)));
        }
        for hull in &mut self.hulls {
            (hull.seen, hull.living, hull.aboard, hull.crew) = (false, false, 0, None);
        }
        for fact in receiver.active().filter(|fact| fact[r::KIND] == k::VEHICLE as f64) {
            let class = fact[r::CLASS_ID] as usize;
            let command = self.tables.posts.get(class).is_some_and(Option::is_some);
            if !command && !self.by_crew {
                continue;
            }
            let living = fact[r::DEAD] == 0. && fact[r::HEALTH] > 0. && fact[r::STATE] != DYING;
            let key = (fact[r::ID] as u32, fact[r::GENERATION] as u32);
            let spawned = fact[r::TEAM] as u8;
            if let Some(hull) = self.hulls.iter_mut().find(|hull| hull.key == key) {
                (hull.seen, hull.living, hull.spawned) = (true, living, spawned);
                hull.lost &= !living;
            } else if living && self.hulls.len() < self.hulls.capacity() {
                self.hulls.push(Hull {
                    key, class, command, spawned, aboard: 0, crew: None, team: spawned, since: f64::NEG_INFINITY,
                    before: f64::NEG_INFINITY, vacant: f64::NEG_INFINITY, empty: None, changes: 0,
                    shown: f64::NEG_INFINITY, then: None, seen: true, living, lost: false,
                });
            }
        }
        if self.by_crew {
            self.seated = [false; l::SLOTS];
            receiver.leases(|(id, generation, seat), team, tick, slot| {
                if let Some(slot) = slot {
                    self.seated[slot] = true;
                }
                if let Some(hull) = self.hulls.iter_mut().find(|hull| hull.key == (id, generation)) {
                    hull.aboard |= 1u16.checked_shl(seat as u32).unwrap_or(0);
                    if hull.crew.is_none_or(|(first, ..)| seat < first) {
                        hull.crew = Some((seat, team, tick));
                    }
                }
            });
        }
        // A wreck stays its last holder's for as long as it is here.
        for hull in self.hulls.iter_mut().filter(|hull| !hull.lost) {
            let stays = !hull.living || hull.command && self.by_crew;
            // Whose it is while empty says nothing of a crew never seen.
            let left = if stays { hull.team } else { hull.spawned };
            let (team, tick) = hull.crew.map_or((left, f64::NEG_INFINITY), |(_, team, tick)| (team, tick));
            if hull.crew.is_some() && hull.empty.is_some() {
                hull.board();
            }
            hull.take(team, tick);
            hull.empty = if hull.crew.is_some() { None } else { hull.empty.or(Some(receiver.latest)) };
        }
        if self.by_crew {
            self.catch_up(&receiver.network.borrow());
        }
    }

    /// Notes that the last frame had this vehicle on the map in full, before `follow` reads on.
    pub fn sighted(&mut self, id: u32, generation: u32) {
        if let Some(hull) = self.hulls.iter_mut().find(|hull| hull.key == (id, generation)) {
            hull.shown = hull.shown.max(hull.since).max(hull.vacant);
        }
    }

    // Reads each whole tick once, however late it came: one or none in an
    // ordinary frame, and no more than the receiver keeps after a long one.
    fn catch_up(&mut self, network: &Session) {
        for whole in network.completed_since(self.read) {
            for hull in &mut self.hulls {
                hull.then = None;
            }
            for rider in whole.riders() {
                let (id, generation, seat) = rider.lease;
                if let Some(hull) = self.hulls.iter_mut().find(|hull| hull.key == (id, generation)) {
                    if hull.then.is_none_or(|(first, _)| seat < first) {
                        hull.then = Some((seat, rider.team));
                    }
                }
            }
            for hull in self.hulls.iter_mut().filter(|hull| !hull.lost) {
                hull.recall(whole.tick());
            }
        }
        self.read = network.completions;
    }

    /// The seats of a 2004 vehicle that are taken, one bit each.
    pub fn aboard(&self, id: u32, generation: u32) -> u16 {
        self.hulls.iter().find(|hull| hull.key == (id, generation)).map_or(0, |hull| hull.aboard)
    }

    /// Whether another man than the player, by the slot of his live record, sits in anything (2004).
    pub fn seated(&self, slot: usize) -> bool {
        self.seated[slot]
    }

    /// The team that holds a vehicle, and whether it stands empty and is nobody's post.
    pub fn holder(&self, id: u32, generation: u32) -> Option<(u8, bool)> {
        self.hulls.iter().find(|hull| hull.key == (id, generation)).map(|hull| (hull.team, hull.crew.is_none() && !hull.command))
    }

    /// How often another crew has had a vehicle, of the same side too.
    pub fn changes(&self, id: u32, generation: u32) -> u32 {
        self.hulls.iter().find(|hull| hull.key == (id, generation)).map_or(0, |hull| hull.changes)
    }

    /// Tells a player who joined late, or missed a boarding, who holds an empty
    /// 2004 command vehicle: the server lists every one his team owns among the
    /// posts he may spawn at. The list and the vehicle, alive, are read from
    /// one whole tick, so one destroyed since is still its last holder's loss.
    /// The list may be of up to `LIST_AGE` ticks before, so it counts only for
    /// a hull seen empty since before that. `post` numbers the post of a pad
    /// and vehicle class, if a list can name it.
    pub fn settle(&mut self, receiver: &Receiver, post: impl Fn(f64, usize) -> Option<u16>) {
        let network = receiver.network.borrow();
        for hull in self.hulls.iter_mut().filter(|hull| hull.command && !hull.lost) {
            let Some(empty) = hull.empty else { continue };
            let alive = network.completed().take_while(|whole| empty < whole.tick() - LIST_AGE).find_map(|whole| {
                let row = whole.vehicle(hull.key.0, hull.key.1)?;
                (row[r::HEALTH] > 0. && row[r::STATE] != DYING).then_some((whole, row[r::SLOT]))
            });
            let Some((whole, pad)) = alive else { continue };
            let Some(post) = post(pad, hull.class) else { continue };
            let mut own = HudOwnSummary::default();
            own.read(whole.own_field(3, 65536).unwrap_or(&[]));
            // The list is empty once the battle is decided, whoever holds what.
            let Some(listed) = own.listed_posts(own.team).filter(|_| !own.ended && (1..=2).contains(&own.team)) else { continue };
            let tick = whole.tick() - LIST_AGE;
            if listed.contains(&post) {
                hull.take(own.team, tick);
            } else if hull.team == own.team {
                // Only the two armies crew vehicles.
                hull.take(3 - own.team, tick);
            }
        }
    }

    /// MobilePosts.events as a client showing a server's
    /// battle reads it: a command vehicle that was alive and no longer is
    /// has lost its post. Each loss is the team that held it and its class;
    /// at most four a frame. A new battle forgets the old one's hulls.
    pub fn take_lost_posts(&mut self) -> ([(u8, usize); LOST], usize) {
        let mut lost = ([(0, 0); LOST], 0);
        self.hulls.retain_mut(|hull| {
            if hull.command && !hull.living && !std::mem::replace(&mut hull.lost, true) && lost.1 < LOST {
                lost.0[lost.1] = (hull.team, hull.class);
                lost.1 += 1;
            }
            hull.seen
        });
        lost
    }

    /// The own soldier's repair lock, while it is still the life it was
    /// reported for (PlayerCombat.lockedTarget in a client showing a server's
    /// battle).
    pub fn repair(&self, receiver: &Receiver) -> Option<RepairLock> {
        let (life, lock) = self.repair?;
        Own::of(receiver).is(life).then_some(lock)
    }

    /// A building's health as its last state gave it; None before any.
    pub fn building_health(&self, building: usize) -> Option<f64> {
        self.buildings.get(building).copied().filter(|health| !health.is_nan())
    }

    /// A building's team as its last state gave it: a mission can hand it to the other side.
    pub fn building_team(&self, building: usize) -> Option<u8> {
        self.building_teams.get(building).copied().flatten()
    }

    /// The post label of a command vehicle class, empty for any other.
    pub fn post_label(&self, class: usize) -> &str {
        self.tables.posts.get(class).and_then(|label| label.as_deref()).unwrap_or("")
    }

    /// One command to the HUD, named on stderr when tracing.
    pub fn raise(&self, hud: &mut impl Sink, name: &str, kind: u32, values: [f64; 4]) {
        if self.trace {
            eprintln!("hud feed: {name} {values:?} latest={} shown={:.2}", self.trace_tick[0], self.trace_tick[1]);
        }
        hud.event(kind, values[0], values[1], values[2], values[3]);
    }

    /// Received publications in arrival order, as CombatPresentation.receive
    /// hands them on, then the shots still waiting for their unit
    /// (CombatPresentation.present).
    pub fn frame(&mut self, hud: &mut impl Sink, receiver: &Receiver, teams: &Teams) {
        self.sync_epoch(receiver.epoch);
        self.trace_tick = [receiver.latest, receiver.clock.shown];
        let lookup = |id: u32| find(receiver, id);
        let own = Own::of(receiver);
        let mut at = 0;
        while at < self.waiting.len() {
            let (expiry, shot) = self.waiting[at];
            if expiry < receiver.clock.shown || self.shot(hud, &shot, &lookup) {
                self.waiting.remove(at);
            } else {
                at += 1;
            }
        }
        for field in receiver.publications.iter() {
            let bytes = &field.bytes[..field.length];
            let kind = field.row[r::KIND] as u32;
            let schema = field.row[r::SCHEMA];
            let tick = field.row[r::TICK];
            if kind == k::SUMMARY && schema == 6. {
                self.unit_state(&field.row, bytes, &own);
            } else if kind == k::SUMMARY && schema == 7. {
                // applyWorldPresentation: a building's health, by its number.
                if let Ok(state) = serde_json::from_slice::<BuildingState>(bytes) {
                    if field.row[r::ID] == f64::from(BUILDING_STATE_ID) + state.0 as f64 && state.0 < 65536 && !state.1.is_empty() {
                        if self.buildings.len() <= state.0 {
                            self.buildings.resize(state.0 + 1, f64::NAN);
                            self.building_teams.resize(state.0 + 1, None);
                        }
                        self.buildings[state.0] = state.2.unwrap_or(f64::INFINITY);
                        self.building_teams[state.0] = state.3.filter(|team| (0. ..=255.).contains(team)).map(|team| team as u8);
                    }
                }
            } else if kind == k::COMBAT && (schema == 3. || schema == 4.) {
                // A record older than its expiry is refused whole.
                if let Some((event, _)) = decode_for(bytes, tick, receiver.control_family).filter(|_| tick + FEEDBACK_EXPIRY >= receiver.latest) {
                    self.present(hud, &own, &lookup, receiver, teams, schema == 4., &event);
                }
            } else if kind == k::COMBAT && schema == 8. && tick + PRESENTATION_EXPIRY >= receiver.latest {
                let event = serde_json::from_slice::<Kind>(bytes).map_or("", |event| event.kind);
                if event == "shot" {
                    if let Ok(shot) = serde_json::from_slice::<Shot>(bytes).map(|shot| Shot { tick, ..shot }) {
                        if !self.shot(hud, &shot, &lookup) && self.waiting.len() < WAITING {
                            self.waiting.push((tick + PRESENTATION_EXPIRY, shot));
                        }
                    }
                } else if event == "squad" {
                    // presentEntityEvent: only the client's own unit's order
                    // shows, as the line BattleHud.squadCommand lights.
                    if let Ok(squad) = serde_json::from_slice::<Squad>(bytes) {
                        if let Some((line, menu)) = squad_order(squad.label).filter(|_| self.squads && own.is((squad.owner_id, squad.owner_generation))) {
                            if receiver.control_family == bfe_family::GameFamily::Swbf2 {
                                let index = match squad.label {
                                    "follow" => 0,
                                    "moveout" => 1,
                                    "pilein" | "hopin" => 2,
                                    "everyoneout" | "bailout" => 3,
                                    _ => continue,
                                };
                                let id = text(&mut self.texts, hud, bfe_render::hud_model2::captions::caption(&self.squad_lines[index]));
                                self.raise(hud, "squad", C::MESSAGE, [id as f64, 1., 0., 0.]);
                            } else {
                                self.raise(hud, "squad", C::SQUAD, [line, menu, 0., 0.]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// BattleHud.message(text, relation): a line in the feed, in capitals,
    /// in the colour of a HudModel relation code.
    pub fn message(&mut self, hud: &mut impl Sink, line: &str, relation: f64) {
        if self.trace {
            eprintln!("hud feed: message {line}");
        }
        let id = text(&mut self.texts, hud, line);
        hud.event(C::MESSAGE, id as f64, relation, 0., 0.);
    }

    // applyUnitState: the Character slot and hero flag of one unit life.
    fn unit_state(&mut self, row: &[f64], bytes: &[u8], own: &Own) {
        let (Some((id, slot)), Some(&flags)) = (unit_slot(row, bytes), bytes.get(4)) else {
            return;
        };
        let generation = row[r::GENERATION] as u32;
        self.units.insert(id, UnitState { generation, slot, hero: flags & 1 != 0 });
        // unit.combat.repairLock, for the client's own soldier: the key after
        // the two selected weapons and the weapon count, with its length.
        if own.is((id, generation)) {
            let key = bytes.get(UNIT_STATE_REPAIR).and_then(|&size| bytes.get(UNIT_STATE_REPAIR + 1..UNIT_STATE_REPAIR + 1 + size as usize));
            self.repair = key.and_then(repair_lock).map(|lock| ((id, generation), lock));
        }
    }

    // presentFeedback. The earlier build also marks a sniper hit early from its
    // own predicted round (claimPredictedHit); this client flies no rounds
    // of its own, so every hit is marked from the server's record.
    #[allow(clippy::too_many_arguments)]
    fn present(
        &mut self,
        hud: &mut impl Sink,
        own: &Own,
        lookup: &dyn Fn(u32) -> Option<Unit>,
        receiver: &Receiver,
        teams: &Teams,
        death: bool,
        event: &Feedback,
    ) {
        if !death {
            if own.is(event.attacker) {
                // game.units.relation(event.attackerTeam, event.team).
                let relation = teams.relation(viewer(event.attacker_team), index(event.team));
                self.raise(hud, "hit", C::HIT, [relation_code(relation), 0., 0., 0.]);
            }
            if own.is(event.target) {
                // The second argument suppresses the directional arc when the
                // authority supplied no source. The damage cue still applies.
                let angle = event.source.map(|source| {
                    damage_direction(source[0] - event.position[0], source[2] - event.position[2], own.yaw)
                });
                self.raise(hud, "damage", C::DAMAGE, [angle.unwrap_or(0.), f64::from(angle.is_none()), 0., 0.]);
            }
            return;
        }
        let Some(victim) = lookup(event.target.0).filter(|unit| unit.generation == event.target.1) else {
            return;
        };
        let killer = lookup(event.attacker.0).filter(|unit| unit.generation == event.attacker.1);
        self.kill(hud, own, receiver, teams, killer, victim, event.attacker_team);
    }

    // killMessage: by default only a line a human took part in, or one a hero
    // scored. With `own_kills_only`, only kills and deaths of the local player
    // show. HudModel substitutes the names into the template.
    #[allow(clippy::too_many_arguments)]
    fn kill(
        &mut self,
        hud: &mut impl Sink,
        own: &Own,
        receiver: &Receiver,
        teams: &Teams,
        killer: Option<Unit>,
        victim: Unit,
        attacker_team: i32,
    ) {
        let own_kill = self.is_local(own, receiver, &victim)
            || killer.is_some_and(|unit| self.is_local(own, receiver, &unit));
        let shown = if self.own_kills_only {
            own_kill
        } else {
            self.human(own, receiver, &victim)
                || killer.is_some_and(|unit| self.human(own, receiver, &unit) || self.state(&unit).is_some_and(|state| state.hero))
        };
        if !shown {
            return;
        }
        let killer_text = killer.map_or(0, |unit| self.name(hud, own, receiver, &unit));
        let victim_text = self.name(hud, own, receiver, &victim);
        // radarRelation(own.team, event.attackerTeam): the line's colour.
        let color = teams.color_relation(own.team, index(attacker_team));
        self.raise(hud, "kill", C::KILL, [kill_kind(killer, victim), killer_text as f64, victim_text as f64, color]);
        if !own_kill {
            hud.mark_other_kill();
        }
    }

    // Whether a shot is of the crew that holds the 2004 vehicle it came from,
    // or while it stands empty, of the side whose it is.
    // One of a crew before them can come seconds late, and would show whoever
    // took it since; one from before the player changed sides would show him
    // his old side. It is asked again until it expires: the record of who
    // boarded can come after their first shot.
    fn holders_shot(&self, shot: &Shot, mount: Unit, owner: Option<Unit>) -> bool {
        let hull = self.hulls.iter().find(|hull| self.by_crew && mount.kind == k::VEHICLE && hull.key == (mount.id, mount.generation));
        hull.is_none_or(|hull| self.viewer.is_none_or(|(_, joined)| shot.tick > joined)
            && owner.is_none_or(|owner| owner.team == f64::from(hull.team)) && shot.tick > hull.before)
    }

    // noteShot(mount || unit, weapon.def): the radar flashes the shooter's
    // icon for the weapon's ShotDelay. False while a named unit or its
    // weapon is not on this client yet, as presentEntityEvent returns it.
    fn shot(&mut self, hud: &mut impl Sink, shot: &Shot, lookup: &dyn Fn(u32) -> Option<Unit>) -> bool {
        let owner = lookup(shot.owner_id).filter(|unit| shot.owner_id != 0 && unit.generation == shot.owner_generation);
        if shot.owner_id != 0 && owner.is_none() {
            return false;
        }
        let mount = lookup(shot.mount_id).filter(|unit| shot.mount_id != 0 && unit.generation == shot.mount_generation);
        if shot.mount_id != 0 && mount.is_none() {
            return false;
        }
        if mount.is_some_and(|mount| !self.holders_shot(shot, mount, owner)) {
            return false;
        }
        let Some(delay) = self.tables.shot_delay(shot, owner, mount) else {
            return false;
        };
        // A shot with neither a mount nor an owner flashes nothing.
        if let Some(unit) = mount.or(owner).filter(|unit| unit.radar != 0) {
            hud.event(C::SHOT, unit.radar as f64, unit.generation as f64, delay, 0.);
            if let Some(hull) = self.hulls.iter_mut().find(|hull| hull.key == (unit.id, unit.generation)) {
                hull.shown = hull.shown.max(shot.tick);
                // The shooter was aboard then, unless his own boarding is still to come.
                if hull.crew.is_some() && owner.is_some_and(|owner| owner.radar != 0 && self.seated[owner.radar - 1]) {
                    hull.since = hull.since.max(shot.tick);
                }
            }
        }
        true
    }

    fn state(&self, unit: &Unit) -> Option<&UnitState> {
        self.units.get(&unit.id).filter(|state| state.generation == unit.generation)
    }

    // unit.character: the own player's from his spawn summary, any other
    // unit's from its latest state, when the roster holds that slot. The
    // browser's pooled Unit can also keep a Character from an earlier life
    // whose state named no slot; that leftover is not reproduced.
    fn character<'a>(&self, own: &Own, receiver: &'a Receiver, unit: &Unit) -> Option<&'a Character> {
        let local = if own.is((unit.id, unit.generation)) { receiver.roster.local } else { None };
        let slot = local.or_else(|| self.state(unit).filter(|state| state.slot != NO_SLOT).map(|state| state.slot as usize))?;
        receiver.roster.rows().nth(slot).map(|(_, character)| character)
    }

    // Whether `unit` belongs to the local player (their current body, or an earlier life
    // sharing their roster slot such as a delayed mine kill).
    fn is_local(&self, own: &Own, receiver: &Receiver, unit: &Unit) -> bool {
        own.is((unit.id, unit.generation))
            || receiver.roster.local.is_some_and(|local| {
                self.state(unit).is_some_and(|state| state.slot != NO_SLOT && usize::from(state.slot) == local)
            })
    }

    // victim.human || victim.character?.human: the client's own unit is its
    // one human Unit; every other human is known by his Character.
    fn human(&self, own: &Own, receiver: &Receiver, unit: &Unit) -> bool {
        own.is((unit.id, unit.generation)) || self.character(own, receiver, unit).is_some_and(|c| c.human)
    }

    // killMessage's name(): the Character's name, the human's default name,
    // then classDef.Label, then "Soldier". Network units carry no unit.name.
    fn name(&mut self, hud: &mut impl Sink, own: &Own, receiver: &Receiver, unit: &Unit) -> u32 {
        if let Some(character) = self.character(own, receiver, unit) {
            let name = character.name();
            if !name.is_empty() {
                if let Some(&id) = self.names.get(name.as_ref()) { return id; }
                let id = hud.player_name(&name);
                self.names.insert(name.into_owned(), id);
                return id;
            }
        }
        if own.is((unit.id, unit.generation)) {
            return text(&mut self.texts, hud, HUMAN_NAME);
        }
        let label = if matches!(unit.kind, k::SOLDIER | k::DROIDEKA) {
            self.tables.labels.get(unit.source).map_or("", String::as_str)
        } else {
            ""
        };
        text(&mut self.texts, hud, bfe_render::hud_model2::captions::caption(if label.is_empty() { SOLDIER } else { label }))
    }
}

// game.playerUnit as feedback compares against it: one qualified life, its
// team and the soldier's acknowledged aim.
struct Own {
    id: u32,
    generation: u32,
    team: u8,
    yaw: f64,
}

impl Own {
    fn of(receiver: &Receiver) -> Self {
        // No correction yet means no unit of his own on this client.
        let known = receiver.corrections != 0 && receiver.own.id > 0.;
        Self {
            id: if known { receiver.own.id as u32 } else { 0 },
            generation: receiver.own.generation as u32,
            team: receiver.own.team,
            yaw: receiver.own.yaw,
        }
    }

    // The pair (0, 0) is "no attacker" on the wire and names no unit.
    fn is(&self, (id, generation): (u32, u32)) -> bool {
        self.id != 0 && self.id == id && self.generation == generation
    }
}

// Names and message lines are uppercase text handles. An interned handle is
// reused, so a battle's texts grow only with new names and lines.
fn text(texts: &mut HashMap<String, u32>, hud: &mut impl Sink, value: &str) -> u32 {
    if let Some(&id) = texts.get(value) {
        return id;
    }
    let id = hud.text(value);
    texts.insert(value.to_owned(), id);
    id
}

// game.units.byId(id): a soldier, droideka, vehicle or turret this client has
// built. The own player's unit is found even on the frames its soldier
// record is not indexed; it then has no radar handle, and needs none.
fn find(receiver: &Receiver, id: u32) -> Option<Unit> {
    if id == 0 {
        return None;
    }
    let unit = |row: &[f64], radar: usize| {
        let kind = row[r::KIND] as u32;
        Unit {
            id,
            generation: row[r::GENERATION] as u32,
            kind,
            source: row[if kind == k::TURRET { r::BUILDING } else { r::CLASS_ID }] as usize,
            team: row[r::TEAM],
            radar,
        }
    };
    let known = |row: &[f64]| row[r::ID] == id as f64 && matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA | k::VEHICLE | k::TURRET);
    receiver
        .active_slots()
        .find(|(_, row)| known(*row))
        // Radar unit ids are one-based receiver slots (Hud::frame).
        .map(|(slot, row)| unit(row, slot + 1))
        .or_else(|| receiver.active().find(|row| known(*row)).map(|row| unit(row, 0)))
}

/// InterfaceSurface.text(key, ...args): the
/// localized string with each %s filled in order, or the arguments joined
/// by spaces when there is no such string. The replace also reads
/// `$` patterns in an argument; team and post names have none.
pub fn fill(template: Option<&str>, args: &[&str]) -> String {
    let Some(template) = template.filter(|text| !text.is_empty()) else {
        return args.join(" ");
    };
    let mut text = template.to_string();
    for arg in args {
        text = text.replacen("%s", arg, 1);
    }
    text
}

// The menu line (0 to 3) and the menu (on foot, in a vehicle, at a gun) an order lights.
fn squad_order(label: &str) -> Option<(f64, f64)> {
    let at = SQUAD_LABELS.iter().position(|known| !known.is_empty() && *known == label)?;
    Some(((at % 4) as f64, (at / 4) as f64))
}

/// What a command post's summary announces (applyWorldSummary,
/// src/runtime/network-entity-summary.js): the string's key and the team it
/// names. `before` is the team and standing the last summary gave, None for
/// the first. A destructible post destroyed is lost by its owner; a post
/// that changed hands is captured by its new team, or lost by its old one
/// when it went neutral.
pub fn post_change(before: Option<(u8, bool)>, team: u8, active: bool, building: bool) -> Option<(&'static str, u8)> {
    match before {
        // The team that held it loses it, even when it turned neutral in the
        // same interval; a post nobody held is not announced.
        Some((previous, true)) if !active && building => (previous != 0).then_some(("game.infomsg.lost", previous)),
        Some((previous, _)) if previous != team => {
            Some(if team != 0 { ("game.infomsg.captured", team) } else { ("game.infomsg.lost", previous) })
        }
        _ => None,
    }
}

/// battle.human's kills, team kills, deaths and captures for BattleHud.stats:
/// the local Character his spawn summary names, else the roster's first
/// human, else zeros (a Character the roster has not sent yet is all zeros).
pub fn score(roster: &super::roster::Roster) -> [f64; 4] {
    let character = match roster.local {
        Some(slot) => roster.rows().nth(slot),
        None => roster.rows().find(|(_, character)| character.human),
    };
    character.map_or([0.; 4], |(_, c)| [c.kills as f64, c.team_kills as f64, c.deaths as f64, c.captures as f64])
}

/// A feedback record of a battle of `family`, and whether it was a critical
/// hit: a 2005 battle's record may set bit 1 of its flags for one, which is
/// read and cleared before the released decoder reads the rest. A 2004
/// battle's record is read by the released decoder alone.
pub fn decode_for(bytes: &[u8], tick: f64, family: bfe_family::GameFamily) -> Option<(Feedback, bool)> {
    const FLAGS: usize = 52;
    let critical = family == bfe_family::GameFamily::Swbf2 && bytes.len() == FEEDBACK_BYTES && bytes[FLAGS] & 2 != 0;
    if !critical {
        return decode(bytes, tick).map(|feedback| (feedback, false));
    }
    let mut plain = [0u8; FEEDBACK_BYTES];
    plain.copy_from_slice(bytes);
    plain[FLAGS] &= !2;
    decode(&plain, tick).map(|feedback| (feedback, true))
}

/// decodeFeedback: a malformed record changes nothing.
pub fn decode(bytes: &[u8], tick: f64) -> Option<Feedback> {
    if bytes.len() != FEEDBACK_BYTES {
        return None;
    }
    let u = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let i = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let f = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let vector = |at: usize| [f(at), f(at + 8), f(at + 16)];
    let position = vector(20);
    let flags = u16::from_le_bytes([bytes[52], bytes[53]]);
    let source = vector(54);
    if flags > 1 || !position.iter().chain(&source).all(|n| n.is_finite()) || u(0) as f64 != tick + FEEDBACK_EXPIRY {
        return None;
    }
    Some(Feedback {
        target: (u(4), u(8)),
        attacker: (u(12), u(16)),
        position,
        team: i(44),
        attacker_team: i(48),
        source: (flags == 1).then_some(source),
    })
}

/// damageDirection: toward the source in the HUD's
/// view convention, positive to the soldier's right.
pub fn damage_direction(x: f64, z: f64, yaw: f64) -> f64 {
    (-x * yaw.cos() + z * yaw.sin()).atan2(x * yaw.sin() + z * yaw.cos())
}

/// relationName for a numeric team relation, as a HudModel relation code:
/// 1 friendly, 2 enemy, else 0.
/// A unit state summary's unit id and its Character's roster slot (65535:
/// a unit without one), from captureUnitState's header.
pub(super) fn unit_slot(row: &[f64], bytes: &[u8]) -> Option<(u32, u16)> {
    let id = u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?);
    let slot = u16::from_le_bytes(bytes.get(UNIT_STATE_SLOT..UNIT_STATE_SLOT + 2)?.try_into().ok()?);
    (row[r::ID] == UNIT_STATE_ID + id as f64).then_some((id, slot))
}

pub fn relation_code(relation: f64) -> f64 {
    if relation > 0. {
        1.
    } else if relation < 0. {
        2.
    } else {
        0.
    }
}

// killMessage's type: died, suicide, teamkill or killed. Teams are the
// units', as killer.team === victim.team compares them.
fn kill_kind(killer: Option<Unit>, victim: Unit) -> f64 {
    match killer {
        None => 0.,
        Some(unit) if unit.id == victim.id && unit.generation == victim.generation => 1.,
        Some(unit) if unit.team == victim.team => 2.,
        Some(_) => 3.,
    }
}

// Wire teams are signed; -1 (no team) has no relation row.
fn viewer(team: i32) -> u8 {
    u8::try_from(team).unwrap_or(u8::MAX)
}
fn index(team: i32) -> usize {
    usize::try_from(team).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests;
