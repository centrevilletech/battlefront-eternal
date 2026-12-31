//! Battle HUD admission and raw network facts. HudModel retains all display
//! clocks, panel fills, colours, text layout, radar and interface geometry.
use super::{hud_target::Hovered, mission::Panel, receiver::Receiver, replay::Replay};
use crate::render_bridge::Bridge;
use bfe_content_native::{loader::authored_json, BattleContent};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::{
    hud as render,
    hud_model::{
        self,
        layout::{HudArt as A, HudCommand as C, HudFrame as H, HudGlyph as G, HudWeapon as W, HudPost as P, HudPostCount as PC, HudUnit as U},
    },
};
use serde_json::Value;
use std::{collections::{BTreeMap, BTreeSet, HashMap}, sync::Arc};
use three::{CoordinateSystem, Matrix4};
// store_summaries.rs battle payload: four booleans, loser team, then
// overTime and the two nullable clocks. The preceding team table is variable.
const BATTLE_FLAGS_BYTES: usize = 5;
const BATTLE_TIME_BYTES: usize = 8;
const ART: [&str; 15] = [
    "hud1",
    "hud2",
    "hud_health",
    "hud_vehiclehealth",
    "hud_flag_timer",
    "hud_flag_icon",
    "player_icon",
    "map_mask",
    "ambush_icon",
    "hud_jetpack_icon",
    "troop_icon",
    "hit_indicator",
    "stats_kills",
    "stats_deaths",
    "stats_cpp",
];
// The team logos the battle's title card draws (battle.rs).
const LOGOS: [&str; 2] = ["rep_icon", "cis_icon"];

#[derive(Clone, Debug)]
pub struct HudClassMeta {
    /// The prepared class inherits the Battlefront II Jedi controls.
    pub jedi_controls: bool,
    pub registry_id: usize,
    pub team: u8,
    pub roster_order: usize,
    pub side: String,
    pub class_name: String,
    pub display_name: String,
    pub weapons: Vec<String>,
    /// Each displayed 2005 weapon's one-based definition in the battle arsenal.
    pub weapon_ids: Vec<u32>,
}

/// Names for the end-of-match records (contentLabels):
/// the registry's class and weapon names (id - 1), and the label of each
/// class, weapon and vehicle by its name.
#[derive(Default)]
pub struct RecordNames {
    pub classes: Vec<String>,
    pub weapons: Vec<String>,
    labels: [HashMap<String, String>; 3],
}
impl RecordNames {
    fn new(content: &bfe_content::content::Content, registry: &bfe_content::registry::EntityRegistry) -> Self {
        use bfe_content::Value as V;
        let text = |v: Option<&V>| v.and_then(V::as_str).map(|s| s.trim().replace('\n', " ")).filter(|s| !s.is_empty());
        let mut labels: [HashMap<String, String>; 3] = Default::default();
        let mut weapon = |labels: &mut [HashMap<String, String>; 3], def: &V| {
            if let Some(class) = def.get("class").and_then(V::as_str) {
                if let (false, Some(label)) = (labels[1].contains_key(class), text(def.get("displayName").or_else(|| def.get("label")))) {
                    labels[1].insert(class.to_string(), label);
                }
            }
        };
        let sides = bfe_content::registry::registry_content(content);
        for side in sides.get("sides").and_then(V::as_object).map(|o| o.values().collect::<Vec<_>>()).unwrap_or_default() {
            for (class, def) in side.get("units").and_then(V::as_object).map(|o| o.entries().collect::<Vec<_>>()).unwrap_or_default() {
                if let Some(label) = text(def.get("displayName")) {
                    labels[0].insert(class.to_string(), label);
                }
                for w in def
                    .get("weapons")
                    .and_then(V::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .chain(def.get("awardWeapons").and_then(V::as_array).unwrap_or(&[]))
                {
                    weapon(&mut labels, w);
                }
            }
        }
        let vehicles = content.battle.vehicle_def.as_ref().and_then(|v| v.get("classes")).and_then(V::as_object);
        for (name, def) in vehicles.map(|o| o.entries().collect::<Vec<_>>()).unwrap_or_default() {
            if let Some(label) = text(def.get("label")) {
                labels[2].insert(name.to_string(), label);
            }
            for seat in def.get("seats").and_then(V::as_array).unwrap_or(&[]) {
                for w in seat.get("weapons").and_then(V::as_array).unwrap_or(&[]) {
                    if let Some(def) = w.get("def") {
                        weapon(&mut labels, def);
                    }
                }
            }
        }
        Self { classes: registry.classes.clone(), weapons: registry.weapons.clone(), labels }
    }
    /// A record's favourite (`which`: 0 class, 1 weapon, 2 vehicle) by its
    /// registry id: its name and label. Vehicles are named among the classes.
    pub fn favourite(&self, which: usize, id: u16) -> Option<(&str, Option<&str>)> {
        let names = if which == 1 { &self.weapons } else { &self.classes };
        let key = names.get(usize::from(id).checked_sub(1)?)?;
        Some((key, self.labels.get(which)?.get(key).map(String::as_str)))
    }
}

/// How many command post changes the HUD keeps for a message list.
const POST_CHANGES_KEPT: usize = 8;

/// A command post that changed hands: the battle tick its summary gave, the
/// team that took it (`captured`) or lost it, and the post's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostChange {
    pub sequence: u32,
    pub tick: u32,
    pub team: u8,
    pub captured: bool,
    pub post: String,
}

/// The line a message list shows for a post change: the language's own
/// "%s captured the %s" / "%s lost the %s" (the 2005 tables' when the 2004
/// keys are absent) with the team's name and the post's.
pub fn post_change_line(strings: &HashMap<String, String>, change: &PostChange, team: &str) -> String {
    let key = if change.captured { "game.infomsg.captured" } else { "game.infomsg.lost" };
    let template = strings.get(key).or_else(|| strings.get(super::post_names::template_2005(key))).map(String::as_str);
    super::hud_feed::fill(template, &[team, &change.post])
}

#[derive(Clone, Debug)]
pub struct HudPostMeta {
    /// The number the large chart prints (`post_names`).
    pub map_number: Option<u32>,
    /// A hidden control zone can still be active and have a spawn path.
    pub mapped: bool,
    pub id: usize,
    pub name: String,
    pub display_name: String,
    pub position: [f64; 3],
    pub team: u8,
    pub active: bool,
    /// The class's SwitchClassRadius (2005): changing unit within it of the post object.
    pub switch_radius: f64,
    /// It names a spawn path or spawn points (a post its team spawns at). The one shipped 2005 post a change could
    /// be asked at without one is Endor's bunker panel (a SwitchClassRadius, no capture region, no spawn path).
    pub spawnable: bool,
}

/// A space transport has a permanent registry identity, but only appears on
/// the launcher's map when its live fighter record offers a spawn point.
pub(crate) struct SpacePost {
    pub slot: usize,
    pub id: usize,
    pub name: String,
    pub label_key: String,
    pub label: String,
}

/// Decoded `Summaries::own` (`SCHEMA == 3.`) record for the local player's spawn screen state.
///
/// Uses fixed-size arrays so decoding in `Hud::frame` performs zero heap allocations.
#[derive(Clone, Copy, Debug)]
pub struct HudOwnSummary {
    pub valid: bool,
    pub unit_id: u32,
    pub generation: u32,
    pub team: u8,
    pub phase: u8,
    pub class_id: u16,
    pub post_id: u16,
    pub spawned_once: bool,
    pub spawn_protected: bool,
    pub ended: bool,
    pub dead_time: f64,
    pub post_count: usize,
    /// The full wire eligibility list, including transports after the fixed posts.
    pub posts: [u16; 64],
    pub class_count: usize,
    pub classes: [u16; 32],
    pub slot: u8,
}

impl HudOwnSummary {
    /// The schema 3 summary has a 24-byte header followed by optional
    /// pending requests, the player's eligible posts and classes, and slot.
    pub(crate) fn read(&mut self, bytes: &[u8]) {
        if bytes.len() < 24 { return; }
        self.valid = true;
        self.unit_id = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        self.generation = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        self.team = bytes[8];
        self.phase = bytes[9];
        self.class_id = u16::from_le_bytes([bytes[10], bytes[11]]);
        self.post_id = u16::from_le_bytes([bytes[12], bytes[13]]);
        (self.spawned_once, self.spawn_protected) =
            decode_own_spawn_flags(bytes[14]);
        self.ended = bytes[15] != 0;
        self.dead_time = f64::from_le_bytes(bytes[16..24].try_into().unwrap());
        let mut at = 24usize;
        // Pending requests carry class and post. Auto-spawn also carries the team.
        for size in [4, 5] {
            if let Some(&present) = bytes.get(at) {
                at += 1 + if present != 0 { size } else { 0 };
            }
        }
        if let Some(&pcount) = bytes.get(at) {
            at += 1;
            let n = (pcount as usize).min(self.posts.len()).min(bytes.len().saturating_sub(at) / 2);
            self.post_count = n;
            for i in 0..n {
                self.posts[i] =
                    u16::from_le_bytes([bytes[at + i * 2], bytes[at + i * 2 + 1]]);
            }
            at += (pcount as usize) * 2;
        }
        if let Some(&ccount) = bytes.get(at) {
            at += 1;
            let n = (ccount as usize).min(self.classes.len()).min(bytes.len().saturating_sub(at) / 2);
            self.class_count = n;
            for i in 0..n {
                self.classes[i] =
                    u16::from_le_bytes([bytes[at + i * 2], bytes[at + i * 2 + 1]]);
            }
            at += (ccount as usize) * 2;
        }
        if let Some(&slot) = bytes.get(at) {
            self.slot = slot;
        }
    }

    /// A missing list means the team is being previewed. An empty list
    /// means the authority has closed every post for this player.
    pub(crate) fn listed_posts(&self, team: u8) -> Option<&[u16]> {
        (self.valid && self.team == team).then(|| &self.posts[..self.post_count.min(self.posts.len())])
    }
}

impl Default for HudOwnSummary {
    fn default() -> Self {
        Self {
            valid: false,
            unit_id: 0,
            generation: 0,
            team: 1,
            phase: 2,
            class_id: 0,
            post_id: 0,
            spawned_once: false,
            spawn_protected: false,
            ended: false,
            dead_time: 0.0,
            post_count: 0,
            posts: [0; 64],
            class_count: 0,
            classes: [0; 32],
            slot: 0,
        }
    }
}

/// The picture the 2004 game ends a battle with, inside a prepared content folder.
pub const END_PICTURE: &str = "common/end/ig_victory_defeat.png";

struct Asset {
    image: Option<usize>,
    width: f64,
    height: f64,
}
impl Asset {
    fn load(textures: &mut bfe_content_native::textures::Library, path: &str, raster: &Value) -> Result<Self, String> {
        // Larger HUD atlases keep the original layout dimensions and UVs.
        // An absent, invalid or unsupported upgrade retains the source art.
        let upgraded = (|| {
            let entry = raster.get("textures")?.get(path.strip_prefix("common/")?)?;
            let width = u32::try_from(entry.get("width")?.as_u64()?).ok()?;
            let height = u32::try_from(entry.get("height")?.as_u64()?).ok()?;
            let scale = u32::try_from(raster.get("scale")?.as_u64()?).ok()?;
            if width == 0 || height == 0 || scale == 0 { return None; }
            let size = [width.checked_mul(scale)?, height.checked_mul(scale)?];
            let file = entry.get("file")?.as_str()?;
            let image = textures.load(&format!("common/raster-hud/{file}")).ok()?;
            let decoded = &textures.images[image];
            (size == [decoded.width, decoded.height]).then_some(Self {
                image: Some(image), width: width as f64, height: height as f64,
            })
        })();
        if let Some(asset) = upgraded { return Ok(asset); }
        let image = textures.load(path)?;
        let decoded = &textures.images[image];
        Ok(Self { image: Some(image), width: decoded.width as f64, height: decoded.height as f64 })
    }
}
// HudModel weapon ids follow prediction admission order, including mounted
// weapons. Their immutable reticle, label and ammunition metadata resolve
// before load completes; a frame supplies only the completed mutable row.
// HUD code cannot tick, reload or otherwise advance the weapon it displays.
fn json_num(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.),
        _ => 0.,
    }
}

struct Weapon {
    row: [f64; W::WORDS],
    channel: usize,
    scope: u32,
    scope_name: String,
    sniper_scope: bool,
    zoom_first_person: bool,
}
/// A weapon's lock as this frame draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LockTarget {
    pub key: (u32, u32),
    pub point: [f64; 3],
    /// How far the lock is taken: 1 once it holds.
    pub progress: f64,
    /// The trigger of the weapon that takes it.
    pub channel: usize,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lock {
    key: (u32, u32),
    progress: f64,
}
/// Whether a weapon's bar shows its lock. The 2004 game's does only while a launcher takes it: a
/// cannon that homes keeps its heat there, and a launcher at its reload shows that.
fn lock_bar(first_game: bool, lock: Option<Lock>, weapon: &bfe_sim::gen::Weapon) -> bool {
    if first_game { lock.is_some() } else { weapon.lock_target_id >= 0. }
}
/// The angle of a 2004 weapon's eight lock ticks. One without a reticle picture shows its spread
/// alone, with neither the ticks nor the diamond.
fn swbf1_lock_ring(row: &[f64; W::WORDS]) -> f64 {
    if row[W::RETICLE] == 0. { 0. } else { row[W::LOCK_OFF_ANGLE] }
}
fn weapon_lock(row: &[f64; W::WORDS], weapon: &bfe_sim::gen::Weapon) -> Option<Lock> {
    if row[W::LOCK] == 0. || weapon.lock_target_id < 0. || weapon.reload_left > 0. || weapon.busy() || weapon.wait > 0. {
        return None;
    }
    let duration = if row[W::LOCK_TIME] > 0. { row[W::LOCK_TIME] } else { row[W::MAX_PRESSED] };
    Some(Lock { key: (weapon.lock_target_id as u32, weapon.lock_generation as u32), progress: if duration > 0. { (weapon.lock_elapsed / duration).min(1.) } else { 0. } })
}
struct MobileClass {
    id: usize,
    label: String,
    spawns: bool,
}

// Command-post identity is authored and stable for a battle. Summary fields
// update its mutable capture facts in place. Capture regions and labels are
// cold resources, while HudModel retains progress animation, icon state,
// text layout, fades and radar selection across displayed frames.
struct Post{id:usize,row:[f64;P::WORDS],label:String,
    // The text the maps print beside the post (post_names), empty for none.
    map:String,region:Option<bfe_content::regions::BuiltRegion>,counts:[[f64;PC::WORDS];8],count:usize,
    // Whether a destructible building is the post (commandposts.js
    // attachBuildings), and the team and standing its last summary gave.
    building: bool,
    seen: Option<(u8, bool)>,
    // A command vehicle's post follows its published pad and current life.
    // Each class it may be has its registry id, its label and whether a
    // soldier can spawn at it (2004).
    mobile: Option<(usize, Vec<MobileClass>)>,
}
impl Post {
    // Neutral capture can retain partial progress after everyone leaves or
    // while two teams contest it. Only a team moving the gauge gets a pulse.
    fn map_attacker(&self) -> Option<u8> {
        let owner = self.row[P::TEAM];
        let changing = if owner == 0. {
            self.row[P::PROGRESS] > 0. && self.row[P::CONTESTED] == 0.
        } else {
            self.row[P::NEUTRALIZE] > 0.
        };
        if !changing || self.row[P::ACTIVE] == 0. {
            return None;
        }
        self.counts[..self.count].iter()
            .find(|c| c[PC::COUNT] > 0. && c[PC::TEAM] != owner && c[PC::TEAM] > 0.)
            .map(|c| c[PC::TEAM] as u8)
    }

    // The capture region holds this point, while the post is in the battle
    // (at(): a destroyed post has no capture gauge).
    fn holds(&self,at:[f64;3])->bool {
        self.row[P::ACTIVE]!=0.&&self.region.as_ref().is_some_and(|region|bfe_sim::vehicles::native::in_region(region,&three::Vector3::new(at[0],at[1],at[2])))
    }
}

/// Team previews can precede the player's own eligibility list. A 2005
/// walker needs authored chassis points even then. The 2004 game gets
/// its command vehicles' points separately from the mission.
fn mobile_spawn_class(family: bfe_family::GameFamily, class: &bfe_content::Value) -> bool {
    use bfe_content::Value as V;
    matches!(class.get("base").and_then(V::as_str), Some("commandwalker" | "commandhover"))
        && (family == bfe_family::GameFamily::Swbf1 || class.get("commandPost")
            .and_then(|post| post.get("spawnPoints")).and_then(V::as_array).is_some_and(|points| !points.is_empty()))
}

// PlayerCombat.updateHud uses the mounted object's authored health/icon;
// vehicle seats also name their position independently of their weapons.
/// The most seats the 2005 screens chart for one hull.
pub(crate) const MAX_SEATS: usize = 8;

/// Who holds a seat of the player's hull: the player, or another unit's life
/// with its roster slot when the unit summaries name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    Own,
    Unit(Option<usize>),
}

/// One weapon of the player's hull seat as this frame predicts it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeatWeapon {
    pub definition: u32,
    /// Share of a clip loaded, and of the reserve.
    pub clip: f64,
    pub reserve: f64,
    pub bottomless: bool,
    /// The weapon heats with each shot (`HeatPerShot`), and how hot it is.
    pub heats: bool,
    pub heat: f64,
    pub overheated: bool,
    /// Seconds until it fires again, and its time between shots.
    pub wait: f64,
    pub shot_delay: f64,
    pub reload_left: f64,
    pub reload_time: f64,
    pub charging: bool,
    pub charge: f64,
}

/// The 2005 droid's instruments take over while the soldier stays in the world.
pub(crate) struct ReconHud {
    pub remote: (u16, u32, usize),
    pub position: [f32; 2],
    pub yaw: f32,
    pub health: f32,
    pub max_health: f32,
    pub weapons: [Option<SeatWeapon>; 2],
}

/// The seat of a ground hull the player holds (see [`Hud::ground_seat`]).
pub(crate) struct GroundSeat<'a> {
    /// The hull's id and life.
    pub hull: (u32, u32),
    /// The occupied seat's place, and how many the hull has.
    pub seat: usize,
    pub seats: usize,
    /// The hull's health over its class's `MaxHealth`.
    pub health: f64,
    /// The hull's boost/energy bar fill (0..=1), when the hull has one.
    pub boost: Option<f64>,
    /// Ground-map flyer flight state and landing availability (pilot seat only).
    pub flight_state: Option<u8>,
    pub flight_can_land: bool,
    pub position: [f64; 3],
    pub yaw: f64,
    /// Each seat's position key, seat 0 first (shorter when the class names none).
    pub positions: &'a [String],
    /// Who holds each seat (none: empty).
    pub holders: [Option<Holder>; MAX_SEATS],
    /// The seat's weapons by trigger.
    pub weapons: [Option<SeatWeapon>; 2],
}

struct MountHud {
    kind: f64,
    source: usize,
    health: f64,
    icon: u32,
    // HealthTexture alone: the icon an enemy sees it by, hud_health without.
    target_icon: u32,
    seats: Vec<u32>,
    // Each seat's position key (`common.vehiclepositions.*`), seat 0 first:
    // the 2005 screens name an empty seat by it.
    seat_keys: Vec<String>,
    has_energy: bool,
    // A 2005 ground hull's boost bar (its class's EnergyBar), 0 without a boost: the vehicle record's
    // power field carries the hull's energy against it.
    energy_bar: f64,
}
struct RemoteHud {
    def_id: usize,
    health: f64,
    icon: u32,
    weapons: [Option<usize>; 2],
}
pub struct Prepared {
    assets: Vec<Asset>,
    fonts: Vec<(f64, Vec<f64>)>,
    names: BTreeMap<String, u32>,
    weapons: Vec<Weapon>,
    mounts: Vec<MountHud>,
    remotes: Vec<RemoteHud>,
    labels: Vec<String>,
    strings: Value,
    radar: super::radar::Teams,map:Option<[f64;5]>,posts:Vec<Post>,max_health:Vec<f64>,unit_defs:Vec<[f64;U::WORDS]>,
    class_meta: Vec<HudClassMeta>,
    jet_threshold: Vec<f32>,
    post_meta: Vec<HudPostMeta>,
    space_posts: Vec<SpacePost>,
    record_names: RecordNames,
    feed: super::hud_feed::Tables,
    team_names: [String; 8],
    reticles: Vec<super::hud_target::Reticle>,
    target_classes: Vec<super::hud_target::Class>,
    craft_classes: Vec<(u32, usize)>,
    target_icons: Vec<u32>,
    turrets: Vec<(usize, [f64; 3], f64)>,
    shield_max: Vec<f64>,
    shield_icon: u32,
    buildings: Vec<(f64, u32)>,
    pub(crate) building_classes: Vec<(String, u8)>,
    repair_icon: u32,
    // The end of battle's picture's asset, 0 where the content has none.
    end_picture: u32,
    loadouts: Vec<super::mission::Loadout>,
    /// Enhanced reticles: the HUD textures traced as outlines (2004 battles).
    sharp: Option<Box<super::reticle_vectors::Reticles>>,
    infantry_weapons: usize,
    no_enter: Vec<bool>,
    /// The clamped textures of the 2004 scope pictures, by content image (see `scope_images`).
    scope_textures: BTreeMap<usize, u32>,
    /// Battlefront II uses blue rather than green for friendly map markers and posts.
    friendly_blue: bool,
}
#[derive(Clone, Copy)]
pub struct Aim {
    pub point: [f64; 3],
    pub project_x: bool,
    pub detached_pilot: bool,
}
impl Aim {
    /// Classic keeps the pilot on the centre line. Only Enhanced follows
    /// a detached pilot sideways. Neither draws a sight through the eye.
    pub(crate) fn anchor(self, view: &crate::scene::View, enhanced: bool) -> Option<[f64; 2]> {
        let [mut x, y] = aim_anchor(view, self.point)?;
        if !self.project_x || (self.detached_pilot && !enhanced) {
            x = 0.5;
        }
        if self.detached_pilot && (!(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y)) {
            return None;
        }
        Some([x, y])
    }

    /// `anchor`, and the direction from the eye through the reticle drawn there. A
    /// reticle kept on the centre line is not over the point aimed at.
    pub(crate) fn displayed(self, view: &crate::scene::View, enhanced: bool) -> Option<([f64; 2], [f64; 3])> {
        let [x, y] = self.anchor(view, enhanced)?;
        let mut eye = Matrix4::default();
        eye.elements.copy_from_slice(&view.values[16..32]);
        eye.invert();
        let mut ray = three::Vector3::new((2. * x - 1.) / view.values[0], (1. - 2. * y) / view.values[5], -1.);
        ray.transform_direction(&eye);
        Some(([x, y], [ray.x, ray.y, ray.z]))
    }
}
/// The two health bars can change owners independently of the camera or seat number.
#[derive(Clone, Copy, PartialEq, Eq)]
struct HealthSubject {
    soldier: (u32, u32),
    remote: Option<(u16, u32)>,
    mount: Option<(u32, u32, u32)>,
}

pub struct Hud {
    enhanced_reticle: bool,
    // What a 2005 battle's screens call each weapon, by definition; empty in a
    // 2004 battle.
    loadouts: Vec<super::mission::Loadout>,
    sharp: Option<Box<super::reticle_vectors::Reticles>>,
    weapons: Vec<Weapon>,
    mounts: Vec<MountHud>,
    remotes: Vec<RemoteHud>,
    size: [i32; 2],
    pub quads: usize,
    pub frames: u64,
    pub teams: [[f64; 4]; 8],
    health_subject: Option<HealthSubject>,
    radar: super::radar::Teams,pub map:Option<[f64;5]>,posts:Vec<Post>,max_health:Vec<f64>,unit_defs:Vec<[f64;U::WORDS]>,
    pub countdown:f64,
    // The host's spawn protection seconds left for the player's own soldier.
    spawn_countdown: SpawnCountdown,
    pub losing:bool,
    pub over: bool,
    pub game_over:bool,
    pub finished: bool,
    pub loser: u8,
    end_labels: [u32; 2],
    // The end of battle's picture where the content has it, else 0 and the words show.
    end_picture: u32,
    pub names: HashMap<String, u32>,
    map_icons: Vec<String>,
    pub strings: HashMap<String, String>,
    /// The latest command post changes (newest last), for a message list that words them itself.
    pub post_changes: Vec<PostChange>,
    pub class_meta: Vec<HudClassMeta>,
    /// Each class's (by registry id) least jet fuel to start, 0 to 1, for a 2005 class whose jetpack
    /// the HUD shows; NaN for every other class.
    pub jet_threshold: Vec<f32>,
    pub post_meta: Vec<HudPostMeta>,
    pub(crate) space_posts: Vec<SpacePost>,
    pub record_names: RecordNames,
    pub own_summary: HudOwnSummary,
    pub auto_build: bool,
    flight_key: String,
    /// The Use key the 2004 change-unit prompt names.
    use_key: String,
    pub scope: u32,
    pub scope_weapon: Option<usize>,
    pub zoom_first_person: bool,
    pub scoped: bool,
    /// The drawn view is through the soldier's eyes this frame (first person,
    /// or a scoped weapon's eye view), as the scene that drew it decided. A
    /// weapon's scope picture shows zoomed through the eyes, whether the
    /// weapon itself forces that view or the player chose it.
    pub scope_view: bool,
    /// The picture of the gun sight the player looks through, on the ground or aboard a ship.
    pub gun_scope: Option<Arc<str>>,
    pub(crate) sight: crate::graphics::eye_hud::Sight,
    pub reticle_at: [f64; 2],
    pub reticle_visible: bool,
    /// The way the eye looks through the drawn reticle, for the Space target panel.
    reticle_ray: Option<[f64; 3]>,
    pub reticle_relation: f64,
    pub hover_target: Option<super::hud_target::Hovered>,
    /// The target a hand or ground vehicle weapon takes or holds a lock on, where it is drawn.
    pub lock_target: Option<LockTarget>,
    /// The enemy a 2005 player has marked, on foot or in a seat, whether or not a launcher
    /// works on it (`lock_target` is the launcher's).
    pub marked: Option<super::hud_target::Marked>,
    pub(crate) aimed_space: Option<SpaceHit>,
    feed: super::hud_feed::Feed,
    team_names: [String; 8],
    // The reticle's target: each admitted weapon's reticle facts, the two
    // channels' weapons this frame, and the correction last searched for.
    targets: super::hud_target::Targets,
    reticles: Vec<super::hud_target::Reticle>,
    target_icons: Vec<u32>,
    aimed: [Option<super::hud_target::Aimed>; 2],
    locks: [Option<Lock>; 2],
    // The weapons of the ground hull seat the player holds, by trigger, as
    // this frame predicts them (none on foot): the 2005 screens' seat slots.
    seat_weapons: [Option<SeatWeapon>; 2],
    // The world heading of the manned turret's aim as this frame shows it (online/turrets.rs),
    // for the 2005 seat's small map; none out of a turret.
    pub(crate) gunner_yaw: Option<f64>,
    pub(crate) recon: Option<ReconHud>,
    infantry_weapons: usize,
    no_enter: Vec<bool>,
    enterable_mount: Option<bfe_sim::units::infantry::screen::EnterableMount>,
    corrected: u64,
    /// Each class of the battle by its name's hash: a Space craft's record
    /// has the hash.
    craft_classes: Vec<(u32, usize)>,
    /// The Space craft the player has marked or a launcher locks on, and
    /// where it is drawn this frame.
    craft: Option<((u32, u32), [f64; 3])>,
    // The score the HUD was last given.
    score: Option<[f64; 4]>,
    // Each class's MaxShield (0 without a shield) and the shield bar's icon.
    shield_max: Vec<f64>,
    shield_icon: u32,
    // Each placed prop's maximum health and health icon, and the icon of a
    // repair target that has none of its own.
    buildings: Vec<(f64, u32)>,
    pub(crate) building_classes: Vec<(String, u8)>,
    repair_icon: u32,
}
fn lookup_common_font<'a>(
    fonts: Option<&'a serde_json::Map<String, Value>>,
    names: &[&str],
) -> Option<&'a Value> {
    let fonts = fonts?;
    let find = |name: &str| {
        fonts.get(name).or_else(|| {
            fonts
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    };
    names
        .iter()
        .filter_map(|name| find(name))
        .find(|font| {
            font.get("glyphs")
                .and_then(Value::as_array)
                .is_some_and(|g| !g.is_empty())
        })
        .or_else(|| names.iter().find_map(|name| find(name)))
}

fn load_prepared_fonts(
    common: &Value,
    fonts_out: &mut Vec<(f64, Vec<f64>)>,
    mut resolve_page: impl FnMut(&str) -> Result<Option<u32>, String>,
) -> Result<(), String> {
    const ROLES: [(&str, &[&str]); 4] = [
        ("gamefont_tiny", &["gamefont_tiny", "gamefont_super_tiny"]),
        ("gamefont_small", &["gamefont_small", "gamefont_small_rema"]),
        ("gamefont_medium", &["gamefont_medium", "gamefont_medium_rema"]),
        ("gamefont_large", &["gamefont_large", "gamefont_large_rema"]),
    ];
    const FALLBACK_ORDER: [[usize; 3]; 4] = [
        [1, 2, 3],
        [2, 0, 3],
        [1, 3, 0],
        [2, 1, 0],
    ];
    let fonts_map = common.get("fonts").and_then(Value::as_object);
    let mut valid = [false; 4];
    for (role_idx, (role_name, aliases)) in ROLES.iter().enumerate() {
        let Some(font) = lookup_common_font(fonts_map, aliases) else {
            fonts_out.push((0., Vec::new()));
            continue;
        };
        let mut pages = Vec::new();
        if let Some(list) = font["pages"].as_array() {
            for page in list {
                let page_name = page.as_str().ok_or("invalid font page")?;
                if page_name.is_empty() {
                    pages.push(None);
                    continue;
                }
                match resolve_page(page_name) {
                    Ok(Some(id)) => pages.push(Some(id)),
                    Ok(None) => {
                        eprintln!(
                            "battle HUD font {role_name}: page {page_name:?} is missing from textures"
                        );
                        pages.push(None);
                    }
                    Err(err) => {
                        eprintln!(
                            "battle HUD font {role_name}: page {page_name:?} unreadable: {err}"
                        );
                        pages.push(None);
                    }
                }
            }
        }
        let mut rows = Vec::new();
        let mut dropped = 0usize;
        let mut has_visible = false;
        if let Some(glyphs) = font["glyphs"].as_array() {
            for glyph in glyphs {
                let Some(glyph) = glyph.as_array().filter(|g| g.len() == G::WORDS) else {
                    return Err("invalid native glyph layout".into());
                };
                let mut row: [f64; G::WORDS] =
                    std::array::from_fn(|i| glyph[i].as_f64().unwrap_or(0.));
                let blank = row[G::X0] >= row[G::X1] || row[G::Y0] >= row[G::Y1];
                let page_idx = (row[G::PAGE].is_finite() && row[G::PAGE] >= 0.0)
                    .then_some(row[G::PAGE] as usize);
                match page_idx.and_then(|idx| pages.get(idx).copied().flatten()) {
                    Some(id) => {
                        row[G::PAGE] = f64::from(id);
                        if !blank {
                            has_visible = true;
                        }
                        rows.extend(row);
                    }
                    None if blank => {
                        row[G::PAGE] = 0.;
                        rows.extend(row);
                    }
                    None => {
                        dropped += 1;
                    }
                }
            }
        }
        if dropped > 0 {
            eprintln!(
                "battle HUD font {role_name}: dropped {dropped} glyph(s) with missing atlas page"
            );
        }
        valid[role_idx] = has_visible;
        if has_visible {
            fonts_out.push((font["lineHeight"].as_f64().unwrap_or(0.), rows));
        } else {
            fonts_out.push((0., Vec::new()));
        }
    }
    if valid.iter().any(|&ok| ok) {
        for idx in 0..4 {
            if valid[idx] {
                continue;
            }
            if let Some(donor) = FALLBACK_ORDER[idx].into_iter().find(|&d| valid[d]) {
                eprintln!(
                    "battle HUD fonts: {} missing usable bitmap atlas; using {}",
                    ROLES[idx].0, ROLES[donor].0
                );
                fonts_out[idx] = fonts_out[donor].clone();
            }
        }
    }
    Ok(())
}

fn install_fallback_hud_fonts(
    textures: &mut bfe_content_native::textures::Library,
    assets: &mut Vec<Asset>,
    fonts_out: &mut Vec<(f64, Vec<f64>)>,
) {
    eprintln!(
        "battle HUD fonts: no usable bitmap font atlas in common.json; using built-in fallback font"
    );
    let (image, fonts) = crate::app::battle::screens::ScreenArt::fallback_hud_fonts();
    let img_idx = textures.images.len();
    let (width, height) = (image.width, image.height);
    textures.images.push(bfe_content_native::textures::Image {
        path: String::new(),
        width,
        height,
        format: bfe_render::texture_format::Format::Rgba,
        premultiplied: false,
        data: image.rgba,
        mips: Vec::new(),
    });
    let asset_id = assets.len() as u32;
    assets.push(Asset {
        image: Some(img_idx),
        width: f64::from(width),
        height: f64::from(height),
    });
    fonts_out.clear();
    for font in fonts {
        let mut codes: Vec<u16> = font.glyphs.keys().copied().collect();
        codes.sort_unstable();
        let mut rows = Vec::with_capacity(codes.len() * G::WORDS);
        for code in codes {
            let g = font.glyphs[&code];
            let mut row = [0.; G::WORDS];
            row[G::CODE] = f64::from(code);
            row[G::PAGE] = f64::from(asset_id);
            row[G::ADVANCE] = g.advance;
            row[G::X0] = g.bounds[0];
            row[G::X1] = g.bounds[2];
            row[G::Y0] = g.bounds[1];
            row[G::Y1] = g.bounds[3];
            row[G::U0] = g.uv[0];
            row[G::V0] = g.uv[1];
            row[G::U1] = g.uv[2];
            row[G::V1] = g.uv[3];
            rows.extend(row);
        }
        fonts_out.push((font.height, rows));
    }
}

impl Prepared {
    // Reserve the fixed art slots even if a map omits an image. Optional art
    // uses handle zero, while present art resolves through TextureLibrary.
    pub fn new(content: &mut BattleContent) -> Result<Self, String> {
        let common = authored_json(&content.content.battle.common);
        let raster = content.textures.read("common/raster-hud/manifest.json")
            .ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or(Value::Null);
        let map = content
            .content
            .battle
            .world
            .get("name")
            .and_then(bfe_content::Value::as_str)
            .unwrap_or("")
            .to_string();
        let world = authored_json(&content.content.battle.world);
        let defs = content.defs()?;
        let mut result = Self {
            assets: vec![Asset {
                image: None,
                width: 0.,
                height: 0.,
            }],
            fonts: vec![],
            names: BTreeMap::new(),
            weapons: vec![],
            mounts: vec![],
            remotes: vec![],
            labels: vec![String::new()],
            strings: common["strings"].clone(),radar:super::radar::Teams::new(content),map:None,posts:vec![],max_health:vec![],unit_defs:vec![],
            class_meta: vec![],
            jet_threshold: vec![],
            post_meta: vec![],
            space_posts: vec![],
            record_names: RecordNames::default(),
            feed: super::hud_feed::Tables::new(&defs, &bfe_sim::world::admit::rows::props::live_sources(&content.content.battle)),
            reticles: vec![],
            target_classes: vec![],
            craft_classes: vec![],
            target_icons: vec![],
            turrets: vec![],
            shield_max: vec![],
            shield_icon: 0,
            buildings: vec![],
            building_classes: Vec::new(),
            repair_icon: 0,
            end_picture: 0,
            loadouts: vec![],
            sharp: (content.content.battle.family == bfe_family::GameFamily::Swbf1).then(super::reticle_vectors::Reticles::new),
            infantry_weapons: defs.weapons.len(),
            no_enter: vec![false; defs.registry.classes.len() + 1],
            scope_textures: BTreeMap::new(),
            friendly_blue: content.content.battle.family == bfe_family::GameFamily::Swbf2,
            // Battle.names: each mission team's label, else
            // its name; a team the mission does not list has none.
            team_names: std::array::from_fn(|team| {
                let entry = content.content.battle.world.get("mission").and_then(|m| m.get("teams")).and_then(|t| t.get(&team.to_string()));
                ["label", "name"]
                    .into_iter()
                    .find_map(|key| entry.and_then(|e| e.get(key)).and_then(bfe_content::Value::as_str).filter(|text| !text.is_empty()))
                    .unwrap_or("")
                    .to_string()
            }),
        };
        let mut asset = |name: &str, result: &mut Self| -> Result<u32, String> {
            if name.is_empty() {
                return Ok(0);
            }
            if let Some(id) = result.names.get(name) {
                return Ok(*id);
            }
            let lower = name.to_ascii_lowercase();
            if let Some(id) = result.names.get(&lower) {
                return Ok(*id);
            }
            // BattleHud resolves weapon art through anyTexture: the active
            // side, common, map, vehicles, then the other admitted sides.
            // Icons and reticles often live only in a side's texture table.
            let path = content.texture_paths.get(&lower).cloned();
            let loaded = path.map(|s| Asset::load(&mut content.textures, &s, &raster)).transpose()?
                .unwrap_or(Asset { image: None, width: 0., height: 0. });
            let id = result.assets.len() as u32;
            if let (Some(image), Some(reticles)) = (loaded.image, result.sharp.as_mut()) {
                if super::reticle_vectors::wanted(&lower) {
                    reticles.pending.push((id, image));
                }
            }
            result.assets.push(loaded);
            result.names.insert(name.into(), id);
            result.names.insert(lower, id);
            Ok(id)
        };
        for name in ART {
            asset(name, &mut result)?;
        }
        result.assets.push(Asset {
            image: None,
            width: 1.,
            height: 1.,
        });
        // Only the common art a battle screen names: the menus' briefing,
        // loading and side images stay out of the battle's memory.
        for name in bfe_battle_ui::surface::TEXTURE_NAMES.into_iter().chain(LOGOS) {
            let _ = asset(name, &mut result);
        }
        let mut loaded_fonts = Vec::with_capacity(4);
        load_prepared_fonts(&common, &mut loaded_fonts, |page_name| {
            let id = asset(page_name, &mut result)?;
            Ok((id > 0 && result.assets.get(id as usize).is_some_and(|a| a.image.is_some())).then_some(id))
        })?;
        result.fonts = loaded_fonts;
        result.record_names = RecordNames::new(&content.content, &defs.registry);
        result.max_health=vec![300.;defs.registry.classes.len()+1];result.unit_defs=vec![[0.;U::WORDS];defs.registry.classes.len()+1];
        // A 2005 class whose jetpack the HUD shows: the least fuel it starts with, as the
        // simulation reads the class. The game shows the bar for a class whose fuel recharges
        // and whose `JetShowHud` is not 0 (it is on unless the class turns it off, as every
        // Jedi's does, Vader's and the Emperor's hover jump among them).
        result.jet_threshold = vec![f32::NAN; defs.registry.classes.len() + 1];
        if content.content.battle.family == bfe_family::GameFamily::Swbf2 {
            for c in &defs.classes {
                if let (Some(id), Some(threshold)) = (c.registry_id, jet_bar_threshold(&c.record)) {
                    if let Some(slot) = result.jet_threshold.get_mut(id as usize) {
                        *slot = threshold;
                    }
                }
            }
        }
        for c in &defs.classes {
            if let Some(reg_id) = c.registry_id {
                let class_name = defs.names.text(c.name).to_string();
                let side = defs.names.text(c.side).to_string();
                let d = authored_json(&c.record);
                let display_name = d["displayName"]
                    .as_str()
                    .or_else(|| d["label"].as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| class_name.replace('_', " ").to_ascii_uppercase());
                let mut weapons = Vec::new();
                let mut weapon_ids = Vec::new();
                for &w_idx in &c.weapons {
                    if let Some(w_def) = defs.weapons.get(w_idx) {
                        let wd = authored_json(&w_def.record);
                        let w_label = wd["displayName"]
                            .as_str()
                            .or_else(|| wd["label"].as_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                w_def
                                    .class
                                    .map(|n| defs.names.text(n).to_ascii_uppercase())
                                    .unwrap_or_default()
                            });
                        if !w_label.is_empty() && !weapons.contains(&w_label) {
                            weapons.push(w_label);
                            if content.content.battle.family == bfe_family::GameFamily::Swbf2 {
                                weapon_ids.push(w_idx as u32 + 1);
                            }
                        }
                    }
                }
                // SpawnPort.roster follows the mission's team table. Faction
                // names do not imply team numbers: several Clone Wars maps
                // put CIS in team one and Republic in team two.
                let mut team = 0;
                let mut roster_order = usize::MAX;
                for candidate in 1..=2 {
                    let roster = content
                        .content
                        .battle
                        .world
                        .get("mission")
                        .and_then(|m| m.get("teams"))
                        .and_then(|t| t.get(&candidate.to_string()))
                        .and_then(|t| t.get("classes"))
                        .and_then(bfe_content::Value::as_array)
                        .unwrap_or(&[]);
                    if let Some(order) = roster.iter().position(|r| {
                        r.at(0)
                            .and_then(bfe_content::Value::as_str)
                            .is_some_and(|name| name.eq_ignore_ascii_case(&class_name))
                    }) {
                        team = candidate;
                        roster_order = order;
                        break;
                    }
                }
                result.class_meta.push(HudClassMeta {
                    jedi_controls: c.record.get("parents").and_then(bfe_content::Value::as_array)
                        .is_some_and(|parents| parents.iter().any(|parent| parent.as_str() == Some("com_jedi_default"))),
                    registry_id: reg_id as usize,
                    team,
                    roster_order,
                    side,
                    class_name,
                    display_name,
                    weapons,
                    weapon_ids,
                });
            }
        }
        for (id,definition,vehicle) in defs.classes.iter().filter_map(|c|c.registry_id.map(|id|(id,&c.record,false))).chain(defs.vehicles.iter().filter_map(|c|c.registry_id.map(|id|(id,&c.record,true)))){let id=id as usize;let d=if vehicle{definition.get("settings").unwrap_or(definition)}else{definition};result.max_health[id]=bfe_content::odf::num(d.get("MaxHealth"),if vehicle{1000.}else{300.});let row=&mut result.unit_defs[id];row[U::SOLDIER]=(!vehicle)as u8 as f64;row[U::KIND]=if vehicle{2.}else{0.};row[U::SCALE]=d.get("MapScale").and_then(bfe_content::Value::as_f64).unwrap_or(f64::NAN);row[U::SCAN]=bfe_content::odf::num(d.get("ScanningRange"),0.);row[U::TRANSMIT]=bfe_content::odf::num(d.get("TransmitRange"),0.);let texture=d.get("MapTexture").and_then(bfe_content::Value::as_str);let handle=asset(texture.unwrap_or(""),&mut result)?;let row=&mut result.unit_defs[id];row[U::TEXTURE]=handle as f64;row[U::HAS_MAP_TEXTURE]=texture.is_some()as u8 as f64;}
        // Resolve mounted HUD facts before texture admission ends. Turret
        // records identify a placed building rather than a vehicle class.
        for vehicle in &defs.vehicles {
            let Some(source) = vehicle.registry_id else {
                continue;
            };
            let settings = vehicle.record.get("settings").unwrap_or(&vehicle.record);
            let icon = asset(
                settings
                    .get("HealthTexture")
                    .and_then(bfe_content::Value::as_str)
                    .unwrap_or("hud_vehiclehealth"),
                &mut result,
            )?;
            let mut seats = Vec::new();
            let mut seat_keys = Vec::new();
            for seat in &vehicle.seats {
                // A 2005 seat exports its own plural `position` beside its
                // settings; a 2004 seat keeps its position under the key's hash.
                let key = seat_position_key(&seat.record);
                seat_keys.push(key.to_owned());
                let fallback = match key {
                    "common.vehiclepositions.pilot" => "PILOT",
                    "common.vehiclepositions.copilot" => "CO-PILOT",
                    "common.vehiclepositions.gunner" => "MAIN GUNNER",
                    "common.vehiclepositions.bomber" => "BOMBADIER",
                    "common.vehiclepositions.leftturret" => "LEFT TURRET",
                    "common.vehiclepositions.rightturret" => "RIGHT TURRET",
                    "common.vehiclepositions.passenger" => "PASSENGER",
                    _ => "",
                };
                seats.push(result.labels.len() as u32);
                result
                    .labels
                    .push(result.strings[key].as_str().unwrap_or(fallback).into());
            }
            let has_energy = bfe_content::odf::num(settings.get("EnergyBar"), 0.) > 0.
                || vehicle.record.get("base").and_then(bfe_content::Value::as_str) == Some("flyer");
            result.mounts.push(MountHud {
                kind: k::VEHICLE as f64,
                source: source as usize,
                health: bfe_content::odf::num(settings.get("MaxHealth"), 1000.),
                icon,
                target_icon: 0,
                seats,
                seat_keys,
                has_energy,
                energy_bar: vehicle.record.get("boost").and_then(|b| b.get("bar")).and_then(bfe_content::Value::as_f64).unwrap_or(0.),
            });
        }
        let buildings = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle);
        for prop in &defs.props {
            if prop.base.map(|name| defs.names.text(name)) != Some("armedbuilding") {
                continue;
            }
            let settings = prop.record.get("settings").unwrap_or(&prop.record);
            let icon = asset(
                settings
                    .get("HealthTexture")
                    .and_then(bfe_content::Value::as_str)
                    .unwrap_or("hud_vehiclehealth"),
                &mut result,
            )?;
            // A turret record names its building by its place among the
            // live buildings (online/turrets.rs), not in props.json.
            let Some(building) = buildings.iter().position(|source| *source == prop.index) else {
                continue;
            };
            let target_icon = asset(settings.get("HealthTexture").and_then(bfe_content::Value::as_str).unwrap_or(""), &mut result)?;
            result.mounts.push(MountHud {
                kind: k::TURRET as f64,
                source: building,
                health: bfe_content::odf::num(settings.get("MaxHealth"), 1000.),
                icon,
                target_icon,
                seats: vec![],
                seat_keys: vec![],
                has_energy: false,
                energy_bar: 0.,
            });
            // Where the turret stands and how big its model is, for the
            // reticle's target search.
            let model_box = prop
                .record
                .get("model")
                .and_then(bfe_content::Value::as_str)
                .and_then(|model| content.content.battle.props.as_ref()?.get("models")?.get(model)?.get("box"));
            let mut matrix = [0.; 16];
            for (at, value) in matrix.iter_mut().enumerate() {
                *value = prop.record.get("matrix").and_then(|m| m.at(at)).and_then(bfe_content::Value::as_f64).unwrap_or(0.);
            }
            let (center, radius) = super::hud_target::turret_sphere(model_box, &matrix);
            result.turrets.push((building, center, radius));
        }
        // Each class as the reticle's target search sees it, and the icon
        // an enemy of that class shows by (enemyHealth).
        result.target_classes = vec![super::hud_target::Class { scale: 1., category: 0 }; defs.registry.classes.len() + 1];
        result.target_icons = vec![0; defs.registry.classes.len() + 1];
        if content.family == bfe_family::GameFamily::Swbf2 {
            result.craft_classes = defs.registry.classes.iter().enumerate().map(|(i, name)| (audio_control::swbf2::zero_hash(name), i + 1)).collect();
        }
        // What a repair weapon can lock among the live buildings, by the
        // building's place among them (a lock and a state record both name
        // it so): its MaxHealth (a Building's is unbounded without one) and
        // its own HealthTexture, 0 for none.
        result.repair_icon = asset("hud_active_repair_icon", &mut result)?;
        result.buildings = vec![(f64::INFINITY, 0); buildings.len()];
        if content.family == bfe_family::GameFamily::Swbf2 {
            result.building_classes.resize_with(buildings.len(), Default::default);
        }
        for prop in &defs.props {
            let Some(building) = buildings.iter().position(|source| *source == prop.index) else {
                continue;
            };
            let settings = prop.record.get("settings").unwrap_or(&prop.record);
            let icon = asset(settings.get("HealthTexture").and_then(bfe_content::Value::as_str).unwrap_or(""), &mut result)?;
            result.buildings[building] = (bfe_content::odf::num(settings.get("MaxHealth"), f64::INFINITY), icon);
            if let (Some(label), Some(class)) = (result.building_classes.get_mut(building), prop.class) {
                *label = (defs.names.text(class).to_owned(), bfe_content::odf::num(prop.record.get("team"), 0.) as u8);
            }
        }
        // A droideka's shield is its weapon of base "shield": the bar is
        // the shield over that weapon's MaxShield (Droideka).
        result.shield_max = vec![0.; defs.registry.classes.len() + 1];
        result.shield_icon = asset("hud_shield_icon", &mut result)?;
        for class in &defs.classes {
            let Some(id) = class.registry_id else { continue };
            let shield = class.weapons.iter().filter_map(|&index| defs.weapons.get(index)).find(|weapon| weapon.base.map(|base| defs.names.text(base)) == Some("shield"));
            result.shield_max[id as usize] = shield.and_then(|weapon| weapon.record.get("MaxShield")).and_then(bfe_content::Value::as_f64).unwrap_or(0.);
            result.target_classes[id as usize] = super::hud_target::Class::soldier(&class.record);
            result.no_enter[id as usize] = bfe_content::odf::num(class.record.get("NoEnterVehicles"), 0.) != 0.;
            let icon = asset(class.record.get("HealthTexture").and_then(bfe_content::Value::as_str).unwrap_or(""), &mut result)?;
            result.target_icons[id as usize] = icon;
        }
        for vehicle in &defs.vehicles {
            let Some(id) = vehicle.registry_id else { continue };
            let settings = vehicle.record.get("settings").unwrap_or(&vehicle.record);
            result.target_classes[id as usize] = super::hud_target::Class::vehicle(settings);
            let icon = asset(settings.get("HealthTexture").and_then(bfe_content::Value::as_str).unwrap_or(""), &mut result)?;
            result.target_icons[id as usize] = icon;
        }
        // The posts a placed building stands for: its destruction takes the
        // post out of the battle (props.json instances naming a post).
        let objectives: Vec<&str> = content
            .content
            .battle
            .props
            .as_ref()
            .and_then(|props| props.get("instances"))
            .and_then(bfe_content::Value::as_array)
            .unwrap_or(&[])
            .iter()
            .filter_map(|instance| instance.get("post").and_then(bfe_content::Value::as_str))
            .filter(|post| !post.is_empty())
            .collect();
        // The names players read for the posts (post_names): never their
        // system names. The game's own "Command Post" in the copy's language.
        let descs = content.content.battle.world.get("commandPosts").and_then(bfe_content::Value::as_array).unwrap_or(&[]);
        let family = content.content.battle.family;
        let word_key = if family == bfe_family::GameFamily::Swbf2 { super::post_names::COMMAND_POST_2005 } else { "game.spawndisplay.spawnpointtitle" };
        let word = result.strings[word_key].as_str().filter(|s| !s.trim().is_empty())
            .unwrap_or("Command Post")
            .to_string();
        let map_name = content.content.battle.world.get("name").and_then(bfe_content::Value::as_str).unwrap_or("");
        let mut facts = descs.iter().map(super::post_names::facts).collect::<Vec<_>>();
        if family == bfe_family::GameFamily::Swbf2 {
            let world = content.map["world"].as_str().unwrap_or("");
            super::post_names::localize_2005(&mut facts, map_name, world, &result.strings);
        }
        let post_names = super::post_names::post_names(family, map_name, &facts, &word);
        let ai_mission = bfe_content::mission::select_ai_mission(
            content.content.battle.ai_mission.as_ref(),
            content.content.battle.world.get("mission"),
        );
        let ai_records = ai_mission
            .as_ref()
            .and_then(|m| m.get("posts"))
            .and_then(bfe_content::Value::as_array)
            .unwrap_or(&[]);
        // The class record a 2004 command vehicle's post takes (command_record).
        let command_spawns = |name: &str| ai_mission.as_ref().and_then(|m| m.get("commandClasses")).and_then(|c| c.get(name))
            .and_then(|c| c.get("spawnPoints")).and_then(bfe_content::Value::as_array).is_some_and(|points| !points.is_empty());
        let world_spawns = content.content.battle.world.get("spawns");
        let post_spawnable = |desc: &bfe_content::Value, index: usize, position: [f64; 3]| -> bool {
            use bfe_content::Value as V;
            let world_name = desc.get("name").and_then(V::as_str).map(str::to_string).unwrap_or_else(|| format!("#{index}"));
            let record = ai_records
                .iter()
                .find(|r| r.get("name").and_then(V::as_str).is_some_and(|n| n.to_lowercase() == world_name.to_lowercase()))
                .or_else(|| {
                    if desc.get("name").and_then(V::as_str).is_some() {
                        None
                    } else {
                        ai_records.iter().find(|r| {
                            r.get("name").and_then(V::as_str).is_none()
                                && r.get("position").and_then(V::as_array).is_some_and(|p| {
                                    let d = |i: usize| bfe_content::js::to_number(p.get(i)) - position[i];
                                    (d(0) * d(0) + d(1) * d(1) + d(2) * d(2)).sqrt() < 0.01
                                })
                        })
                    }
                });
            match record {
                Some(record) => {
                    let has_path = record
                        .get("spawnPath")
                        .filter(|v| v.truthy())
                        .and_then(|p| p.get("present"))
                        .is_some_and(V::truthy);
                    let class_points = bfe_content::js::to_number(record.get("classSpawnPoints"));
                    has_path || (class_points.is_finite() && class_points > 0.0)
                }
                None => desc.get("spawnPath").filter(|v| v.truthy()).is_some_and(|path| {
                    if desc.get("spawnPoints").and_then(V::as_array).is_some_and(|p| !p.is_empty()) {
                        return true;
                    }
                    let wanted = path.as_str().unwrap_or("").to_lowercase();
                    world_spawns
                        .and_then(V::as_object)
                        .and_then(|o| o.entries().find(|(k, _)| k.to_lowercase() == wanted))
                        .and_then(|(_, v)| v.as_array())
                        .is_some_and(|p| !p.is_empty())
                }),
            }
        };
        let is_swbf2 = content.content.battle.family == bfe_family::GameFamily::Swbf2;
        for (index, desc) in descs.iter().enumerate().take(hud_model::MAX_POSTS) {
            let name = desc.get("name").and_then(bfe_content::Value::as_str).map(str::to_string)
                .unwrap_or_else(|| format!("#{index}"));
            let Some(id) = defs.registry.posts.iter().position(|n| *n == name).map(|i| i + 1) else { continue };
            let d = authored_json(desc);
            let mut row = [0.; P::WORDS];
            row[P::X] = d["matrix"][12].as_f64().unwrap_or(0.);
            row[P::Z] = d["matrix"][14].as_f64().unwrap_or(0.);
            row[P::ACTIVE] = 1.;
            row[P::TEAM] = d["team"].as_f64().unwrap_or(0.);
            row[P::TEXTURE] = asset(d["mapTexture"].as_str().unwrap_or(""), &mut result)? as f64;
            row[P::SCALE] = d["mapScale"].as_f64().unwrap_or(2.5);
            // The 2005 HUD supplies its own post picture. A scale of zero hides
            // that picture even when the post has no texture field of its own.
            let mapped = if is_swbf2 {
                row[P::SCALE] > 0.
            } else {
                d.get("mapTexture").is_none()
                    || (d["mapTexture"].as_str().is_some_and(|s| !s.is_empty()) && row[P::SCALE] > 0.)
            };
            row[P::MAPPED] = mapped as u8 as f64;
            let region = desc.get("capture").filter(|v| v.truthy()).map(bfe_content::regions::build_region);
            let named = post_names[index].clone();
            let label = named.title;
            let y = d["matrix"][13].as_f64().unwrap_or(0.);
            let position = [row[P::X], y, row[P::Z]];
            let map_number = named.number;
            result.post_meta.push(HudPostMeta {
                map_number, mapped, id, name: name.clone(), display_name: label.clone(), position,
                team: row[P::TEAM] as u8, active: true,
                switch_radius: if is_swbf2 { d["switchClassRadius"].as_f64().unwrap_or(0.) } else { 0. },
                spawnable: post_spawnable(desc, index, position),
            });
            let building = !name.starts_with('#') && objectives.contains(&name.as_str());
            result.posts.push(Post {
                id, row, label, map: named.map, region, counts: [[0.; PC::WORDS]; 8],
                count: 0, building, seen: None, mobile: None,
            });
        }
        // Vehicle pads reserve transport-N identities in the same registry as
        // placed posts. Their live position and owner come from hull records;
        // capture summaries only describe placed posts.
        for (slot, pad) in content.content.battle.vehicle_def.as_ref()
            .and_then(|v| v.get("spawns")).and_then(bfe_content::Value::as_array)
            .unwrap_or(&[]).iter().enumerate()
        {
            if result.posts.len() >= hud_model::MAX_POSTS { break; }
            let Some(variants) = pad.get("classes").and_then(bfe_content::Value::as_object) else { continue };
            let mut classes = Vec::new();
            for (_, name) in variants.entries() {
                let Some(name) = name.as_str() else { continue };
                let Some(class) = defs.vehicles.iter().find(|v| defs.names.text(v.name) == name) else { continue };
                if !mobile_spawn_class(family, &class.record) { continue; }
                let Some(id) = class.registry_id else { continue };
                let label = class.record.get("label").and_then(bfe_content::Value::as_str).unwrap_or(name).to_string();
                classes.push(MobileClass { id: id as usize, label, spawns: command_spawns(name) });
            }
            if classes.is_empty() { continue; }
            let name = format!("transport-{slot}");
            let Some(id) = defs.registry.posts.iter().position(|n| *n == name).map(|i| i + 1) else { continue };
            let label = classes[0].label.clone();
            let mut row = [0.; P::WORDS];
            // The minimap draws placed posts and the vehicle's own marker.
            // Mobile posts are additional spawn choices, not a second icon.
            row[P::MAPPED] = 0.;
            row[P::SCALE] = 2.5;
            result.post_meta.push(HudPostMeta { map_number: None, mapped: true, id, name, display_name: label.clone(), position: [0.; 3], team: 0, active: false, switch_radius: 0., spawnable: true });
            result.posts.push(Post { id, row, map: label.clone(), label, region: None, counts: [[0.; PC::WORDS]; 8], count: 0,
                building: false, seen: None, mobile: Some((slot, classes)) });
        }
        for craft in bfe_content::vehicle_swbf2::space_transports(&content.content.battle) {
            let Some(id) = defs.registry.posts.iter().position(|n| *n == craft.name).map(|i| i + 1) else { continue };
            let label = craft.unit.get("displayName").and_then(bfe_content::Value::as_str)
                .map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Transport");
            result.space_posts.push(SpacePost {
                slot: craft.slot, id, name: craft.name,
                label_key: format!("entity.{}", craft.class.replacen('_', ".", 1)), label: label.to_owned(),
            });
        }
        let definitions = defs
            .weapons
            .iter()
            .map(|w| (&w.record, None))
            .chain(
                defs.vehicles
                    .iter()
                    .filter(|v| v.registry_id.is_some())
                    .flat_map(|v| &v.seats)
                    .flat_map(|s| s.weapons.iter().enumerate().filter_map(|(channel, w)| w.get("def").map(|def| (def, Some(channel))))),
            )
            .chain(
                defs.props
                    .iter()
                    .filter(|p| p.base.map(|n| defs.names.text(n)) == Some("armedbuilding"))
                    .filter_map(|p| p.record.get("weapon").map(|def| (def, Some(0)))),
            );
        let family = content.content.battle.family;
        // Vehicle.current indexes its seat weapons by trigger channel; the
        // nested weapon definition only supplies the common firing constants.
        for (index, (weapon, mounted_channel)) in definitions.enumerate() {
            if family == bfe_family::GameFamily::Swbf2 {
                result.loadouts.push(super::mission::Loadout::of(weapon));
            }
            let cooked = bfe_sim::world::admit::rows::combat::vehicle_weapon_for_family(family, weapon).map_err(|e| e.to_string())?;
            let weapon = &cooked;
            let d = authored_json(weapon);
            let mut row = [0.; W::WORDS];
            row[W::ID] = (index + 1) as f64;
            row[W::ICON] = asset(d["IconTexture"].as_str().unwrap_or(""), &mut result)? as f64;
            row[W::RETICLE] = asset(d["ReticuleTexture"].as_str().unwrap_or(""), &mut result)? as f64;
            row[W::LOCK] = (d["base"].as_str() == Some("launcher") && d["ordnance"]["base"].as_str() == Some("missile")) as u8 as f64;
            let fields = read_hud_weapon_fields_for_family(family, &d, mounted_channel);
            let scope = asset(&fields.scope_asset, &mut result)?;
            row[W::LABEL] = result.labels.len() as f64;
            result.labels.push(d["label"].as_str().unwrap_or("").into());
            for (at, value) in fields.stats {
                row[at] = value;
            }
            if family == bfe_family::GameFamily::Swbf1 {
                row[W::LOCK_OFF_ANGLE] = swbf1_lock_ring(&row);
            }
            result.reticles.push(super::hud_target::Reticle::new_for_family(family, weapon));
            result.weapons.push(Weapon {
                row,
                channel: fields.channel,
                scope,
                scope_name: fields.scope_name,
                sniper_scope: fields.sniper_scope,
                zoom_first_person: fields.zoom_first_person,
            });
        }
        for (i, (_, def)) in defs.registry.combat.iter().enumerate() {
            if def.get("base").and_then(bfe_content::Value::as_str) != Some("droid") {
                continue;
            }
            let icon = asset(
                def.get("HealthTexture")
                    .and_then(bfe_content::Value::as_str)
                    .unwrap_or("hud_health"),
                &mut result,
            )?;
            let mut rem_weapons = [None, None];
            // A 2005 droid's guns are kept beside the registry (DEPLOYED_KEY).
            let guns = bfe_sim::world::admit::rows::recon::droid_guns(def);
            if let Some(w_list) = guns.and_then(bfe_content::Value::as_array) {
                for (slot, weapon) in w_list.iter().enumerate().take(2) {
                    if family == bfe_family::GameFamily::Swbf2 {
                        result.loadouts.push(super::mission::Loadout::of(weapon));
                        result.reticles.push(super::hud_target::Reticle::new_for_family(family, weapon));
                    }
                    let d = authored_json(weapon);
                    let index = result.weapons.len();
                    let mut row = [0.; W::WORDS];
                    row[W::ID] = (index + 1) as f64;
                    row[W::ICON] = asset(d["IconTexture"].as_str().unwrap_or(""), &mut result)? as f64;
                    row[W::RETICLE] = asset(d["ReticuleTexture"].as_str().unwrap_or(""), &mut result)? as f64;
                    let fields = read_hud_weapon_fields_for_family(family, &d, Some(slot));
                    let scope = asset(&fields.scope_asset, &mut result)?;
                    row[W::LABEL] = result.labels.len() as f64;
                    result.labels.push(d["label"].as_str().unwrap_or("").into());
                    for (at, value) in fields.stats {
                        row[at] = value;
                    }
                    result.weapons.push(Weapon {
                        row,
                        channel: slot,
                        scope,
                        scope_name: fields.scope_name,
                        sniper_scope: fields.sniper_scope,
                        zoom_first_person: fields.zoom_first_person,
                    });
                    rem_weapons[slot] = Some(index);
                }
            }
            result.remotes.push(RemoteHud {
                def_id: i + 1,
                health: bfe_content::odf::num(def.get("MaxHealth"), 40.),
                icon,
                weapons: rem_weapons,
            });
        }
        // The end of battle's picture, where the content has it (it is added to content prepared
        // before it was made: app/content_additions.rs); the words show without it.
        if let Ok(picture) = Asset::load(&mut content.textures, END_PICTURE, &raster) {
            result.end_picture = result.assets.len() as u32;
            result.assets.push(picture);
        }
        if result.fonts.iter().all(|(_, rows)| rows.is_empty()) {
            install_fallback_hud_fonts(&mut content.textures, &mut result.assets, &mut result.fonts);
        }
        if let Some(map_def)=world.get("minimap").filter(|m|!m.is_null()){let image=if let Some(texture)=map_def["texture"].as_str(){let image=content.textures.load(&format!("maps/{map}/{texture}"))?;let source=&content.textures.images[image];let id=result.assets.len();result.assets.push(Asset{image:Some(image),width:source.width as f64,height:source.height as f64});id as f64}else{0.};result.map=Some([map_def["center"][0].as_f64().unwrap_or(0.),map_def["center"][1].as_f64().unwrap_or(0.),map_def["half"].as_f64().unwrap_or(1.),world["commandPost"]["mapScale"].as_f64().unwrap_or(bfe_battle_ui::spawn::DEFAULT_POST_MAP_SCALE),image]);}
        if let Some(reticles) = result.sharp.as_mut() {
            reticles.trace(&content.textures);
        }
        if family == bfe_family::GameFamily::Swbf1 {
            separate_scope_assets(&mut result.weapons, &mut result.assets);
        }
        Ok(result)
    }
    /// The content images the weapons' scopes are drawn from. A scope picture is one quarter,
    /// mirrored about the screen's centre: clear there, dark at its outer edges. Sampled
    /// repeating, the outer edge shows as a line through the middle, so each needs a clamped
    /// texture (`set_scope_texture`).
    pub(crate) fn scope_images(&self) -> BTreeSet<usize> {
        scope_assets(&self.weapons).into_iter().filter_map(|id| self.assets.get(id as usize)?.image).collect()
    }
    pub(crate) fn set_scope_texture(&mut self, image: usize, texture: u32) {
        self.scope_textures.insert(image, texture);
    }
    pub fn admit(self, bridge: &mut Bridge, textures: &[u32], solid: u32, size: [i32; 2]) -> Result<Hud, String> {
        bridge.hud_model.friendly_blue = self.friendly_blue;
        let scopes = scope_assets(&self.weapons);
        // Both map and mask entries in HudPass are sampler handles. Asset
        // zero and solid artwork share the same white pixel.
        bridge.hud_images.insert(solid as i32, 1, 1, &[255; 4]);
        for (id, a) in self.assets.iter().enumerate() {
            let texture = match a.image {
                Some(image) => {
                    // Live maps retain all content images in source order.
                    // Reuse their unflipped pixels and mips, even when a
                    // larger atlas preserves the original HUD dimensions.
                    let clamped = scopes.contains(&(id as u32)).then(|| self.scope_textures.get(&image)).flatten();
                    let handle = clamped.copied().unwrap_or(textures[image]) as i32;
                    if handle >= 0 {
                        bridge.hud_images.material(handle, image, clamped.is_some());
                    }
                    handle
                }
                None if id == A::SOLID as usize || id == 0 => solid as i32,
                None => -1,
            };
            let ready = if id == 0 { true } else { texture >= 0 };
            bridge.hud_model_asset(id as u32, texture, a.width.max(if id == 0 { 1.0 } else { 0.0 }), a.height.max(if id == 0 { 1.0 } else { 0.0 }), ready);
        }
        for (i, (height, rows)) in self.fonts.iter().enumerate() {
            bridge.hud_model_font(i as u32, *height, rows);
        }
        let mut labels = vec![0u32];
        for label in &self.labels[1..] {
            labels.push(bridge.hud_model_text(label, false));
        }
        let mut mounts = self.mounts;
        for mount in &mut mounts {
            for name in &mut mount.seats {
                *name = labels[*name as usize];
            }
        }
        let mut weapons = self.weapons;
        for weapon in &mut weapons {
            weapon.row[W::LABEL] = labels[weapon.row[W::LABEL] as usize] as f64;
        }
        for (index, text) in [
            "TAKEOFF PATH BLOCKED",
            "LANDING PATH BLOCKED",
            "TOO FAST TO LAND",
            "NO LANDING ZONE",
            "FLIGHT CEILING",
        ]
        .iter()
        .enumerate()
        {
            bridge.hud_model.input[H::PROMPT_TEXTS + 2 + index] =
                bridge.hud_model_text(text, false) as f64;
        }
        for (at, key, fallback) in [
            (H::VICTORY, "hud.victory_in", ""),
            (H::DEFEAT, "hud.defeat_in", ""),
            (
                H::LEAVING_TEXT,
                "game.tooltips.leaving_battlefield",
                "LEAVING BATTLEFIELD",
            ),
        ] {
            let text = self.strings[key].as_str().unwrap_or(fallback);
            let id = bridge.hud_model_text(text, false);
            bridge.hud_model.input[at] = id as f64;
        }
        // killMessage's lines by type (died, suicide, teamkill, killed):
        // the localized template, else its English fallback. The feed puts
        // the whole line in capitals, as BattleHud.message does.
        for (index, (key, fallback)) in [
            ("game.infomsg.died", "%s DIED"),
            ("game.infomsg.suicide", "%s KILLED HIMSELF"),
            ("game.infomsg.teamkill", "%s KILLED TEAMMATE %s"),
            ("game.infomsg.killed", "%s KILLED %s"),
        ]
        .into_iter()
        .enumerate()
        {
            let text = self.strings[key].as_str().filter(|text| !text.is_empty()).unwrap_or(fallback);
            bridge.hud_model.input[H::KILL_TEMPLATES + index] = bridge.hud_model_text(text, true) as f64;
        }
        for (menu, group) in ["field", "driver", "gunner"].into_iter().enumerate() {
            for (line, side) in ["up", "down", "right", "left"].into_iter().enumerate() {
                let text = self.strings[&format!("game.squadcommand.{group}.{side}")].as_str().filter(|text| !text.trim().is_empty());
                if let Some(text) = text {
                    bridge.hud_model.squad_texts[menu][line] = bridge.hud_model_text(text, true) as usize;
                }
            }
        }
        let indices: Vec<u32> = (0..render::QUADS as u32)
            .flat_map(|i| [i * 4, i * 4 + 1, i * 4 + 2, i * 4 + 2, i * 4 + 1, i * 4 + 3])
            .collect();
        bridge.hud_init(&indices);
        let program = bridge.add_owned_program("post-hud/hud")?;
        bridge.r.hud.prepare_program(program as usize,bfe_render::programs::spec("post-hud/hud")?.uniforms);
        let mut projection = Matrix4::default();
        let tan =
            bfe_pose::rig::math::sin(std::f64::consts::PI / 6.) / bfe_pose::rig::math::cos(std::f64::consts::PI / 6.);
        projection.make_perspective(-tan, tan, 0.75 * tan, -0.75 * tan, 1., 10000., CoordinateSystem::WebGL);
        let input = &mut bridge.r.hud.input;
        input[render::IN_PROGRAM] = program as f64;
        for (i, m) in [projection, Matrix4::default()].iter().enumerate() {
            let at = render::IN_CAMERA + i * 18;
            input[at] = i as f64;
            input[at + 1] = 16.;
            input[at + 2..at + 18].copy_from_slice(&m.elements);
        }
        input[render::IN_SLOTS..render::IN_SLOTS + 3].copy_from_slice(&[2., 3., 4.]);
        input[render::IN_VIEWPORT..render::IN_VIEWPORT + 2].copy_from_slice(&[size[0] as f64, size[1] as f64]);
        let mut posts=self.posts;for post in &mut posts{post.row[P::LABEL]=if post.map.is_empty(){0.}else{bridge.hud_model_text(&post.map,true)as f64};}
        let names: HashMap<String, u32> = self.names.into_iter().collect();
        // The shared HUD addresses pictures by handle, the 2005 map by name.
        let icon_names: HashMap<_, _> = names.iter().map(|(name, id)| (*id, name.to_ascii_lowercase())).collect();
        let map_icons = self.unit_defs.iter().map(|row| {
            if row[U::HAS_MAP_TEXTURE] == 0. || row[U::TEXTURE] == 0. {
                return String::new();
            }
            icon_names.get(&(row[U::TEXTURE] as u32)).cloned().unwrap_or_default()
        }).collect();
        let mut strings = HashMap::new();
        if let Some(obj) = self.strings.as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    strings.insert(k.clone(), s.to_string());
                }
            }
        }
        // onOver uses the two literal banner labels, not the
        // localized "VICTORY IN" / "DEFEAT IN" countdown templates.
        let end_labels = [
            bridge.hud_model_text("VICTORY", false),
            bridge.hud_model_text("DEFEAT", false),
        ];
        let mut feed = super::hud_feed::Feed::new(self.feed);
        for (line, key) in feed.squad_lines.iter_mut().zip(["731fd493", "0e0280e5", "f00699ad", "7e3c4096"]) {
            if let Some(value) = strings.get(key).filter(|value| !value.trim().is_empty()) {
                line.clone_from(value);
            }
        }
        let mut hud = Hud {
            loadouts: self.loadouts,
            sharp: self.sharp,
            enhanced_reticle: true,
            weapons,
            mounts,
            remotes: self.remotes,
            size,
            quads: 0,
            frames: 0,
            teams: [[0.; 4]; 8],
            health_subject: None,radar:self.radar,map:self.map,posts,max_health:self.max_health,unit_defs:self.unit_defs,countdown:f64::NAN,spawn_countdown:SpawnCountdown::default(),losing:false,
            over: false,
            game_over: false,
            finished: false,
            loser: 0,
            end_labels,
            names,
            map_icons,
            strings,
            class_meta: self.class_meta,
            jet_threshold: self.jet_threshold,
            post_meta: self.post_meta,
            space_posts: self.space_posts,
            record_names: self.record_names,
            own_summary: HudOwnSummary::default(),
            auto_build: true,
            flight_key: String::new(),
            use_key: String::new(),
            scope: 0,
            scope_weapon: None,
            zoom_first_person: false,
            scoped: false,
            scope_view: false,
            gun_scope: None,
            sight: Default::default(),
            reticle_at: [0.5, 0.5],
            reticle_visible: true,
            reticle_ray: None,
            reticle_relation: 4.,
            hover_target: None,
            lock_target: None,
            marked: None,
            aimed_space: None,
            feed,
            team_names: self.team_names,
            post_changes: Vec::new(),
            targets: super::hud_target::Targets::new(self.target_classes, self.turrets),
            reticles: self.reticles,
            target_icons: self.target_icons,
            aimed: [None; 2],
            locks: [None; 2],
            seat_weapons: [None; 2],
            gunner_yaw: None,
            recon: None,
            infantry_weapons: self.infantry_weapons,
            no_enter: self.no_enter,
            enterable_mount: None,
            corrected: 0,
            craft_classes: self.craft_classes,
            craft: None,
            score: None,
            shield_max: self.shield_max,
            shield_icon: self.shield_icon,
            buildings: self.buildings,
            building_classes: self.building_classes,
            repair_icon: self.repair_icon,
            end_picture: self.end_picture,
        };
        let bindings = bfe_interface::default_flight_bindings();
        let code = bindings
            .get("takeoff")
            .and_then(|codes| codes.first())
            .map_or("", String::as_str);
        hud.set_flight_key(bridge, &bfe_interface::key_name(code));
        // The change of unit at a post (an addition to 2004 battles): its prompt in the tool-tip line.
        bridge.hud_model.input[H::POST_CHANGE_TEXT] =
            bridge.hud_model_text(&format!("{} TO CHANGE UNIT", bfe_interface::key_name("KeyE")), false) as f64;
        Ok(hud)
    }

    #[cfg(test)]
    pub(crate) fn into_test_hud(self) -> Hud {
        let mut strings = HashMap::new();
        if let Some(obj) = self.strings.as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    strings.insert(k.clone(), s.to_string());
                }
            }
        }
        Hud {
            loadouts: self.loadouts,
            sharp: self.sharp,
            enhanced_reticle: true,
            weapons: self.weapons,
            mounts: self.mounts,
            remotes: self.remotes,
            size: [1280, 720],
            quads: 0,
            frames: 0,
            teams: [[0.; 4]; 8],
            health_subject: None,
            radar: self.radar,
            map: self.map,
            posts: self.posts,
            max_health: self.max_health,
            unit_defs: self.unit_defs,
            countdown: f64::NAN,
            spawn_countdown: SpawnCountdown::default(),
            losing: false,
            over: false,
            game_over: false,
            finished: false,
            loser: 0,
            end_labels: [0, 0],
            names: self.names.into_iter().collect(),
            map_icons: Vec::new(),
            strings,
            class_meta: self.class_meta,
            jet_threshold: self.jet_threshold,
            post_meta: self.post_meta,
            space_posts: self.space_posts,
            record_names: self.record_names,
            own_summary: HudOwnSummary::default(),
            auto_build: false,
            flight_key: String::new(),
            use_key: String::new(),
            scope: 0,
            scope_weapon: None,
            zoom_first_person: false,
            scoped: false,
            scope_view: false,
            gun_scope: None,
            sight: Default::default(),
            reticle_at: [0.5, 0.5],
            reticle_visible: true,
            reticle_ray: None,
            reticle_relation: 4.,
            hover_target: None,
            lock_target: None,
            marked: None,
            aimed_space: None,
            feed: super::hud_feed::Feed::new(self.feed),
            team_names: self.team_names,
            post_changes: Vec::new(),
            targets: super::hud_target::Targets::new(self.target_classes, self.turrets),
            reticles: self.reticles,
            target_icons: self.target_icons,
            aimed: [None; 2],
            locks: [None; 2],
            seat_weapons: [None; 2],
            gunner_yaw: None,
            recon: None,
            infantry_weapons: self.infantry_weapons,
            no_enter: self.no_enter,
            enterable_mount: None,
            corrected: 0,
            craft_classes: self.craft_classes,
            craft: None,
            score: None,
            shield_max: self.shield_max,
            shield_icon: self.shield_icon,
            buildings: self.buildings,
            building_classes: self.building_classes,
            repair_icon: self.repair_icon,
            end_picture: self.end_picture,
        }
    }
}
/// The minimap's heading before the vehicles and turrets are placed (a seat's or a manned
/// turret's shown aim replaces it then). On foot, as a droideka and at a predicted hull's
/// controls it is the yaw of the view this frame shows. A remote without a predicted
/// droid pose keeps its last corrected heading. A seat without a shown aim keeps the body's yaw.
fn heading(own: &super::receiver::Own, piloting: bool, view_yaw: f64) -> f64 {
    if own.remote.is_some() {
        own.remote_yaw
    } else if own.mount.is_some() && !piloting {
        own.yaw
    } else {
        view_yaw
    }
}
/// The most seats the 2004 health panel lights, one pip each.
const SEAT_PIPS: usize = 5;
/// The 2004 health panel's seat pips for the hull the player sits in: 1 his own seat, 2 anyone
/// else's, 0 a free one, and -1 past its last. A turret and a player on foot have none.
fn seat_pips(feed: &super::hud_feed::Feed, receiver: &Receiver, mount: Option<&[f64; r::STRIDE]>) -> [f64; SEAT_PIPS] {
    let mut pips = [-1.; SEAT_PIPS];
    if let Some(row) = mount.filter(|row| row[r::KIND] == k::VEHICLE as f64) {
        let held = feed.aboard(row[r::ID] as u32, row[r::GENERATION] as u32);
        for (seat, pip) in pips.iter_mut().enumerate().take(row[r::SEAT_COUNT] as usize) {
            *pip = if receiver.own.mount.is_some_and(|lease| lease.2 == seat) {
                1.
            } else if held & (1 << seat) != 0 {
                2.
            } else {
                0.
            };
        }
    }
    pips
}
impl Hud {
    /// Whether the countdown runs against `team`, the player's own. The record's flag speaks for one
    /// side of the server's, the same for every player, so the side is found by its clock: the
    /// countdown is the clock of the side that holds no post, and the other's stands full.
    pub(crate) fn losing(&self, team: u8) -> bool {
        let clock = |team: usize| self.teams.get(team).map(|row| row[2]);
        let (own, foe) = (clock(team.into()), clock(3usize.saturating_sub(team.into())));
        if own == foe { self.losing } else { own == Some(self.countdown) }
    }

    /// The whole seconds before the side that holds every post wins, and whether the player's side is
    /// the one about to lose: Battlefront's own clock, or the timer a Battlefront II mission shows.
    /// On the spawn page the selected side can change before the next player record arrives.
    pub(crate) fn end_countdown(&self, receiver: &Receiver, team: u8) -> Option<(u32, bool)> {
        if !matches!(team, 1 | 2) { return None; }
        if let Some((timer, tick)) = receiver.mission_view.as_deref().and_then(|o| Some((o.end_timer?, o.tick))) {
            return Some((timer.due.map_or(timer.left, |due| due.saturating_sub(tick)) / 60, !timer.wins(team)));
        }
        self.countdown.is_finite().then(|| (self.countdown.floor().max(0.) as u32, self.losing(team)))
    }

    /// The centre and radius of a placed turret, in the same world space as the reticle.
    pub(crate) fn turret_bounds(&self, building: usize) -> Option<([f64; 3], f64)> {
        self.targets.turrets().iter().find(|t| t.0 == building).map(|t| (t.1, t.2))
    }

    /// The unit whose panel the reticle search asks for. That search takes a building by the ball
    /// round it, and the ball of a capital ship holds its whole hangar: in Space, where it would hide
    /// the craft on the deck, a building is named by the direct sighting alone.
    pub(crate) fn panel_hover(&self, receiver: &Receiver) -> Option<super::hud_target::Hovered> {
        self.hover_target.filter(|h| h.kind != k::TURRET || receiver.space.is_none())
    }

    pub(crate) fn controller_enemy(&self) -> Option<(super::hud_target::Hovered, [f64; 3])> {
        let enemy = self.hover_target.filter(|e| e.relation == 2. && e.health > 0.)?;
        Some((enemy, self.targets.point(enemy.key)?))
    }
    /// A 2005 weapon's loadout and the trigger it answers to, by definition.
    /// The seat of a ground hull or the turret the player holds, as the 2005 screens draw it:
    /// none on foot or while the hull's or turret's record has not come.
    pub(crate) fn ground_seat(&self, receiver: &Receiver) -> Option<GroundSeat<'_>> {
        if receiver.own.alive && receiver.own.mount_kind == k::TURRET {
            return self.turret_seat(receiver);
        }
        let lease = receiver.own.mount.filter(|_| receiver.own.alive && receiver.own.mount_kind == k::VEHICLE)?;
        let row = receiver.active().find(|row| {
            row[r::KIND] == k::VEHICLE as f64 && row[r::ID] == lease.0 as f64 && row[r::GENERATION] == lease.1 as f64
        })?;
        let class = row[r::CLASS_ID] as usize;
        let mount = self.mounts.iter().find(|m| m.kind == k::VEHICLE as f64 && m.source == class);
        let count = (row[r::SEAT_COUNT].max(0.) as usize).min(MAX_SEATS);
        let positions = mount.map_or(&[][..], |m| &m.seat_keys[..m.seat_keys.len().min(count)]);
        let mut holders = [None; MAX_SEATS];
        for other in receiver.active().filter(|o| o[r::ID] != receiver.own.id && matches!(o[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)) {
            if other[r::SEAT_PRESENT] != 0.
                && other[r::SEAT_VEHICLE_ID] == lease.0 as f64
                && other[r::SEAT_VEHICLE_GENERATION] == lease.1 as f64
            {
                if let Some(holder) = holders.get_mut(other[r::SEAT_INDEX] as usize) {
                    *holder = Some(Holder::Unit(self.feed.unit_slot(other[r::ID] as u32, other[r::GENERATION] as u32)));
                }
            }
        }
        if let Some(own) = holders.get_mut(lease.2) {
            *own = Some(Holder::Own);
        }
        let max = mount.map_or(1000., |m| m.health);
        let pilot_flight = lease.2 == 0 && receiver.own.flight.is_some();
        let boost = if pilot_flight {
            Some((receiver.own.flight_power / 100.).clamp(0., 1.))
        } else if let Some(bar) = mount.map(|m| m.energy_bar).filter(|bar| *bar > 0.) {
            // A 2005 ground hull's boost energy, which its vehicle record carries in the power field.
            Some((row[r::POWER] / bar).clamp(0., 1.))
        } else if mount.is_some_and(|m| m.has_energy) {
            Some(1.)
        } else {
            None
        };
        Some(GroundSeat {
            hull: (lease.0, lease.1),
            seat: lease.2,
            seats: count,
            health: (row[r::HEALTH] / if max > 0. { max } else { 1000. }).clamp(0., 1.),
            boost,
            flight_state: pilot_flight.then_some(receiver.own.flight).flatten(),
            flight_can_land: pilot_flight && receiver.own.flight_can_land,
            position: [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]],
            yaw: super::hulls::hull_heading(row),
            positions,
            holders,
            weapons: self.seat_weapons,
        })
    }
    /// What this frame's records say of the battle, before anything is drawn from them: who
    /// holds each vehicle, then the combat events, which ask that. Returns the command
    /// vehicles' posts lost.
    fn read_battle(&mut self, sink: &mut impl super::hud_feed::Sink, receiver: &Receiver) -> ([(u8, usize); super::hud_feed::LOST], usize) {
        let by_crew = receiver.control_family == bfe_family::GameFamily::Swbf1;
        for (slot, row) in receiver.active_slots().filter(|(_, row)| by_crew && row[r::KIND] == f64::from(k::VEHICLE)) {
            if sink.sighted(slot + 1, row[r::GENERATION]) {
                self.feed.sighted(row[r::ID] as u32, row[r::GENERATION] as u32);
            }
        }
        self.feed.follow(receiver);
        if by_crew {
            // A class without spawn points is never listed.
            self.feed.settle(receiver, |pad, class| self.posts.iter().find(|post| post.mobile.as_ref().is_some_and(|(slot, classes)| {
                pad == *slot as f64 && classes.iter().any(|c| c.spawns && c.id == class)
            })).map(|post| post.id as u16));
        }
        self.feed.frame(sink, receiver, &self.radar);
        self.feed.take_lost_posts()
    }
    /// The bodies and hulls the radar chooses its markers from. A hull goes by the team of whoever
    /// holds it, as the simulation counts it, and by its own while it stands empty.
    fn publish_units(&self, x: &mut [f64], receiver: &Receiver) {
        // The 2005 game's own maps already leave empty hulls out.
        let by_crew = receiver.control_family == bfe_family::GameFamily::Swbf1;
        let mut units = 0;
        for (slot, row) in receiver.active_slots() {
            if units == hud_model::MAX_UNITS {
                break;
            }
            let class = row[r::CLASS_ID] as usize;
            let Some(def) = self.unit_defs.get(class) else { continue };
            let kind = row[r::KIND] as u32;
            if !matches!(kind, k::SOLDIER | k::DROIDEKA | k::VEHICLE) {
                continue;
            }
            let at = hud_model::UNITS + units * U::WORDS;
            let input = &mut x[at..at + U::WORDS];
            input.copy_from_slice(def);
            input[U::ID] = (slot + 1) as f64;
            input[U::GENERATION] = row[r::GENERATION];
            input[U::X..U::X + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            input[U::VISUAL_X] = row[r::POSITION];
            input[U::VISUAL_Z] = row[r::POSITION + 2];
            input[U::YAW] = row[r::YAW];
            input[U::TEAM] = row[r::TEAM];
            input[U::ALIVE] = (row[r::DEAD] == 0. && row[r::HEALTH] > 0.) as u8 as f64;
            input[U::DEAD] = row[r::DEAD];
            input[U::HAS_POSITION] = 1.;
            input[U::SEATED] = if by_crew && row[r::ID] != receiver.own.id { f64::from(self.feed.seated(slot)) } else { row[r::SEAT_PRESENT] };
            if by_crew && kind == k::VEHICLE {
                let holder = self.feed.holder(row[r::ID] as u32, row[r::GENERATION] as u32);
                let (team, vacant) = holder.map_or((row[r::TEAM], true), |(team, vacant)| (f64::from(team), vacant));
                // Zero keeps the unit's own team. Each change of crew gets a new nonzero value.
                let changes = self.feed.changes(row[r::ID] as u32, row[r::GENERATION] as u32);
                (input[U::TEAM], input[U::VACANT], input[U::TEAM_BY_CREW]) = (team, f64::from(vacant), 1. + f64::from(changes));
            }
            if kind == k::SOLDIER
                && self.radar.relation(receiver.own.team, row[r::TEAM] as usize) < 0.
                && receiver.swbf2_stealthed((row[r::ID] as u32, row[r::GENERATION] as u32))
            {
                input[U::REMOVED] = 1.;
            }
            units += 1;
        }
        x[H::UNITS] = units as f64;
    }
    /// Collects mounted seat weapons (ground hull or turret) by trigger channel.
    fn collect_seat_weapons(&mut self, receiver: &Receiver, weapons: impl IntoIterator<Item = bfe_sim::gen::Weapon>) {
        self.seat_weapons = [None; 2];
        // A turret's gunner holds its weapon as a hull's seat holds the seat's.
        if !(receiver.own.mount.is_some() && matches!(receiver.own.mount_kind, k::VEHICLE | k::TURRET)) {
            return;
        }
        for weapon in weapons {
            let def_id = weapon.def.0 as usize;
            if def_id <= self.infantry_weapons {
                continue;
            }
            let Some(def) = self.weapons.get(def_id - 1) else {
                continue;
            };
            if def.channel >= 2 {
                continue;
            }
            let slot = &mut self.seat_weapons[def.channel];
            if slot.is_some() {
                continue;
            }
            *slot = Some(SeatWeapon {
                definition: weapon.def.0,
                clip: weapon.clip,
                reserve: weapon.reserve,
                bottomless: weapon.bottomless,
                heats: def.row[W::HEAT_PER_SHOT] > 0.,
                heat: weapon.heat,
                overheated: weapon.overheated,
                wait: weapon.wait,
                shot_delay: def.row[W::SHOT_DELAY],
                reload_left: weapon.reload_left,
                reload_time: def.row[W::RELOAD_TIME],
                charging: weapon.charging,
                charge: bfe_sim::units::infantry::screen::charge_fraction(
                    weapon.charging,
                    weapon.held,
                    weapon.limit,
                    def.row[W::MAX_PRESSED],
                ).map_or(weapon.charge, f64::from),
            });
        }
    }
    /// A manned turret as the 2005 screens draw its seat: the turret's weapon (its reticle,
    /// heat and refire), the turret's own health over its MaxHealth by its HealthTexture's
    /// gauge, and the small map turned to the aim. A turret has one seat and no seating chart.
    fn turret_seat(&self, receiver: &Receiver) -> Option<GroundSeat<'_>> {
        let lease = receiver.own.mount?;
        let row = receiver.active().find(|row| {
            row[r::KIND] == k::TURRET as f64 && row[r::ID] == lease.0 as f64 && row[r::GENERATION] == lease.1 as f64
        })?;
        // A turret record names its building; one that names none matches no building.
        let building = row[r::BUILDING];
        let building = if building.is_finite() && building >= 0. { building as usize } else { usize::MAX };
        let max = self.mounts.iter().find(|m| m.kind == k::TURRET as f64 && m.source == building).map_or(1000., |m| m.health);
        let position = self.targets.turrets().iter().find(|t| t.0 == building).map_or(receiver.own.position, |t| t.1);
        Some(GroundSeat {
            hull: (lease.0, lease.1),
            seat: 0,
            seats: 0,
            health: if row[r::HEALTH].is_finite() { (row[r::HEALTH] / if max > 0. { max } else { 1000. }).clamp(0., 1.) } else { 0. },
            boost: None,
            flight_state: None,
            flight_can_land: false,
            position,
            yaw: self.gunner_yaw.unwrap_or(receiver.own.yaw),
            positions: &[],
            holders: [None; MAX_SEATS],
            weapons: self.seat_weapons,
        })
    }
    /// The vehicle hull or turret in reach of the on-foot player's use key, from
    /// the last applied correction (used when no local simulation world supplies it).
    pub(crate) fn enterable_mount(&self) -> Option<bfe_sim::units::infantry::screen::EnterableMount> {
        self.enterable_mount
    }
    /// What a 2005 weapon is called and drawn as on the battle screens, by definition.
    pub(crate) fn seat_loadout(&self, definition: u32) -> Option<super::mission::Loadout> {
        self.weapon_loadout(definition).map(|(loadout, _)| loadout)
    }
    pub(crate) fn weapon_loadout(&self, definition: u32) -> Option<(super::mission::Loadout, usize)> {
        let at = (definition as usize).checked_sub(1)?;
        Some((*self.loadouts.get(at)?, self.weapons.get(at)?.channel))
    }
    pub(crate) fn weapon_channel(&self, definition: u32) -> Option<usize> {
        let at = (definition as usize).checked_sub(1)?;
        Some(self.weapons.get(at)?.channel)
    }
    /// The radar texture and scale admitted with this class.
    pub(crate) fn map_icon(&self, class: usize) -> (&str, f32) {
        let Some(icon) = self.map_icons.get(class) else { return ("", 1.) };
        let scale = self.unit_defs[class][U::SCALE] as f32;
        (icon, if scale.is_finite() && scale > 0. { scale } else { 1. })
    }

    #[cfg(test)]
    pub(crate) fn empty_for_test() -> Self {
        heading_tests::empty_hud()
    }

    #[cfg(test)]
    pub(crate) fn set_test_aimed(&mut self, aimed: [Option<super::hud_target::Aimed>; 2]) {
        self.aimed = aimed;
    }

    #[cfg(test)]
    pub(crate) fn test_reticle(&self, index: usize) -> Option<super::hud_target::Reticle> {
        self.reticles.get(index).copied()
    }

    #[cfg(test)]
    pub(crate) fn test_infantry_weapons(&self) -> usize {
        self.infantry_weapons
    }

    #[cfg(test)]
    pub(crate) fn set_test_radar(&mut self, radar: super::radar::Teams) {
        self.radar = radar;
    }

    #[cfg(test)]
    pub(crate) fn set_test_buildings(&mut self, buildings: Vec<(f64, u32)>, classes: Vec<(String, u8)>) {
        self.buildings = buildings;
        self.building_classes = classes;
    }

    #[cfg(test)]
    pub(crate) fn set_test_max_health(&mut self, max_health: Vec<f64>) {
        self.max_health = max_health;
    }

    #[cfg(test)]
    pub(crate) fn set_test_reticle_ray(&mut self, ray: Option<[f64; 3]>) {
        self.reticle_ray = ray;
    }

    #[cfg(test)]
    pub(crate) fn set_map_icon_for_test(&mut self, class: usize, icon: &str, scale: f64) {
        if self.map_icons.len() <= class {
            self.map_icons.resize(class + 1, String::new());
        }
        if self.unit_defs.len() <= class {
            self.unit_defs.resize(class + 1, [0.; U::WORDS]);
        }
        self.map_icons[class] = icon.to_owned();
        self.unit_defs[class][U::SCALE] = scale;
    }

    /// A droideka of `team`, a friend with half its shield left, both aimed at and marked.
    #[cfg(test)]
    pub(crate) fn set_shielded_ally_for_test(&mut self, team: u8) {
        self.shield_max = vec![3000.];
        let target = Hovered { key: (31, 2), kind: k::DROIDEKA, source: 0, team, health: 550., relation: 1., shield: Some(1500.) };
        self.hover_target = Some(target);
        self.marked = Some(super::hud_target::Marked { target, point: [0.; 3], radius: 1., max_health: Some(600.) });
    }

    /// A class's CollisionRootScale as the reticle's targets take it (1 for one it does not know).
    pub(crate) fn class_scale(&self, class: usize) -> f64 {
        self.targets.class(class).scale
    }
    /// The displayed post and the team currently changing its ownership.
    pub(crate) fn map_posts(&self) -> impl Iterator<Item = (&HudPostMeta, Option<u8>)> {
        self.post_meta.iter().zip(self.posts.iter().map(Post::map_attacker))
    }

    /// Placed map posts followed by command vehicles in pad order. A pad
    /// stays in the HUD even while its vehicle is awaiting a respawn.
    pub(crate) fn ground_posts(&self) -> (&[HudPostMeta], &[HudPostMeta]) {
        self.post_meta.split_at(self.posts.partition_point(|post| post.mobile.is_none()))
    }
    /// The roster slot of the player whose unit this is, as the unit summaries say.
    pub(crate) fn player_slot(&self, id: u32, generation: u32) -> Option<usize> {
        self.feed_unit_slot(id, generation)
    }
    pub(super) fn feed_unit_slot(&self, id: u32, generation: u32) -> Option<usize> {
        self.feed.unit_slot(id, generation)
    }

    /// A class's health, by registry id.
    pub(crate) fn class_health(&self, class: usize) -> f64 {
        self.max_health.get(class).copied().unwrap_or(300.)
    }
    pub(crate) fn class_shield(&self, class: usize) -> f64 {
        self.shield_max.get(class).copied().unwrap_or(0.)
    }
    /// How a team looks to the viewer's: 0 neutral, 1 friendly, 2 enemy, 3
    /// locals (radarRelation).
    /// A post's capture as the world summary last gave it, by name: owner,
    /// the team it is turning toward, capture and neutralize progress, and
    /// each team standing in it with its head count.
    pub fn post_capture(&self, name: &str) -> Option<(f64, f64, f64, f64, &[[f64; PC::WORDS]])> {
        let id = self.post_meta.iter().find(|post| post.name == name)?.id;
        let post = self.posts.iter().find(|post| post.id == id)?;
        Some((post.row[P::TEAM], post.row[P::TOWARD], post.row[P::PROGRESS], post.row[P::NEUTRALIZE], &post.counts[..post.count]))
    }
    /// The capture icon for a soldier of `team` standing at `at` (drawCapture): of the post whose
    /// capture region holds him (the last one listed, as the HUD's own pass picks it) while his team
    /// does not hold it, the share of the icon drawn grey from its top, the team whose colour fills
    /// the rest (0: grey) and, while another team also stands in a neutral post, that team.
    pub fn capture_gauge(&self, team: u8, at: [f64; 3]) -> Option<(f64, u8, Option<u8>)> {
        let post = self.posts.iter().rev().find(|post| post.holds(at))?;
        let owner = post.row[P::TEAM];
        if owner == f64::from(team) {
            return None;
        }
        if owner != 0. {
            return Some((post.row[P::NEUTRALIZE].clamp(0., 1.), owner as u8, None));
        }
        let toward = post.row[P::TOWARD];
        let contested = (post.row[P::CONTESTED] != 0.)
            .then(|| post.counts[..post.count].iter().find(|c| c[PC::TEAM] != toward && c[PC::COUNT] > 0.))
            .flatten()
            .map(|c| c[PC::TEAM] as u8);
        Some(((1. - post.row[P::PROGRESS]).clamp(0., 1.), toward as u8, contested))
    }
    /// The post a soldier of `team` at `at`, looking along yaw and pitch, may change unit at (the 2005
    /// game's rule, `bfe_sim::battle::rules::post_change`): its capture region holds him, his team holds
    /// it, and he faces its centre. Its name.
    pub fn change_unit_post(&self, team: u8, at: [f64; 3], yaw: f64, pitch: f64) -> Option<&str> {
        let look = three::Vector3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
        let here = three::Vector3::new(at[0], at[1], at[2]);
        let own = |post: &&Post| post.mobile.is_none() && post.row[P::TEAM] == f64::from(team) && post.row[P::ACTIVE] != 0.;
        let facing = |post: &Post, near: bool| {
            let meta = self.post_meta.iter().find(|meta| meta.id == post.id)?;
            let [x, y, z] = meta.position;
            let centre = three::Vector3::new(x, y, z);
            // Both passes require a post the team can spawn at (matching `post_change::spawns_at`).
            let inside = meta.spawnable && if near { here.distance_to(&centre) < meta.switch_radius } else { post.holds(at) };
            (inside && bfe_sim::battle::rules::post_change::facing(&here, &look, &centre)).then_some(meta.name.as_str())
        };
        self.posts.iter().filter(own).find_map(|post| facing(post, false))
            .or_else(|| self.posts.iter().filter(own).find_map(|post| facing(post, true)))
    }
    /// For the bench: the nearest post `team` holds (not a mobile one), its centre and whether its
    /// capture region holds `at`.
    pub(crate) fn nearest_own_post(&self, team: u8, at: [f64; 3]) -> Option<(&str, [f64; 3], bool)> {
        self.posts
            .iter()
            .filter(|post| post.mobile.is_none() && post.row[P::TEAM] == f64::from(team) && post.row[P::ACTIVE] != 0.)
            .filter_map(|post| self.post_meta.iter().find(|meta| meta.id == post.id).map(|meta| (post, meta)))
            .min_by(|a, b| {
                let d = |p: [f64; 3]| (p[0] - at[0]).powi(2) + (p[2] - at[2]).powi(2);
                d(a.1.position).total_cmp(&d(b.1.position))
            })
            .map(|(post, meta)| (meta.name.as_str(), meta.position, post.holds(at)))
    }
    /// Every post as its last summary gave it, for the bench's telemetry:
    /// name, owner, active, the team it turns toward, capture and neutralize
    /// progress, and [team, head count] for each team standing in it.
    pub fn bench_posts(&self) -> serde_json::Value {
        serde_json::Value::Array(self.posts.iter().map(|post| {
            let name = self.post_meta.iter().find(|meta| meta.id == post.id).map_or("", |meta| meta.name.as_str());
            let counts: Vec<[f64; 2]> = post.counts[..post.count].iter().map(|c| [c[PC::TEAM], c[PC::COUNT]]).collect();
            serde_json::json!([name, post.row[P::TEAM], post.row[P::ACTIVE], post.row[P::TOWARD], post.row[P::PROGRESS], post.row[P::NEUTRALIZE], counts])
        }).collect())
    }
    pub fn team_count_words() -> (usize, usize) {
        (PC::TEAM, PC::COUNT)
    }
    pub(super) fn damage_relation(&self, attacker: i32, target: i32) -> f64 {
        self.radar.relation(attacker as u8, target as usize)
    }
    pub(crate) fn team_relation(&self, viewer: u8, team: usize) -> f64 {
        self.radar.relation(viewer, team)
    }
    pub(crate) fn color_relation(&self, viewer: u8, team: usize) -> f64 {
        self.radar.color_relation(viewer, team)
    }
    pub fn team_look(&self, viewer: u8, team: usize) -> usize {
        self.radar.color_relation(viewer, team) as usize
    }
    /// The 2004 change-unit prompt (an addition to 2004 battles) names the player's own Use key.
    pub fn set_use_key(&mut self, bridge: &mut Bridge, key: &str) {
        // An unbound Use key keeps the prompt it has; the text is built only when the key changes.
        if key.is_empty() || self.use_key == key {
            return;
        }
        self.use_key.clear();
        self.use_key.push_str(key);
        bridge.hud_model.input[H::POST_CHANGE_TEXT] = bridge.hud_model_text(&format!("{key} TO CHANGE UNIT"), false) as f64;
    }

    // BattleHud.promptLine uses the first physical key of the flight binding.
    // This cold update follows settings changes; no text is built per frame.
    pub fn set_flight_key(&mut self, bridge: &mut Bridge, key: &str) {
        if self.flight_key == key {
            return;
        }
        self.flight_key.clear();
        self.flight_key.push_str(key);
        let takeoff = self
            .strings
            .get("game.tooltips.flyertakeoff")
            .map_or("TO TAKE OFF", String::as_str);
        for (index, hint) in [takeoff, "TO LAND"].iter().enumerate() {
            let text = if key.is_empty() {
                (*hint).to_string()
            } else {
                format!("{key} {hint}")
            };
            bridge.hud_model.input[H::PROMPT_TEXTS + index] =
                bridge.hud_model_text(&text, false) as f64;
        }
    }
    /// Draws the Enhanced reticle pictures for the current screen size (at load and after
    /// a resize). A failure keeps the authored textures; it never stops the battle.
    pub fn draw_reticles(&mut self, bridge: &mut Bridge, renderer: &mut crate::resources::Resources) {
        let size = self.size;
        if let Some(sharp) = self.sharp.as_mut() {
            if let Err(e) = sharp.draw(bridge, renderer, size) {
                eprintln!("reticle vectors: kept the authored textures ({e})");
                sharp.forget();
            }
        }
    }
    pub(crate) fn enhanced_reticle(&self) -> bool { self.enhanced_reticle }

    /// The reticleEffects setting: Enhanced unless it says "classic".
    pub fn set_reticle_enhanced(&mut self, enhanced: bool) {
        self.enhanced_reticle = enhanced;
        if let Some(r) = self.sharp.as_mut() {
            r.enhanced = enhanced;
        }
    }
    pub fn set_size(&mut self, size: [i32; 2]) {
        self.size = size;
    }
    /// Tickets and bleed of both teams, whether the battle is over and its loser (0 none).
    pub fn audio_facts(&self)->([f64;4],bool,u8){([self.teams[1][0],self.teams[2][0],self.teams[1][1],self.teams[2][1]],self.over,self.loser)}
    // Hud.update contributes gameplay observations once per displayed frame.
    // Health notifications wake the existing faders; summary records supply
    // tickets and objective facts without an authoritative client world.
    // Geometry and glyph emission remain in the native HudModel owner.
    /// Whether the player's squad orders show in the feed (see `Feed::squads`).
    pub fn show_squad_orders(&mut self, on: bool) {
        self.feed.squads = on;
    }

    /// The killFeed setting: whether only the local player's kills and deaths show in the feed.
    pub fn set_own_kills_only(&mut self, on: bool) {
        self.feed.own_kills_only = on;
    }

    pub fn frame(&mut self, bridge: &mut Bridge, receiver: &Receiver, prediction: &Replay, dt: f64) {
        // Reset before this frame's events, so a new life, remote or hull starts
        // with its own health baseline. Changing seats on the same hull keeps it.
        let subject = HealthSubject {
            soldier: (receiver.own.id as u32, receiver.own.generation as u32),
            remote: receiver.own.remote.map(|(id, generation, _)| (id, generation)),
            mount: receiver.own.mount.map(|(id, generation, _)| (receiver.own.mount_kind, id, generation)),
        };
        if self.health_subject != Some(subject) {
            self.health_subject = Some(subject);
            bridge.hud_model_observe(C::WAKE, 0., 0., 0., 0.);
        }
        // Received combat facts raise their HUD events first, as the client
        // applies its packets before the frame's own HUD update.
        let (lost, count) = self.read_battle(&mut bridge.hud_model, receiver);
        // A command vehicle lost is announced from the hulls this client
        // shows, as its post's loss is (announceLost): the
        // server's post summaries carry only the placed posts.
        for &(team, class) in &lost[..count] {
            let name = self.team_names.get(team as usize).map_or("", String::as_str);
            let template = self.strings.get("game.infomsg.lost").or_else(|| self.strings.get(super::post_names::template_2005("game.infomsg.lost"))).map(String::as_str);
            let line = super::hud_feed::fill(template, &[name, self.feed.post_label(class)]);
            self.feed.message(&mut bridge.hud_model, &line, self.radar.color_relation(receiver.own.team, team as usize));
        }
        // Only summaries delivered since the previous frame are decoded.
        // Equal network baselines do not rebuild an object graph or text.
        for field in receiver.publications.iter() {
            if field.row[r::KIND] == k::SUMMARY as f64 && field.row[r::SCHEMA] == 1. {
                let bytes = &field.bytes[..field.length];
                if let Some(&count) = bytes.first() {
                    let mut at = 1;
                    for _ in 0..count.min(7) {
                        let Some(row) = bytes.get(at..at + 33) else {
                            break;
                        };
                        let team = row[0] as usize;
                        if team < 8 {
                            for k in 0..4 {
                                self.teams[team][k] = f64::from_le_bytes(row[1 + k * 8..9 + k * 8].try_into().unwrap());
                            }
                        }
                        at += 33;
                    }
                }
            }
        }
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::SUMMARY as f64 {
                continue;
            }
            let bytes = &field.bytes[..field.length];
            if field.row[r::SCHEMA] == 1. {
                let mut at = 1 + bytes.first().copied().unwrap_or(0) as usize * 33;
                if let Some(flags) = bytes.get(at..at + BATTLE_FLAGS_BYTES) {
                    let [over, game_over, finished, losing, loser] =
                        <[u8; BATTLE_FLAGS_BYTES]>::try_from(flags).unwrap();
                    if (self.over, self.game_over, self.finished)
                        != (over != 0, game_over != 0, finished != 0)
                    {
                        let elapsed = bytes.get(at + BATTLE_FLAGS_BYTES..at + BATTLE_FLAGS_BYTES + BATTLE_TIME_BYTES).map_or(f64::NAN, |v| {
                            f64::from_le_bytes(v.try_into().unwrap())
                        });
                        eprintln!("battle end: over={} game_over={} finished={} loser={} tickets={},{} elapsed={elapsed:.3}",
                            over != 0, game_over != 0, finished != 0, loser,
                            self.teams[1][0], self.teams[2][0]);
                    }
                    // These are distinct authoritative phases (battle.js
                    // update): tickets exhausted, scores stopped, board ready.
                    self.over = over != 0;
                    self.game_over = game_over != 0;
                    self.finished = finished != 0;
                    self.loser = loser;
                    self.losing = losing != 0;
                    at += BATTLE_FLAGS_BYTES + BATTLE_TIME_BYTES;
                    if let Some(&present) = bytes.get(at) {
                        at += 1 + if present != 0 { 8 } else { 0 };
                        if let Some(&present) = bytes.get(at) {
                            at += 1;
                            let previous = self.countdown.floor();
                            self.countdown = if present == 0 {
                                f64::NAN
                            } else {
                                bytes
                                    .get(at..at + 8)
                                    .map_or(f64::NAN, |v| f64::from_le_bytes(v.try_into().unwrap()))
                            };
                            if self.countdown.is_finite()
                                && previous != self.countdown.floor()
                                && std::env::var_os("BFE_MENU_INPUT_TRACE").is_some()
                            {
                                eprintln!("battle countdown: seconds={} losing={}",
                                    self.countdown.floor().max(0.), self.losing(receiver.own.team));
                            }
                        }
                    }
                }
            } else if field.row[r::SCHEMA] == 2. && bytes.len() >= 23 {
                let id = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
                if let Some(post) = self.posts.iter_mut().find(|p| p.id == id) {
                    // A post that changed hands or was destroyed is announced
                    // in the colour its team has for the player, before the
                    // new state is taken, as applyWorldSummary does.
                    let (team, active) = (bytes[2], bytes[21] != 0);
                    if let Some((key, by)) = super::hud_feed::post_change(post.seen.replace((team, active)), team, active, post.building) {
                        let name = self.team_names.get(by as usize).map_or("", String::as_str);
                        let template = self.strings.get(key).or_else(|| self.strings.get(super::post_names::template_2005(key))).map(String::as_str);
                        let line = super::hud_feed::fill(template, &[name, &post.label]);
                        self.feed.message(&mut bridge.hud_model, &line, self.radar.color_relation(receiver.own.team, by as usize));
                        let sequence = self.post_changes.last().map_or(0, |c| c.sequence.wrapping_add(1));
                        if self.post_changes.len() == POST_CHANGES_KEPT {
                            self.post_changes.remove(0);
                        }
                        self.post_changes.push(PostChange {
                            sequence,
                            tick: field.row[r::TICK].max(0.) as u32,
                            team: by,
                            captured: key == "game.infomsg.captured",
                            post: post.label.clone(),
                        });
                    }
                    post.row[P::TEAM] = bytes[2] as f64;
                    post.row[P::TOWARD] = bytes[3] as f64;
                    post.row[P::PROGRESS] = f64::from_le_bytes(bytes[4..12].try_into().unwrap());
                    post.row[P::NEUTRALIZE] = f64::from_le_bytes(bytes[12..20].try_into().unwrap());
                    post.row[P::CONTESTED] = bytes[20] as f64;
                    post.row[P::ACTIVE] = bytes[21] as f64;
                    post.count = (bytes[22] as usize).min(8).min(bytes.len().saturating_sub(23) / 3);
                    for i in 0..post.count {
                        post.counts[i][PC::TEAM] = bytes[23 + i * 3] as f64;
                        post.counts[i][PC::COUNT] =
                            u16::from_le_bytes([bytes[24 + i * 3], bytes[25 + i * 3]]) as f64;
                    }
                }
            } else if field.row[r::SCHEMA] == 3. {
                self.own_summary.read(bytes);
            }
        }
        for (i, post) in self.posts.iter_mut().enumerate() {
            if let Some((slot, classes)) = &post.mobile {
                let hull = receiver.active().find(|row| row[r::KIND] == k::VEHICLE as f64
                    && row[r::SLOT] == *slot as f64 && row[r::HEALTH] > 0. && row[r::STATE] != 6.
                    && classes.iter().any(|c| c.id == row[r::CLASS_ID] as usize));
                post.row[P::ACTIVE] = hull.is_some() as u8 as f64;
                if let Some(hull) = hull {
                    post.row[P::TEAM] = self.feed.holder(hull[r::ID] as u32, hull[r::GENERATION] as u32).map_or(hull[r::TEAM], |(team, _)| f64::from(team));
                    post.row[P::X] = hull[r::POSITION];
                    post.row[P::Z] = hull[r::POSITION + 2];
                    let label = &classes.iter().find(|c| c.id == hull[r::CLASS_ID] as usize).unwrap().label;
                    if post.label != *label {
                        post.label.clone_from(label);
                        post.map.clone_from(label);
                        post.row[P::LABEL] = bridge.hud_model_text(label, true) as f64;
                    }
                    if let Some(meta) = self.post_meta.get_mut(i) {
                        meta.position.copy_from_slice(&hull[r::POSITION..r::POSITION + 3]);
                        if meta.display_name != *label { meta.display_name.clone_from(label); }
                    }
                }
            }
            if let Some(meta) = self.post_meta.get_mut(i) {
                meta.team = post.row[P::TEAM] as u8;
                meta.active = post.row[P::ACTIVE] != 0.;
            }
        }
        // Wire health is in authored damage units. HudModel's fill and blink
        // rules consume fractions of the current life's maximum.
        // A mounted hull has its own class and damage scale, independent of
        // the occupant's infantry maximum and its separately displayed bar.
        // A piloted recon droid shows its own health on the top bar.
        let remote_hud = receiver
            .own
            .remote
            .and_then(|(_, _, rdef)| self.remotes.iter().find(|r| r.def_id == rdef));
        self.recon = prediction.recon.map(|view| ReconHud {
            remote: view.remote,
            position: [view.position[0] as f32, view.position[2] as f32],
            yaw: view.aim[0] as f32,
            health: receiver.own.remote_health as f32,
            max_health: remote_hud.map_or(40., |d| d.health) as f32,
            weapons: [None; 2],
        });
        let health = if let Some(rem) = remote_hud {
            receiver.own.remote_health / rem.health
        } else {
            receiver.own.health / self.unit_max_health(receiver, subject.soldier, receiver.own.class)
        };
        // presentBattle gives the HUD the local Character's
        // score every frame, and BattleHud.stats does nothing with numbers
        // it already has; so only a changed score is passed on, and the
        // popup shows when one number moves.
        let score = super::hud_feed::score(&receiver.roster);
        if self.score != Some(score) {
            self.score = Some(score);
            self.feed.raise(&mut bridge.hud_model, "stats", C::STATS, score);
        }
        // setPlayer runs every frame: HudModel compares against the health
        // it last showed, which a wake has just forgotten.
        bridge.hud_model_observe(C::HEALTH, health, 0., 0., 0.);
        let mount = receiver.own.mount.and_then(|lease| receiver.active().find(|row|
            row[r::ID] == lease.0 as f64 && row[r::GENERATION] == lease.1 as f64
                && row[r::KIND] == receiver.own.mount_kind as f64));
        let mounted = mount.and_then(|row| {
            let source = row[if row[r::KIND] == k::TURRET as f64 { r::BUILDING } else { r::CLASS_ID }] as usize;
            self.mounts.iter().find(|m| m.kind == row[r::KIND] && m.source == source)
        });
        let hull_fill = mount.map_or(0., |row| row[r::HEALTH] / mounted.map_or(1000., |m| m.health));
        bridge.hud_model_observe(C::HULL, mount.is_some() as u8 as f64, hull_fill, 0., 0.);
        // The second bar on foot and alive (PlayerCombat.updateHud): a
        // repair weapon's locked target, its health over its maximum, red at
        // half or less; else a droideka's shield over its MaxShield, red at
        // a quarter or less; else a jetpack's fuel as the client predicts it,
        // red at or under the class's border and pulsing while he is still
        // jetting on it.
        let on_foot = receiver.own.alive && receiver.own.mount.is_none();
        let repair = on_foot.then(|| self.repair_bar(receiver)).flatten();
        let shield = receiver.own.shield.filter(|_| on_foot && receiver.own.walker).map(|value| {
            let max = self.class_shield(receiver.own.class);
            let fill = if max > 0. { value / max } else { 0. };
            (self.shield_icon as f64, fill, if fill <= 0.25 { 1. } else { 0. })
        });
        let jet = prediction.body.as_ref().filter(|body| on_foot && body.jet.recharge > 0.).map(|body| {
            let jetting = body.air == Some(bfe_sim::gen::Air::Jet);
            (A::HUD_JETPACK_ICON as f64, body.fuel, second_look(body.fuel <= body.jet.min_border, jetting))
        });
        let second = repair.or(shield).or(jet);
        if let Some((_, fill, _)) = second {
            bridge.hud_model_observe(C::SECOND, 1., fill, 0., 0.);
        }
        let x = &mut bridge.hud_model.input;
        x[H::SECOND_ICON] = second.map_or(0., |bar| bar.0);
        x[H::SECOND_FILL] = second.map_or(0., |bar| bar.1.clamp(0., 1.));
        x[H::SECOND_LOOK] = second.map_or(0., |bar| bar.2);
        x[H::DT] = dt;
        x[H::HEIGHT] = (768. + (self.size[1] as f64 / self.size[0].max(1) as f64 - 0.75) * 768.).floor();
        x[H::DEAD] = (!receiver.own.alive) as u8 as f64;
        x[H::PLAYER] = receiver.own.alive as u8 as f64;
        x[H::HEALTH] = health;
        x[H::HEALTH_ICON] = remote_hud
            .filter(|r| r.icon != 0)
            .map_or(A::HUD_HEALTH as f64, |r| r.icon as f64);
        x[H::HULL_ICON] = mounted.map_or(if mount.is_some() { A::HUD_VEHICLEHEALTH as f64 } else { 0. }, |m| m.icon as f64);
        x[H::SEAT_NAME] = mounted.and_then(|m| receiver.own.mount.and_then(|lease| m.seats.get(lease.2))).copied().unwrap_or(0) as f64;
        x[H::HULL_FILL] = hull_fill;
        x[H::SEATS..H::SEATS + SEAT_PIPS].copy_from_slice(&seat_pips(&self.feed, receiver, mount));
        x[H::BATTLE] = 1.;
        let life = receiver.own.alive.then_some((receiver.own.id, receiver.own.generation));
        let server_protected = life
            .filter(|&cur| {
                self.own_summary.valid
                    && (f64::from(self.own_summary.unit_id), f64::from(self.own_summary.generation)) == cur
            })
            .map(|_| self.own_summary.spawn_protected);
        x[H::SPAWN_PROTECTION] = self.spawn_countdown.left(
            receiver.spawn_protection,
            life,
            receiver.own.tick,
            receiver.opening_spawn,
            server_protected,
        );
        x[H::COUNTDOWN] = self.countdown;x[H::LOSING]=self.losing(receiver.own.team) as u8 as f64;x[H::GAME_OVER]=self.game_over as u8 as f64;
        // The 2004 game starts its end display (the VICTORY or DEFEAT picture), the end music and
        // the seven-second end sequence together, at game over (two seconds after the battle is
        // decided): the banner showed from the decision, two seconds ahead of its music. It stays
        // until the board takes over (finished).
        let defeat = self.loser == receiver.own.team;
        let shown = self.game_over && !self.finished;
        bridge.hud_model_observe(
            C::BANNER,
            if shown { self.end_labels[defeat as usize] as f64 } else { 0. },
            // HudModel color IDs differ from the signed team relation:
            // enemy is 2 (red), friendly is 1 (green).
            if defeat { 2. } else { 1. },
            // The picture, drawn instead of the words where there is one.
            if shown { f64::from(self.end_picture) } else { 0. },
            0.,
        );
        let x = &mut bridge.hud_model.input;
        x[H::CAPTURE_POST] = -1.;
        x[H::FOV] = 60.;
        x[H::ASPECT] = self.size[0] as f64 / self.size[1] as f64;
        // The minimap's player is the body as this frame draws it (between
        // its ticks, turned by the newest mouse motion), as the camera is.
        let position = if receiver.own.remote.is_some() {
            prediction.recon.map_or(receiver.own.remote_position, |d| d.position)
        } else {
            prediction.displayed.as_ref().map_or_else(
                || prediction.walker.map(|walker| walker.position).or_else(|| prediction.fleet.shown_position()).unwrap_or(receiver.own.position),
                |b| b.position,
            )
        };
        x[H::PLAYER_X] = position[0];x[H::PLAYER_Z] = position[2];
        x[H::PLAYER_YAW] = prediction.recon.map_or_else(
            || heading(&receiver.own, prediction.fleet.identity.is_some(), prediction.view[0]),
            |d| d.aim[0],
        );
        x[H::PLAYER_TEAM] = receiver.own.team as f64;
        self.radar.publish(x, receiver, &self.teams);
        // Radar sensors originate at the controlled body or mounted hull.
        // The viewer identity remains the soldier even while driving.
        x[H::HAS_VIEWER] = receiver.own.alive as u8 as f64;
        x[H::HAS_CONTROL] = receiver.own.alive as u8 as f64;
        let controlled = mount.or_else(|| receiver.active().find(|row| row[r::ID] == receiver.own.id && row[r::GENERATION] == receiver.own.generation
            && matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)));
        x[H::CONTROLLABLE] = controlled.and_then(|row| receiver.active_slots().find(|(_, candidate)| candidate[r::KIND] == row[r::KIND] && candidate[r::ID] == row[r::ID] && candidate[r::GENERATION] == row[r::GENERATION])).map_or(0., |(slot, _)| (slot + 1) as f64);
        x[H::CONTROL_X..H::CONTROL_Z + 1].copy_from_slice(&position);
        x[H::CONTROL_SCAN] = controlled.and_then(|row| self.unit_defs.get(row[r::CLASS_ID] as usize)).map_or(0., |row| row[U::SCAN]);
        if let Some(map)=self.map{x[H::MAP]=1.;x[H::MAP_X..H::MAP_X+5].copy_from_slice(&map);}
        let relation=|team:f64| self.radar.color_relation(receiver.own.team, team as usize);
        x[H::POSTS]=self.posts.len()as f64;for(index,post)in self.posts.iter_mut().enumerate(){post.row[P::RELATION]=relation(post.row[P::TEAM]);post.row[P::TOWARD_RELATION]=relation(post.row[P::TOWARD]);post.row[P::COUNTS]=(hud_model::POST_COUNTS+index*hud_model::MAX_TEAMS*PC::WORDS)as f64;post.row[P::COUNTS_LENGTH]=post.count as f64;let at=hud_model::POSTS+index*P::WORDS;x[at..at+P::WORDS].copy_from_slice(&post.row);for i in 0..post.count{post.counts[i][PC::RELATION]=relation(post.counts[i][PC::TEAM]);let at=post.row[P::COUNTS]as usize+i*PC::WORDS;x[at..at+PC::WORDS].copy_from_slice(&post.counts[i]);}if receiver.own.mount.is_none()&&post.holds(receiver.own.position){x[H::CAPTURE_POST]=index as f64;}}
        // Radar consumes qualified raw unit facts in a bounded generated bank.
        // Relation and map metadata are prerequisites, not already drawn icons.
        // HudModel decides visibility, scanning, blink clocks and final quads;
        // no DOM or native overlay independently draws a second battle HUD.
        self.publish_units(x, receiver);
        let team = receiver.own.team as usize;
        let own = self.teams.get(team).copied().unwrap_or_default();
        let foe = self
            .teams
            .get(if team == 1 { 2 } else { 1 })
            .copied()
            .unwrap_or_default();
        x[H::OWN] = own[0];
        x[H::OWN_START] = own[1];
        x[H::OWN_BLEED] = own[3];
        x[H::FOE] = foe[0];
        x[H::FOE_START] = foe[1];
        x[H::FOE_BLEED] = foe[3];
        x[hud_model::WEAPONS..hud_model::WEAPONS + W::WORDS * 4].fill(0.);
        // The predicted arsenal is a borrowed generated result. HUD input
        // carries state facts; HudModel decides priority, fades and reticles.
        self.aimed = [None; 2];
        self.locks = [None; 2];
        self.seat_weapons = [None; 2];
        let mut any = false;
        self.scope = 0;
        self.scope_weapon = None;
        self.zoom_first_person = false;
        if let Some(rem) = remote_hud {
            for (slot, w_idx) in rem.weapons.iter().enumerate() {
                let Some(idx) = *w_idx else { continue };
                let Some(def) = self.weapons.get(idx) else {
                    continue;
                };
                if slot == 0 {
                    self.scope = def.scope;
                    self.scope_weapon = Some(idx);
                    self.zoom_first_person = def.zoom_first_person;
                }
                let mut row = def.row;
                let bottomless = row[W::ROUNDS_PER_CLIP] <= 0.;
                row[W::BOTTOMLESS] = bottomless as u8 as f64;
                if let Some((n, flags, _)) = receiver.own.remote_weapons[slot] {
                    let clip = n[1];
                    let reserve = n[2];
                    row[W::CHARGING] = ((flags & 32 != 0) || (slot == 1 && receiver.own.remote_countdown >= 0.)) as u8 as f64;
                    row[W::HELD] = if slot == 1 && receiver.own.remote_countdown >= 0. {
                        receiver.own.remote_countdown
                    } else {
                        n[11]
                    };
                    row[W::RELOADING] = n[9].gt(&0.) as u8 as f64;
                    row[W::RELOAD_LEFT] = n[9];
                    row[W::HEAT] = n[3];
                    row[W::OVERHEATED] = (flags & 4 != 0) as u8 as f64;
                    row[W::LOADED] = if bottomless {
                        f64::INFINITY
                    } else {
                        (clip * row[W::ROUNDS_PER_CLIP] + 0.5).floor()
                    };
                    row[W::SPARE] = if reserve.is_infinite() {
                        f64::INFINITY
                    } else {
                        (reserve * row[W::ROUNDS_PER_CLIP].max(1.) + 0.5).floor()
                    };
                    row[W::RESERVE] = reserve;
                    row[W::WAIT] = n[8];
                    row[W::KICK] = n[4];
                    row[W::LOCK] = (n[16] >= 0.) as u8 as f64;
                    row[W::LOCK_TARGET] = n[16];
                    row[W::LOCK_ELAPSED] = n[18];
                } else {
                    row[W::LOADED] = if bottomless { f64::INFINITY } else { row[W::ROUNDS_PER_CLIP] };
                    row[W::SPARE] = f64::INFINITY;
                    row[W::RESERVE] = f64::INFINITY;
                }
                if let Some(recon) = &mut self.recon {
                    let state = receiver.own.remote_weapons[slot].as_ref().map(|(numbers, _, _)| numbers);
                    self.aimed[slot] = self.reticles.get(idx).copied().map(|reticle| super::hud_target::Aimed {
                        reticle,
                        lock: state.map_or((-1., 0.), |n| (n[16], n[17])),
                    });
                    recon.weapons[slot] = Some(SeatWeapon {
                        definition: (idx + 1) as u32,
                        clip: state.map_or(1., |n| n[1]),
                        reserve: row[W::RESERVE],
                        bottomless,
                        heats: row[W::HEAT_PER_SHOT] > 0.,
                        heat: row[W::HEAT],
                        overheated: row[W::OVERHEATED] != 0.,
                        wait: row[W::WAIT],
                        shot_delay: row[W::SHOT_DELAY],
                        reload_left: row[W::RELOAD_LEFT],
                        reload_time: row[W::RELOAD_TIME],
                        charging: row[W::CHARGING] != 0.,
                        charge: state.map_or(0., |n| {
                            bfe_sim::units::infantry::screen::charge_fraction(
                                row[W::CHARGING] != 0.,
                                row[W::HELD],
                                n[19],
                                row[W::MAX_PRESSED],
                            ).map_or(n[12], f64::from)
                        }),
                    });
                }
                for panel in [slot, slot + 2] {
                    let at = hud_model::WEAPONS + panel * W::WORDS;
                    x[at..at + W::WORDS].copy_from_slice(&row);
                }
                any = true;
            }
        } else {
            let mut counts = [0usize; 2];
            let selected = prediction.selected();
            for weapon in prediction.weapons() {
                let idx = weapon.def.0.saturating_sub(1) as usize;
                let Some(def) = self.weapons.get(idx) else {
                    continue;
                };
                let channel = def.channel;
                let chosen = counts[channel] as f64 == selected[channel];
                counts[channel] += 1;
                if !chosen {
                    continue;
                }
                let reticle = self.reticles.get(idx).copied().unwrap_or_default();
                self.aimed[channel] = Some(super::hud_target::Aimed { reticle, lock: (weapon.lock_target_id, weapon.lock_generation) });
                if channel == 0 {
                    self.scope = def.scope;
                    self.scope_weapon = Some(idx);
                    self.zoom_first_person = def.zoom_first_person;
                }
                let mut row = def.row;
                row[W::CHARGING] = weapon.charging as u8 as f64;
                self.locks[channel] = weapon_lock(&row, &weapon);
                row[W::HELD] = weapon.held;
                row[W::RELOADING] = weapon.reload_left.gt(&0.) as u8 as f64;
                row[W::RELOAD_LEFT] = weapon.reload_left;
                row[W::BOTTOMLESS] = weapon.bottomless as u8 as f64;
                row[W::HEAT] = weapon.heat;
                row[W::OVERHEATED] = weapon.overheated as u8 as f64;
                row[W::LOADED] = if weapon.bottomless {
                    f64::INFINITY
                } else {
                    (weapon.clip * row[W::ROUNDS_PER_CLIP] + 0.5).floor()
                };
                row[W::SPARE] = if weapon.reserve.is_infinite() {
                    f64::INFINITY
                } else {
                    (weapon.reserve * row[W::ROUNDS_PER_CLIP].max(1.) + 0.5).floor()
                };
                row[W::RESERVE] = weapon.reserve;
                row[W::WAIT] = weapon.wait;
                row[W::KICK] = weapon.kick;
                row[W::LOCK] = lock_bar(reticle.first_game, self.locks[channel], &weapon) as u8 as f64;
                row[W::LOCK_TARGET] = weapon.lock_target_id;
                row[W::LOCK_ELAPSED] = weapon.lock_elapsed;
                for panel in [channel, channel + 2] {
                    let at = hud_model::WEAPONS + panel * W::WORDS;
                    x[at..at + W::WORDS].copy_from_slice(&row);
                }
                any = true;
            }
        }
        // The weapons of the ground hull or turret seat held (pilot or gunner, local
        // or online): mounted definitions alone (id > infantry_weapons), one per trigger.
        self.collect_seat_weapons(receiver, prediction.weapons());
        let flight = flight_status(&receiver.own);
        for (at, value) in [
            H::FLIGHT_PILOT,
            H::FLIGHT_STATE,
            H::FLIGHT_WARNING,
            H::FLIGHT_CAN_LAND,
        ]
        .into_iter()
        .zip(flight)
        {
            x[at] = value;
        }
        let turret = receiver.own.mount_kind == k::TURRET;
        self.scoped = receiver.own.alive
            && !turret
            && if receiver.own.remote.is_some() {
                prediction.recon.map_or(receiver.own.remote_zoom_step != 0, |d| d.zoom > 1.)
            } else {
                prediction.display_zoom(&receiver.own) > 1.
            };
        x[H::SCOPE] = if self.scoped && self.zoom_first_person {
            self.scope as f64
        } else {
            0.
        };
        x[H::MOUNT] = receiver.own.mount.is_some() as u8 as f64;
        x[H::VEHICLE] = (receiver.own.mount_kind == k::VEHICLE) as u8 as f64;
        x[H::ARSENAL] = any as u8 as f64;
        x[H::RETICLE] = receiver.own.alive as u8 as f64;
    }

    /// The live building a sight line meets as a target: one that can be hurt and still stands,
    /// for the team its last state gives it. A turret has a unit record of its own.
    fn struck(&self, building: usize, point: [f64; 3]) -> Option<super::hud_target::Struck> {
        if !self.buildings.get(building)?.0.is_finite() || self.turret_bounds(building).is_some() {
            return None;
        }
        let health = self.feed.building_health(building).filter(|health| health.is_finite() && *health > 0.)?;
        let team = self.feed.building_team(building).or_else(|| Some(self.building_classes.get(building)?.1))?;
        Some(super::hud_target::Struck { building, team, health, point })
    }

    /// Whether a correction has come since the last target search. A soldier can board a
    /// craft by a snapshot between two: what he left under the reticle goes at once.
    fn target_due(&mut self, receiver: &Receiver, input: &mut [f64]) -> bool {
        let aboard = |unit: Hovered| unit.kind == k::SOLDIER && receiver.aboard_craft(unit.key);
        if self.hover_target.is_some_and(aboard) {
            self.hover_target = None;
            self.reticle_relation = 4.;
            input[H::TARGET_RELATION] = 4.;
        }
        if self.marked.is_some_and(|mark| aboard(mark.target)) {
            self.marked = None;
        }
        let due = self.corrected != receiver.corrections;
        self.corrected = receiver.corrections;
        due
    }

    // updateTargetHud, once for each applied correction: what
    // each channel's reticle is on colours it, and an enemy under channel 0
    // shows his health. `ray`: the gun's origin and aim on foot, the camera
    // and the seat's view in a vehicle or turret; None hides nothing, the
    // dead and the unspawned simply have no target.
    pub fn target(&mut self, bridge: &mut Bridge, receiver: &Receiver, prediction: &Replay, ray: Option<([f64; 3], [f64; 3])>) {
        self.target_in(&mut bridge.hud_model, receiver, prediction, ray);
    }

    pub(crate) fn target_in(&mut self, hud_model: &mut bfe_render::hud_model::HudModel, receiver: &Receiver, prediction: &Replay, ray: Option<([f64; 3], [f64; 3])>) {
        // A marked craft moves between two corrections.
        let mark = receiver.own.power_lock.map(super::hud_target::marked_key);
        self.craft = mark.into_iter().chain(self.locks.iter().flatten().map(|lock| lock.key))
            .find_map(|key| Some((key, super::hud_target::craft_point(receiver, key)?)));
        if !self.target_due(receiver, &mut hud_model.input) {
            return;
        }
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let viewer = receiver.own.mount.map_or(own, |lease| (lease.0, lease.1));
        // Only a vehicle's seat has a second reticle with a target of its own.
        let seat = receiver.own.mount.is_some() && receiver.own.mount_kind == k::VEHICLE;
        let weapons = [self.aimed[0], self.aimed[1].filter(|_| seat)];
        let can_board = receiver.own.alive
            && receiver.own.mount.is_none()
            && prediction.recon.is_none()
            && !receiver.own.walker
            && receiver.own.air == 0
            && !self.no_enter.get(receiver.own.class).copied().unwrap_or(false);
        let mut enterable = None;
        let found = ray.filter(|_| receiver.own.alive).map(|ray| {
            let mut collision = prediction.collision.borrow_mut();
            if can_board {
                enterable = find_enterable_mount(
                    receiver,
                    &self.radar,
                    &self.feed,
                    &prediction.fleet.bodies,
                    self.targets.turrets(),
                    &mut collision,
                    prediction.world,
                    ray,
                );
            }
            let craft = super::space_hulls::shown_craft(receiver, prediction.space.as_ref().map(|space| &*space.meta));
            let ignore = prediction.sight_body(receiver).and_then(|id| i32::try_from(id).ok()).unwrap_or(-1);
            // In Space the direct sighting names a building (`panel_hover`).
            let struck = (receiver.control_family == bfe_family::GameFamily::Swbf2 && receiver.space.is_none())
                .then(|| building_body(&mut collision, prediction.world, ignore, ray))
                .flatten()
                .and_then(|(body, point)| self.struck(prediction.props().building_for_body(body)?, point));
            self.targets.find_ignoring(receiver, &self.radar, &prediction.fleet.bodies, &mut collision, prediction.world, ignore, ray, viewer, weapons, &craft, struck)
        });
        self.enterable_mount = enterable;
        let x = &mut hud_model.input;
        x[H::TARGET_RELATION] = found.as_ref().map_or(4., |found| found.relations[0]);
        x[H::SECOND_RELATION] = found.as_ref().map_or(4., |found| found.relations[1]);
        self.reticle_relation = x[H::TARGET_RELATION];
        self.marked = found.as_ref().and(receiver.own.power_lock).and_then(|mark| {
            let key = super::hud_target::marked_key(mark);
            if let Some(marked) = super::hud_target::marked_craft(receiver, &self.radar, &self.craft_classes, key) {
                return Some(marked);
            }
            let (target, point, radius) = self.targets.unit(key)?;
            Some(super::hud_target::Marked { target, point, radius, max_health: self.target_max_health(receiver, target) })
        });
        self.hover_target = found.and_then(|found| found.hover);
        if let Some(target) = self.hover_target.filter(|h| h.relation == 2.) {
            let (fill, icon) = self.enemy_bar(receiver, target);
            self.feed.raise(hud_model, "enemy", C::ENEMY, [fill, icon as f64, 0., 0.]);
        }
    }

    // PlayerCombat.updateHud projects the point 1024 m along the displayed
    // aim against the camera actually drawn, after its eye/chase phase.
    pub fn aim(&mut self, bridge: &mut Bridge, view: &crate::scene::View, point: Option<Aim>, hulls: &super::hulls::Hulls) {
        let x = &mut bridge.hud_model.input;
        x[H::FOV] = 2. * bfe_pose::rig::math::atan(1. / view.values[5]).to_degrees();
        x[H::ASPECT] = view.values[5] / view.values[0];
        self.sight = crate::graphics::eye_hud::Sight { aim: point.map(|p| p.point), lock: None };
        x[H::RETICLE_X] = 0.5;
        x[H::RETICLE_Y] = 0.5;
        self.reticle_ray = None;
        if let Some(point) = point {
            if let Some(([ax, ay], through)) = point.displayed(view, self.enhanced_reticle) {
                self.reticle_ray = Some(through);
                x[H::RETICLE_X] = ax;
                x[H::RETICLE_Y] = ay;
            } else {
                x[H::RETICLE] = 0.;
            }
        }
        self.reticle_at = [x[H::RETICLE_X], x[H::RETICLE_Y]];
        self.reticle_visible = x[H::RETICLE] != 0.;
        // presentWeaponLock follows the target's drawn pose and this frame's
        // camera. Acquisition remains the weapon simulation's clock.
        x[H::MARKER] = 0.;
        self.lock_target = None;
        let drawn = self.craft;
        let craft = |key| drawn.filter(|(of, _)| *of == key).map(|(_, point)| point);
        // A marked vehicle moves with its drawn hull between two corrections.
        if let Some(marked) = &mut self.marked {
            if let Some(point) = hulls.aim_point(marked.target.key).or_else(|| craft(marked.target.key)) {
                marked.point = point;
            }
        }
        // Flight copies a shared target to both trigger rows. Prefer the
        // actual seeker over a primary cannon carrying the same target ID.
        let channel = if self.locks[1].is_some() && self.locks[0].is_none() {
            1
        } else {
            usize::from(x[hud_model::WEAPONS + 2 * W::WORDS + W::LOCK] == 0.)
        };
        x[H::LOCK_CHANNEL] = channel as f64;
        // The authority's lock arrives a round trip after the aim it was
        // taken from. The 2004 game keeps a lock only inside the weapon's
        // release cone about the player's own aim, so the diamond never
        // stands away from the reticle: a lock that the view has already
        // left (or not reached yet) is not drawn.
        let cone = x[hud_model::WEAPONS + (channel + 2) * W::WORDS + W::LOCK_OFF_ANGLE];
        if let Some(lock) = self.locks[channel].filter(|_| x[H::RETICLE] != 0.) {
            let target = hulls.aim_point(lock.key).or_else(|| self.targets.point(lock.key)).or_else(|| craft(lock.key));
            // His own cone counts the target's whole ball, so a hull close by keeps its diamond.
            let radius = if self.aimed[channel].is_some_and(|a| a.reticle.first_game) { self.targets.radius(lock.key).unwrap_or(0.) } else { 0. };
            let inside = |target: [f64; 3]| point.is_none_or(|aim| cone <= 0. || off_aim(view, aim.point, target, radius).is_some_and(|angle| angle <= cone));
            if let Some(point) = target.filter(|&target| inside(target)) {
                let mut inverse = Matrix4::default(); inverse.elements.copy_from_slice(&view.values[16..32]);
                let mut projection = Matrix4::default(); projection.elements.copy_from_slice(&view.values[..16]);
                let mut p = three::Vector3::new(point[0], point[1], point[2]);
                p.apply_matrix4(&inverse).apply_matrix4(&projection);
                if (-1. ..=1.).contains(&p.z) {
                    self.sight.lock = Some(point);
                    self.lock_target = Some(LockTarget { key: lock.key, point, progress: lock.progress, channel });
                    x[H::MARKER] = 1.;
                    x[H::MARKER_X] = (p.x + 1.) / 2.;
                    x[H::MARKER_Y] = (1. - p.y) / 2.;
                    x[H::MARKER_PROGRESS] = lock.progress;
                }
            }
        }
        // BFE_HUD_TRACE: where the reticle and the lock diamond are drawn,
        // each frame, with what placed them.
        static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *TRACE.get_or_init(|| std::env::var_os("BFE_HUD_TRACE").is_some()) {
            eprintln!(
                "[hud-aim] ret={} x={:.4} y={:.4} mounted={} vehicle={} project_x={} marker={} mx={:.4} my={:.4} lock={:?}",
                x[H::RETICLE], x[H::RETICLE_X], x[H::RETICLE_Y], x[H::MOUNT], x[H::VEHICLE],
                point.is_some_and(|p| p.project_x), x[H::MARKER], x[H::MARKER_X], x[H::MARKER_Y],
                self.locks[channel].map(|lock| (lock.key, (lock.progress * 100.).round() / 100.)),
            );
        }
        if let Some(reticles) = self.sharp.as_mut() {
            reticles.frame(bridge, self.size);
        }
        if self.auto_build {
            bridge.hud_model_update();
            bridge.hud_model_build(0, true);
            self.quads = bridge.hud_model.batch.count;
            self.frames += 1;
        }
    }

    pub(crate) fn scope_names(&self) -> impl Iterator<Item = &str> {
        self.weapons.iter().filter_map(|w| resolve_scope_texture(&w.scope_name, w.sniper_scope))
    }

    pub fn active_scope(&self) -> Option<&str> {
        if let Some(scope) = &self.gun_scope {
            return Some(scope);
        }
        // Zoomed through the eyes, by the player's own first-person view or a
        // weapon that forces it: the camera decided (`scope_view`), as for the
        // 2004 HUD's scope. A launcher or mortar sight therefore shows in first
        // person even though its zoom leaves a third-person view alone, and a
        // class without first-person arms, always seen from behind, shows none.
        if !self.scoped || !self.scope_view {
            return None;
        }
        let weapon = self.weapons.get(self.scope_weapon?)?;
        resolve_scope_texture(&weapon.scope_name, weapon.sniper_scope)
    }

    /// Refresh the panel every draw. Craft can cross the sight between corrections.
    /// Keep this separate from the weapon search, which also feeds controller assist.
    pub(crate) fn space_hit(&self, receiver: &Receiver, replay: &Replay, eye: [f64; 3], far: f64,
        ray: Option<([f64; 3], [f64; 3])>, chase_origin: Option<[f64; 3]>) -> Option<SpaceHit> {
        use super::space_hulls::{aimed_surface, shown_craft, Sight, Surface};
        let ray = ray.filter(|_| receiver.own.alive && self.reticle_visible && receiver.space.is_some())?;
        let meta = &replay.space.as_ref()?.meta;
        let ships = shown_craft(receiver, Some(meta));
        let ignore = replay.sight_body(receiver).and_then(|id| i32::try_from(id).ok()).unwrap_or(-1);
        // The panel names what the drawn reticle covers, which for a detached Classic
        // pilot is not where the nose points.
        let through = self.reticle_ray?;
        let aim = std::array::from_fn(|i| eye[i] + 1024. * through[i]);
        // Mounted rays start at the camera. Only the panel's near cutoff
        // follows the displayed seat, leaving the weapon and cover rays intact.
        let ray = if ray.0 == eye { (eye, through) } else { ray };
        let sight = Sight { eye, aim, weapon_origin: chase_origin.unwrap_or(ray.0), far };
        let hit = aimed_surface(&mut replay.collision.borrow_mut(), replay.world, ignore, &meta.data.bounds, sight, &ships)?;
        match hit {
            Surface::Craft(slot, generation) => {
                let ship = ships.iter().find(|s| s.key() == (slot, generation))?;
                let profile = meta.profile_hashes.iter().position(|&class| class == ship.hull.class)?;
                Some(SpaceHit::Craft { slot, generation, profile })
            }
            Surface::Body(body) => replay.aimed_building(ray, far, ignore, body).map(SpaceHit::Building),
        }
    }

    /// Current health of a building seen in Space, including a frigate which has no
    /// turret record. Registered systems can have a mission-assigned health scale. While a
    /// system's shield is up the panel gives the shield instead, as the 2005 game does.
    pub(crate) fn building_target(&self, frame: &crate::local::space::Frame, building: usize,
        mission: Option<&bfe_sim::wire::mission::System<'_>>) -> Option<BuildingTarget> {
        let (team, health, max, shield) = match (frame.system(building), mission) {
            (Some(system), _) if system.alive =>
                (system.team, system.health, system.max_health, Some((system.shield, system.max_shield))),
            // Joined clients receive critical systems with the mission, outside the flight frame.
            (None, Some(system)) if system.alive => {
                let [health, max] = system.health?;
                let shield = system.shield.map(|[now, max]| (f64::from(now), f64::from(max)));
                (system.team, f64::from(health), f64::from(max), shield)
            }
            (None, None) => (self.building_classes.get(building)?.1, self.feed.building_health(building)?, self.buildings.get(building)?.0, None),
            _ => return None,
        };
        let id = super::hud_feed::BUILDING_STATE_ID.checked_add(u32::try_from(building).ok()?)?;
        if !(health.is_finite() && health > 0. && max.is_finite() && max > 0.) {
            return None;
        }
        let shield = shield.filter(|(now, max)| now.is_finite() && *now > 0. && max.is_finite() && *max > 0.)
            .map(|(now, max)| (now.min(max), max));
        let (value, maximum) = shield.unwrap_or((health, max));
        Some(BuildingTarget { id, team, value: value as f32, maximum: maximum as f32, shielded: shield.is_some() })
    }

    /// Health of a gun seen in Space, which its own record gives and no building state does.
    /// That record stops at 65535, so what is stronger, a capital ship's hull, has no true value there.
    pub(crate) fn gun_target(&self, receiver: &Receiver, building: usize) -> Option<BuildingTarget> {
        let (max, _) = self.buildings.get(building).copied().filter(|&(max, _)| max > 0. && max <= f64::from(u16::MAX))?;
        let row = receiver.active().find(|row| row[r::KIND] == k::TURRET as f64 && row[r::BUILDING] == building as f64)?;
        // One that goes with its ship's system keeps its last health there, but no longer stands.
        let health = Some(row[r::HEALTH]).filter(|health| row[r::STATE] == 1. && *health > 0.)?;
        let id = super::hud_feed::BUILDING_STATE_ID.checked_add(u32::try_from(building).ok()?)?;
        Some(BuildingTarget { id, team: row[r::TEAM] as u8, value: health as f32, maximum: max as f32, shielded: false })
    }

    // The enemy bar and the hover panel follow the same target life.
    fn target_body_max_health(&self, receiver: &Receiver, target: Hovered) -> f64 {
        if matches!(target.kind, k::SOLDIER | k::DROIDEKA) {
            self.unit_max_health(receiver, target.key, target.source)
        } else {
            self.class_health(target.source)
        }
    }

    fn enemy_bar(&self, receiver: &Receiver, target: Hovered) -> (f64, u32) {
        let source = target.source;
        let (max, icon) = if target.kind == k::TURRET {
            let mount = self.mounts.iter().find(|m| m.kind == k::TURRET as f64 && m.source == source);
            // A destructible building with no mount of its own reads by its MaxHealth.
            let placed = self.buildings.get(source).map_or(1000., |b| b.0);
            (mount.map_or(placed, |m| m.health), mount.map_or(0, |m| m.target_icon))
        } else {
            (self.target_body_max_health(receiver, target), self.target_icons.get(source).copied().unwrap_or(0))
        };
        let max = if max == 0. || max.is_nan() { 1. } else { max };
        let icon = if icon == 0 { A::HUD_HEALTH } else { icon };
        ((target.health / max.max(1.)).clamp(0., 1.), icon)
    }

    /// A droideka target's shield and its class's MaxShield, while the shield is up:
    /// the 2005 target panel gives the shield instead of the health then.
    pub fn target_shield(&self, target: Hovered) -> Option<(f32, f32)> {
        let value = target.shield.filter(|v| v.is_finite() && *v > 0.)?;
        let max = self.class_shield(target.source);
        (max.is_finite() && max > 0.).then_some((value.min(max) as f32, max as f32))
    }

    pub fn target_max_health(&self, receiver: &Receiver, target: Hovered) -> Option<f64> {
        let max = if target.kind == k::TURRET {
            self.buildings.get(target.source)?.0
        } else {
            self.target_body_max_health(receiver, target)
        };
        (max.is_finite() && max > 0.).then_some(max)
    }

    pub(crate) fn repair_bar(&self, receiver: &Receiver) -> Option<(f64, f64, f64)> {
        let lock = self.feed.repair(receiver)?;
        let (health, max, icon) = match lock {
            super::hud_feed::RepairLock::Building(building) => {
                let &(max, icon) = self.buildings.get(building)?;
                // A turret's health travels in its own record, any
                // other building's in its state summary.
                let turret = receiver
                    .active()
                    .find(|row| row[r::KIND] == k::TURRET as f64 && row[r::BUILDING] == building as f64)
                    .map(|row| row[r::HEALTH]);
                (turret.or_else(|| self.feed.building_health(building))?, max, icon)
            }
            super::hud_feed::RepairLock::Vehicle(id) => {
                let row = receiver.active().find(|row| {
                    row[r::KIND] == k::VEHICLE as f64 && row[r::ID] == id as f64 && row[r::STATE] != 6.
                })?;
                let class = row[r::CLASS_ID] as usize;
                (row[r::HEALTH], self.max_health.get(class).copied().unwrap_or(1000.), self.target_icons.get(class).copied().unwrap_or(0))
            }
        };
        if !max.is_finite() || max <= 0. || !health.is_finite() {
            return None;
        }
        // The target's own HealthTexture, else hud_active_repair_icon.
        let fill = (health / max).clamp(0., 1.);
        Some((if icon == 0 { self.repair_icon } else { icon } as f64, fill, if fill <= 0.5 { 1. } else { 0. }))
    }

    #[cfg(test)]
    pub(crate) fn test_repair_hud(
        max_health: Vec<f64>,
        target_icons: Vec<u32>,
        buildings: Vec<(f64, u32)>,
        repair_icon: u32,
    ) -> Self {
        let mut hud = heading_tests::empty_hud();
        hud.max_health = max_health;
        hud.target_icons = target_icons;
        hud.buildings = buildings;
        hud.repair_icon = repair_icon;
        hud
    }

    #[cfg(test)]
    pub(crate) fn test_feed_frame(&mut self, receiver: &Receiver) {
        let mut sink = bfe_render::hud_model::HudModel::new();
        self.feed.frame(&mut sink, receiver, &self.radar);
    }

    #[cfg(test)]
    pub(crate) fn test_repair_lock(&self, receiver: &Receiver) -> Option<super::hud_feed::RepairLock> {
        self.feed.repair(receiver)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SpaceHit {
    Craft { slot: u32, generation: u32, profile: usize },
    Building(usize),
}

/// What the target panel shows of a building in Space: its identity and team, and its health,
/// or its shield while that is up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BuildingTarget {
    pub id: u32,
    pub team: u8,
    pub value: f32,
    pub maximum: f32,
    pub shielded: bool,
}

/// A mod can use the same picture for a scope, an icon and a reticle. Give only the
/// scope a separate HUD handle, leaving the original name and all other uses alone.
fn separate_scope_assets(weapons: &mut [Weapon], assets: &mut Vec<Asset>) {
    let mut scopes = BTreeMap::new();
    for weapon in weapons.iter_mut().filter(|w| w.scope != 0) {
        let source = &assets[weapon.scope as usize];
        let Some(image) = source.image else { continue };
        let (width, height) = (source.width, source.height);
        weapon.scope = *scopes.entry(image).or_insert_with(|| {
            let id = assets.len() as u32;
            assets.push(Asset { image: Some(image), width, height });
            id
        });
    }
}

/// The HUD assets the weapons name as their scope (0: none).
fn scope_assets(weapons: &[Weapon]) -> BTreeSet<u32> {
    weapons.iter().map(|weapon| weapon.scope).filter(|&id| id != 0).collect()
}

fn resolve_scope_texture(scope_name: &str, sniper_scope: bool) -> Option<&str> {
    if !scope_name.is_empty() {
        Some(scope_name)
    } else if sniper_scope {
        Some("weapon_scope2")
    } else {
        None
    }
}

// setSecondBar's look for a jetpack (PlayerCombat.updateHud): 0 normal, 1
// "low" solid red, 2 "pulse" toward red, as HudModel's health panel reads it.
fn second_look(low: bool, jetting: bool) -> f64 {
    match (low, jetting) {
        (false, _) => 0.,
        (true, false) => 1.,
        (true, true) => 2.,
    }
}

// The angle, in degrees, between two points as seen from the drawn camera:
// how far a locked target stands from the aim point under the reticle.
// A target's own ball, `radius` about it, counts as the 2004 game's cone counts it.
// None when either is behind the camera.
fn off_aim(view: &crate::scene::View, aim: [f64; 3], target: [f64; 3], radius: f64) -> Option<f64> {
    let mut inverse = three::Matrix4::default();
    inverse.elements.copy_from_slice(&view.values[16..32]);
    let mut a = three::Vector3::new(aim[0], aim[1], aim[2]);
    let mut t = three::Vector3::new(target[0], target[1], target[2]);
    a.apply_matrix4(&inverse);
    t.apply_matrix4(&inverse);
    if a.z >= 0. || t.z >= 0. {
        return None;
    }
    if radius <= 0. {
        return Some(a.angle_to(&t).to_degrees());
    }
    let (length, angle) = (t.length(), a.angle_to(&t));
    let along = length * angle.cos();
    if along <= 0. {
        return (length <= radius).then_some(0.);
    }
    Some(((length * angle.sin() - radius).max(0.) / along).to_degrees())
}

// Anchors are screen fractions, independent of the HUD's virtual height.
// A point behind the displayed camera hides the cursor in updateHud.
fn aim_anchor(view: &crate::scene::View, point: [f64; 3]) -> Option<[f64; 2]> {
    let mut inverse = three::Matrix4::default();
    inverse.elements.copy_from_slice(&view.values[16..32]);
    let mut p = three::Vector3::new(point[0], point[1], point[2]);
    p.apply_matrix4(&inverse);
    if p.z >= 0. {
        return None;
    }
    Some([
        0.5 + 0.5 * p.x * view.values[0] / -p.z,
        0.5 - 0.5 * p.y * view.values[5] / -p.z,
    ])
}

// Flight prompt facts come from the qualified pilot checkpoint, never a
// guessed terrain test or an infantry body's remaining view state.
#[allow(clippy::too_many_arguments)]
fn find_enterable_mount(
    receiver: &Receiver,
    teams: &super::radar::Teams,
    feed: &super::hud_feed::Feed,
    bodies: &super::collision::Bodies,
    turrets: &[(usize, [f64; 3], f64)],
    collision: &mut bfe_sim::collision::CollisionOwner,
    world: u32,
    ray: ([f64; 3], [f64; 3]),
) -> Option<bfe_sim::units::infantry::screen::EnterableMount> {
    use bfe_sim::collision::Ray;
    use bfe_sim::units::infantry::screen::EnterableMount;
    use three::{Quaternion, Vector3};
    let eye = Vector3::new(ray.0[0], ray.0[1], ray.0[2]);
    let dir = Vector3::new(ray.1[0], ray.1[1], ray.1[2]);
    let own_team = receiver.own.team;
    for row in receiver.active() {
        if row[r::KIND] != k::VEHICLE as f64 || row[r::HEALTH] <= 0. || row[r::STATE] == 6. {
            continue;
        }
        let seats = (row[r::SEAT_COUNT].max(0.) as usize).min(MAX_SEATS);
        if seats == 0 {
            continue;
        }
        let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
        let Some((body, b)) = bodies.hull(key) else {
            continue;
        };
        let mut enemy_crew = false;
        let mut human_seats = 0usize;
        for other in receiver.active() {
            if !matches!(other[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) || other[r::SEAT_PRESENT] == 0. {
                continue;
            }
            if other[r::SEAT_VEHICLE_ID] != row[r::ID] || other[r::SEAT_VEHICLE_GENERATION] != row[r::GENERATION] {
                continue;
            }
            if teams.relation(own_team, other[r::TEAM] as usize) <= 0. {
                enemy_crew = true;
                break;
            }
            let human = feed
                .unit_slot(other[r::ID] as u32, other[r::GENERATION] as u32)
                .and_then(|slot| receiver.roster.rows().find(|(i, _)| *i == slot))
                .is_some_and(|(_, entry)| entry.human);
            if human {
                human_seats += 1;
            }
        }
        if enemy_crew || human_seats >= seats {
            continue;
        }
        let q = r::QUATERNION;
        let mut matrix = Matrix4::default();
        matrix.compose(
            &Vector3::new(row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]),
            &Quaternion::new(row[q], row[q + 1], row[q + 2], row[q + 3]),
            &Vector3::new(1., 1., 1.),
        );
        let mut center = Vector3::new((b[0] + b[3]) * 0.5, (b[1] + b[4]) * 0.5, (b[2] + b[5]) * 0.5);
        center.apply_matrix4(&matrix);
        let mut toward = Vector3::default();
        toward.sub_vectors(&center, &eye);
        let span = toward.length();
        let radius = (b[3] - b[0]).max(b[5] - b[2]) * 0.5;
        if span > radius + 3.5 || toward.dot(&dir) < 0. {
            continue;
        }
        if span > 1e-6 {
            let cast = Ray {
                ox: eye.x,
                oy: eye.y,
                oz: eye.z,
                dx: toward.x / span,
                dy: toward.y / span,
                dz: toward.z / span,
            };
            if let Some((hit_body, hit)) = collision.ray_hit(world, cast, span, -1) {
                if hit_body != body as i32 && hit.distance < span {
                    continue;
                }
            }
        }
        return Some(EnterableMount::Vehicle);
    }
    for row in receiver.active() {
        if row[r::KIND] != k::TURRET as f64 || row[r::HEALTH] <= 0. {
            continue;
        }
        let building = row[r::BUILDING] as usize;
        let Some(&(_, center, _)) = turrets.iter().find(|t| t.0 == building) else {
            continue;
        };
        let mut to_c = Vector3::new(center[0] - eye.x, center[1] - eye.y, center[2] - eye.z);
        let reach = 2.25;
        if to_c.length() > reach + 3.5 {
            continue;
        }
        let along = to_c.dot(&dir);
        if along < 0. || along > reach + 5.0 {
            continue;
        }
        let miss = to_c.add_scaled_vector(&dir, -along).length();
        if miss > reach + along {
            continue;
        }
        let human_gunner = receiver.active().any(|other| {
            matches!(other[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)
                && other[r::SEAT_PRESENT] != 0.
                && other[r::SEAT_VEHICLE_ID] == row[r::ID]
                && other[r::SEAT_VEHICLE_GENERATION] == row[r::GENERATION]
                && feed
                    .unit_slot(other[r::ID] as u32, other[r::GENERATION] as u32)
                    .and_then(|slot| receiver.roster.rows().find(|(i, _)| *i == slot))
                    .is_some_and(|(_, entry)| entry.human)
        });
        if !human_gunner {
            return Some(EnterableMount::Turret);
        }
    }
    None
}

fn flight_status(own: &super::receiver::Own) -> [f64; 4] {
    use bfe_sim::{flight::Message, gen::FlightState};
    let pilot = own.alive
        && own.mount_kind == k::VEHICLE
        && own.mount.is_some_and(|lease| lease.2 == 0)
        && own.flight.is_some();
    if !pilot {
        return [0.; 4];
    }
    let state = match own.flight {
        Some(state) if state == FlightState::Landed as u8 => 1.,
        Some(state) if state == FlightState::Flying as u8 => 2.,
        _ => 0.,
    };
    let warning = match own.flight_warning {
        code if code == Message::TakeoffBlocked as u8 => 1.,
        code if code == Message::LandingBlocked as u8 => 2.,
        code if code == Message::TooFast as u8 => 3.,
        code if code == Message::NoLandingZone as u8 => 4.,
        code if code == Message::Ceiling as u8 => 5.,
        _ => 0.,
    };
    [1., state, warning, own.flight_can_land as u8 as f64]
}

/// The host's spawn protection on the player's HUD: the whole seconds left (the host's seconds
/// less the whole seconds gone, as the 2004 HUD counts them), counted in the server's own ticks
/// from an opening state that shows the soldier's life alive here (never by this computer's
/// frame clock, so a hitch or a slow frame never stretches it). Only a life this HUD saw begin
/// is counted: after a reconnect into a living soldier the protection may long be over, so it
/// shows none. The server decides the damage; this is only what the player sees.
fn decode_own_spawn_flags(byte: u8) -> (bool, bool) {
    ((byte & 1) != 0, (byte & 2) != 0)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SpawnCountdown {
    life: Option<(f64, f64)>,
    /// The server tick of an opening state showing this life, when this HUD saw it begin.
    from: Option<f64>,
    /// Whether this HUD has seen the player without a living soldier (so the next life is new).
    primed: bool,
    /// The server tick of the last state showing his previous life alive.
    seen: f64,
}

/// A new life that follows the last living state of the one before within this many server ticks replaced
/// that soldier in place (a change of unit at a post): no respawn is that quick.
const REPLACED_WITHIN: f64 = 30.;

impl SpawnCountdown {
    fn left(
        &mut self,
        seconds: u8,
        life: Option<(f64, f64)>,
        tick: f64,
        opening_spawn: Option<((f64, f64), f64)>,
        server_protected: Option<bool>,
    ) -> f64 {
        let Some(life) = life else {
            (self.life, self.from, self.primed) = (None, None, true);
            return 0.;
        };
        if self.life != Some(life) {
            let replaced = self.life.is_some() && tick - self.seen <= REPLACED_WITHIN;
            self.from = match opening_spawn {
                Some((opening_life, at)) if opening_life == life => Some(at),
                // His soldier replaced in place: the server's protection runs on from its own start.
                _ if replaced => self.from,
                _ => (self.primed || self.life.is_some()).then_some(tick),
            };
            self.life = Some(life);
        }
        self.seen = tick;
        if server_protected == Some(false) {
            self.from = None;
            return 0.;
        }
        match self.from.filter(|_| seconds > 0) {
            Some(from) => (f64::from(seconds) - ((tick - from).max(0.) / 60.).floor()).max(0.),
            None => 0.,
        }
    }
}

/// The least fuel to start the jetpack (0 to 1) of a 2005 class whose jetpack bar the HUD
/// shows: one whose fuel recharges and whose `JetShowHud` is not 0. The flag is on unless the
/// class names it, and the game reads it as a whole number (its leading digits).
fn jet_bar_threshold(record: &bfe_content::Value) -> Option<f32> {
    let jet = bfe_sim::movement::soldier::swbf2::classes::jetpack(record).ok().flatten()?;
    let flag = record.get("properties").and_then(bfe_content::Value::as_array).unwrap_or_default().iter().rev().find_map(|row| {
        let [key, value] = row.as_array()? else { return None };
        if key.as_str()?.eq_ignore_ascii_case("JetShowHud") {
            value.as_str()
        } else {
            None
        }
    });
    let shows = flag.is_none_or(|text| {
        text.trim_start().trim_start_matches(['+', '-']).chars().take_while(|c| c.is_ascii_digit()).any(|c| c != '0')
    });
    (jet.physics.recharge > 0. && shows).then(|| jet.physics.min_border.clamp(0., 1.) as f32)
}

#[cfg(test)]
mod jet_bar_tests {
    use super::jet_bar_threshold;

    fn class(properties: &[(&str, &str)]) -> bfe_content::Value {
        let rows: Vec<String> = properties.iter().map(|(k, v)| format!("[{k:?},{v:?}]")).collect();
        bfe_content::json::parse(&format!(r#"{{"base":"soldier","properties":[{}]}}"#, rows.join(","))).unwrap()
    }

    // The 2005 classes as the game ships them: a jet trooper's and a bounty hunter's bar shows,
    // a dark trooper's jump pack too; Vader's hover jump and a Jedi's Force jump turn the bar
    // off, and a rifleman has no jetpack.
    #[test]
    fn the_jetpack_bar_follows_the_class_s_recharge_and_its_show_flag() {
        let trooper = [("JetJump", "5.0"), ("JetPush", "8.0"), ("JetType", "hover"), ("JetFuelRechargeRate", "0.12"),
            ("JetFuelCost", "0.16"), ("JetFuelInitialCost", "0.25"), ("JetFuelMinBorder", "0.24")];
        assert_eq!(jet_bar_threshold(&class(&trooper)), Some(0.24));
        let dark = [("JetJump", "21.0"), ("JetPush", "0.0"), ("JetFuelRechargeRate", "0.075"), ("JetFuelCost", "0.0"),
            ("JetFuelInitialCost", "0.5"), ("JetFuelMinBorder", "0.49")];
        assert_eq!(jet_bar_threshold(&class(&dark)), Some(0.49));
        let vader = [("JetJump", "7.0"), ("JetPush", "7.0"), ("JetType", "hover"), ("JetFuelRechargeRate", "0.9"),
            ("JetFuelCost", "0.3"), ("JetFuelInitialCost", "0.25"), ("JetFuelMinBorder", "1.0"), ("JetShowHud", "0")];
        assert_eq!(jet_bar_threshold(&class(&vader)), None);
        let jedi = [("JetJump", "10.0"), ("JetPush", "0.0"), ("JetFuelRechargeRate", "0.0"), ("JetFuelMinBorder", "0.0"), ("JetShowHud", "0")];
        assert_eq!(jet_bar_threshold(&class(&jedi)), None);
        assert_eq!(jet_bar_threshold(&class(&[("MaxHealth", "300")])), None);
        // A later row wins, and the flag reads as a whole number.
        let mut shown = vader.to_vec();
        shown.push(("jetshowhud", "1.0"));
        assert_eq!(jet_bar_threshold(&class(&shown)), Some(1.));
        let mut off = trooper.to_vec();
        off.push(("JetShowHud", "0.9"));
        assert_eq!(jet_bar_threshold(&class(&off)), None);
    }
}

#[cfg(test)]
mod spawn_countdown_tests {
    use super::SpawnCountdown;

    // Off shows nothing; on, a new life counts 5, 4, ... down to 0 a second of server ticks at a
    // time, and the next life starts again; a life already running when this HUD sees the player
    // without an opening autoSpawn welcome (a reconnect) shows none; an opening autoSpawn life
    // counts down from the welcome's spawn tick; when the server reports protection ended
    // (`Some(false)`), the countdown drops to 0 immediately for the rest of that life.
    #[test]
    fn a_new_life_counts_the_hosts_seconds_down() {
        let mut c = SpawnCountdown::default();
        assert_eq!(c.left(5, None, 100., None, None), 0.);
        assert_eq!(c.left(0, Some((1., 1.)), 110., None, Some(false)), 0.);
        let mut c = SpawnCountdown::default();
        assert_eq!(c.left(5, None, 100., None, None), 0.);
        assert_eq!(c.left(5, Some((1., 1.)), 110., None, Some(true)), 5.);
        assert_eq!(c.left(5, Some((1., 1.)), 169., None, Some(true)), 5.);
        assert_eq!(c.left(5, Some((1., 1.)), 170., None, Some(true)), 4.);
        assert_eq!(c.left(5, Some((1., 1.)), 409., None, Some(true)), 1.);
        assert_eq!(c.left(5, Some((1., 1.)), 410., None, Some(false)), 0.);
        assert_eq!(c.left(5, None, 500., None, None), 0.);
        assert_eq!(c.left(5, Some((1., 2.)), 600., None, None), 5.);
        // The next life straight after this one, without a frame between, is new as well.
        assert_eq!(c.left(5, Some((1., 3.)), 900., None, Some(true)), 5.);
        let mut reconnected = SpawnCountdown::default();
        assert_eq!(reconnected.left(5, Some((1., 1.)), 5000., None, Some(true)), 0., "a reconnect into a running life");
        assert_eq!(reconnected.left(5, Some((1., 1.)), 5060., None, Some(true)), 0.);
        assert_eq!(reconnected.left(5, Some((1., 2.)), 6000., None, Some(true)), 5., "its next life counts");

        // An autoSpawn server places the player straight onto the field at welcome tick 100:
        // the opening life counts down from tick 100 even when the opening snapshot arrives alive.
        let opening = Some(((1., 1.), 100.));
        let mut auto_live = SpawnCountdown::default();
        assert_eq!(auto_live.left(5, Some((1., 1.)), 108., opening, Some(true)), 5.);
        assert_eq!(auto_live.left(5, Some((1., 1.)), 159., opening, Some(true)), 5.);
        assert_eq!(auto_live.left(5, Some((1., 1.)), 160., opening, Some(true)), 4.);
        assert_eq!(auto_live.left(5, Some((1., 1.)), 400., opening, Some(false)), 0.);
        assert_eq!(auto_live.left(5, Some((1., 2.)), 600., opening, None), 5., "next life uses its own tick");

        // Even if a HUD frame ran before the opening snapshot arrived, the opening autoSpawn life
        // still anchors to the welcome's spawn tick rather than the later snapshot tick.
        let mut auto_early_frame = SpawnCountdown::default();
        assert_eq!(auto_early_frame.left(5, None, 0., opening, None), 0.);
        assert_eq!(auto_early_frame.left(5, Some((1., 1.)), 165., opening, Some(true)), 4.);
    }

    #[test]
    fn server_ended_protection_clears_countdown_immediately_and_restarts_next_life() {
        assert_eq!(super::decode_own_spawn_flags(0), (false, false));
        assert_eq!(super::decode_own_spawn_flags(1), (true, false));
        assert_eq!(super::decode_own_spawn_flags(3), (true, true));
        let mut c = SpawnCountdown::default();
        assert_eq!(c.left(10, None, 100., None, None), 0.);
        assert_eq!(c.left(10, Some((4., 1.)), 110., None, None), 10.);
        assert_eq!(c.left(10, Some((4., 1.)), 140., None, Some(true)), 10.);
        // Server clears protection on attack (own spawn summary bit 1 drops to 0).
        assert_eq!(c.left(10, Some((4., 1.)), 141., None, Some(false)), 0.);
        // Stays 0 for the rest of that life even if a later frame has no fresh summary.
        assert_eq!(c.left(10, Some((4., 1.)), 142., None, None), 0.);
        // Next life starts a fresh countdown.
        assert_eq!(c.left(10, None, 300., None, None), 0.);
        assert_eq!(c.left(10, Some((4., 2.)), 360., None, Some(true)), 10.);
    }

    // A change of unit at a post replaces the soldier alive within a tick or two: the count runs on from his
    // spawn (the server carries his protection), it never starts again; a change after it ran out shows none.
    #[test]
    fn a_change_at_a_post_does_not_start_the_count_again() {
        let mut c = SpawnCountdown::default();
        assert_eq!(c.left(10, None, 100., None, None), 0.);
        assert_eq!(c.left(10, Some((1., 1.)), 110., None, None), 10.);
        assert_eq!(c.left(10, Some((1., 1.)), 230., None, None), 8.);
        assert_eq!(c.left(10, Some((1., 2.)), 232., None, None), 8., "changed: the count runs on");
        assert_eq!(c.left(10, Some((1., 2.)), 470., None, None), 4.);
        assert_eq!(c.left(10, Some((1., 3.)), 471., None, None), 4., "changed again");
        assert_eq!(c.left(10, Some((1., 3.)), 900., None, None), 0.);
        assert_eq!(c.left(10, Some((1., 4.)), 901., None, None), 0., "changed after the protection: none");
        // A death and a new spawn still counts again.
        assert_eq!(c.left(10, None, 1200., None, None), 0.);
        assert_eq!(c.left(10, Some((1., 5.)), 1500., None, None), 10.);
        // The server says he attacked: none for the rest of the life, also across a change.
        assert_eq!(c.left(10, Some((1., 5.)), 1560., None, Some(false)), 0.);
        assert_eq!(c.left(10, Some((1., 6.)), 1561., None, None), 0.);
    }
}

/// The first body a round along `ray` would meet, and where.
fn building_body(collision: &mut bfe_sim::collision::CollisionOwner, world: u32, ignore: i32, (from, dir): ([f64; 3], [f64; 3])) -> Option<(u32, [f64; 3])> {
    let length = dir[0].hypot(dir[1]).hypot(dir[2]);
    if !length.is_finite() || length <= f64::EPSILON {
        return None;
    }
    let [dx, dy, dz] = dir.map(|v| v / length);
    let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx, dy, dz };
    // As far as the reticle's point; the search holds it to the weapon's own range.
    let (body, hit) = collision.ray_hit_masked(world, ray, 1024., ignore, bfe_content::collision::mask::ORDNANCE)?;
    Some((u32::try_from(body).ok()?, [hit.px, hit.py, hit.pz]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_deployment_keeps_the_list_of_authorized_walker_pads_aligned() {
        let mut bytes = vec![0u8; 24];
        bytes[8] = 1;
        bytes.extend_from_slice(&[1, 5, 0, 17, 0]); // pending class and post
        bytes.extend_from_slice(&[0]); // no automatic deployment
        bytes.extend_from_slice(&[2, 17, 0, 22, 0, 1, 5, 0, 3]); // posts, classes, slot
        let mut summary = HudOwnSummary::default();
        summary.read(&bytes);
        assert_eq!(summary.listed_posts(1), Some(&[17, 22][..]));
        assert_eq!(summary.listed_posts(2), None);
        assert_eq!(&summary.classes[..summary.class_count], &[5]);
        assert_eq!(summary.slot, 3);
    }

    fn check_prepared_walker_pins(map: &str, era: &str, class: &str, count: usize) {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        for mode in ["con", "xl"] {
            let query = format!("?map={map}&era={era}&mode={mode}&seed=1");
            let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
            let mut content = crate::scene::Scene::online_content_swbf2(&root, map, &query, textures, None).unwrap();
            let hud = Prepared::new(&mut content).unwrap();
            let defs = content.defs().unwrap();
            let mut pads = Vec::new();
            for (post, meta) in hud.posts.iter().zip(&hud.post_meta) {
                let Some((slot, variants)) = &post.mobile else { continue };
                assert!(variants.iter().any(|c| defs.registry.classes[c.id - 1].eq_ignore_ascii_case(class)));
                assert_eq!(meta.name, format!("transport-{slot}"));
                assert_eq!(defs.registry.posts[meta.id - 1], meta.name);
                assert!(meta.spawnable && !meta.active && !meta.display_name.is_empty());
                pads.push(meta.name.as_str());
            }
            assert_eq!(pads.len(), count, "{map} {mode} walker pads {pads:?}");
            if map == "hot1" {
                let zone = hud.post_meta.iter().find(|m| m.name == "com_bldg_invisible_controlzone").unwrap();
                assert!(!zone.spawnable, "the probe droid zone has no infantry spawn path");
            }
        }
    }

    #[test]
    #[ignore = "requires prepared 2005 Endor content in BFE_SWBF2_PREPARED"]
    fn prepared_endor_scope_weapons_read_as_authored() {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        let query = "?map=end1&era=gcw&mode=con&seed=1";
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(&root, "end1", query, textures, None).unwrap();
        let hud = Prepared::new(&mut content).unwrap();
        let first_weapon = |class: &str| {
            let meta = hud.class_meta.iter().find(|m| m.class_name == class).unwrap();
            &hud.weapons[(meta.weapon_ids[0] - 1) as usize]
        };
        // A rifleman's blaster has no sight picture at all; zooming it in
        // either view can only narrow the field of view.
        let rifle = first_weapon("all_inf_rifleman_jungle");
        assert_eq!(resolve_scope_texture(&rifle.scope_name, rifle.sniper_scope), None);
        assert!(!rifle.zoom_first_person);
        // A rocket launcher carries a sight picture its zoom does not force
        // into first person; it is the first-person sight.
        let launcher = first_weapon("all_inf_rocketeer_jungle");
        assert_eq!(resolve_scope_texture(&launcher.scope_name, launcher.sniper_scope), Some("weapon_scope2"));
        assert!(!launcher.zoom_first_person);
        // A sniper rifle forces the eye view and carries the sniper sight.
        let sniper = first_weapon("all_inf_sniper_jungle");
        assert_eq!(resolve_scope_texture(&sniper.scope_name, sniper.sniper_scope), Some("weapon_scope3"));
        assert!(sniper.zoom_first_person && sniper.sniper_scope);
    }

    #[test]
    #[ignore = "requires prepared 2005 Hoth content in BFE_SWBF2_PREPARED"]
    fn prepared_walker_pins_hot1() {
        check_prepared_walker_pins("hot1", "gcw", "imp_walk_atat", 2);
    }

    #[test]
    #[ignore = "requires prepared 2005 Geonosis content in BFE_SWBF2_PREPARED"]
    fn prepared_walker_pins_geo1() {
        check_prepared_walker_pins("geo1", "cw", "rep_walk_atte", 1);
    }

    #[test]
    #[ignore = "requires prepared 2005 Geonosis content in BFE_SWBF2_PREPARED"]
    fn prepared_droideka_shield_max_reads_as_authored() {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        let query = "?map=geo1&era=cw&mode=con&seed=1";
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(&root, "geo1", query, textures, None).unwrap();
        let hud = Prepared::new(&mut content).unwrap();
        let defs = content.defs().unwrap();
        let id = defs.registry.classes.iter().position(|name| name.eq_ignore_ascii_case("cis_inf_droideka")).unwrap() + 1;
        assert_eq!(hud.shield_max[id], 3000., "the shield weapon's MaxShield");
    }

    /// Kashyyyk's Wookiees fight on a team of their own that the mission allies with one side.
    /// A joined player sees the same sides as one whose own computer runs the battle.
    #[test]
    #[ignore = "requires prepared 2005 Kashyyyk content in BFE_SWBF2_PREPARED"]
    fn prepared_allied_locals_are_friends_of_one_side_only() {
        use bfe_sim::world::admit::mission::{admit_developer_mission, MissionPreferences, MissionSelection};
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        let map = std::env::var("BFE_ALLIED_LOCALS_MAP").unwrap_or_else(|_| "kas2".into());
        let query = format!("?map={map}&era=cw&mode=con&seed=1");
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let joined = crate::scene::Scene::online_content_swbf2(&root, &map, &query, textures, None).unwrap();
        let family = bfe_family::GameFamily::Swbf2;
        let selection = MissionSelection { family, map: map.clone(), era: "cw".into(), mode: "con".into(), seed: 1 };
        let options = bfe_sim::world::admit::Options {
            family, map: map.clone(), mode: "con".into(), side: "rep".into(), seed: 1, ..Default::default()
        };
        let files = bfe_content::files::DirFiles::from_resolved_root(&root, family);
        let mut world = bfe_sim::world::owner::World::new();
        let (_, journal, _) = admit_developer_mission(&mut world, &files, &options, &selection, MissionPreferences::default()).unwrap();
        let mut loader = bfe_content_native::Loader::from_resolved_root(&root, family);
        loader.compressed = false;
        let local = loader.load_scripted_mission(&map, &journal.resources.query, &journal.resources.mission_json).unwrap();
        let sides = [&joined, &local].map(|content| {
            let teams = super::super::radar::Teams::new(content);
            [1, 2].map(|viewer| std::array::from_fn::<_, 5, _>(|team| (teams.relation(viewer, team), teams.color_relation(viewer, team))))
        });
        eprintln!("{map} sides, joined then local: {sides:?}");
        assert_eq!(sides[0], sides[1]);
        let relation = |viewer: usize, team: usize| sides[0][viewer - 1][team].0;
        assert_eq!([relation(1, 1), relation(1, 2), relation(2, 1), relation(2, 2)], [1., -1., -1., 1.]);
        assert!((3..5).any(|locals| relation(1, locals) * relation(2, locals) < 0.), "locals allied to one side");
    }

    /// The line that names a destructible building meets its own body in real content, and
    /// passes a building it goes beside although it is inside the ball round it.
    #[test]
    #[ignore = "requires prepared 2005 Hoth content in BFE_SWBF2_PREPARED"]
    fn prepared_destructible_buildings_are_met_on_their_own_surface() {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(&root, "hot1", "?map=hot1&era=gcw&mode=con&seed=1", textures, None).unwrap();
        let hud = Prepared::new(&mut content).unwrap();
        let replay = Replay::new(&content).unwrap();
        let models = content.content.battle.props.as_ref().unwrap().get("models").unwrap().clone();
        let sources = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle);
        let defs = content.defs().unwrap();
        let mut met = std::collections::BTreeMap::<String, [usize; 3]>::new();
        for prop in &defs.props {
            let Some(building) = sources.iter().position(|source| *source == prop.index) else { continue };
            if !hud.buildings[building].0.is_finite() || hud.turrets.iter().any(|t| t.0 == building) { continue; }
            let model = prop.record.get("model").and_then(bfe_content::Value::as_str).unwrap();
            let matrix: [f64; 16] = std::array::from_fn(|i| prop.record.get("matrix").unwrap().at(i).unwrap().as_f64().unwrap());
            let (center, radius) = super::super::hud_target::turret_sphere(models.get(model).and_then(|m| m.get("box")), &matrix);
            let hits = |from: [f64; 3], to: [f64; 3]| {
                let ray = (from, std::array::from_fn(|i| to[i] - from[i]));
                building_body(&mut replay.collision.borrow_mut(), replay.world, -1, ray)
                    .is_some_and(|(body, _)| replay.props().building_for_body(body) == Some(building))
            };
            let row = met.entry(hud.building_classes[building].0.clone()).or_default();
            let around = (0..16).map(|i| (f64::from(i) * std::f64::consts::TAU / 16.).sin_cos());
            let at = |(sin, cos): (f64, f64), side: f64, y: f64| [center[0] + sin * (radius + 3.) + cos * side, center[1] + y, center[2] + cos * (radius + 3.) - sin * side];
            row[0] += 1;
            row[1] += usize::from(around.clone().any(|a| hits(at(a, 0., 0.5), center)));
            // High over it, still inside the ball.
            let high = radius * 0.95;
            row[2] += around.clone().filter(|&a| { let from = at(a, 0., high); hits(from, [center[0], from[1], center[2]]) }).count();
        }
        eprintln!("buildings [placed, met, met high over them]: {met:?}");
        for class in ["hoth_bldg_shieldgenerator", "com_item_healthrecharge"] {
            let [placed, seen, over] = met[class];
            assert!(placed > 0 && seen == placed && over == 0, "{class}: {:?}", met[class]);
        }
    }

    #[test]
    fn walker_team_preview_requires_a_spawn_point_on_the_2005_chassis() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let walker = bfe_content::json::parse(r#"{"base":"commandwalker"}"#).unwrap();
        let empty = bfe_content::json::parse(r#"{"base":"commandwalker","commandPost":{"spawnPoints":[]}}"#).unwrap();
        let valid = bfe_content::json::parse(r#"{"base":"commandwalker","commandPost":{"spawnPoints":[[4,0,3,5]]}}"#).unwrap();
        let ordinary = bfe_content::json::parse(r#"{"base":"walker","commandPost":{"spawnPoints":[[4,0,3,5]]}}"#).unwrap();
        assert!(mobile_spawn_class(Swbf1, &walker));
        assert!(!mobile_spawn_class(Swbf2, &walker));
        assert!(!mobile_spawn_class(Swbf2, &empty));
        assert!(mobile_spawn_class(Swbf2, &valid));
        assert!(!mobile_spawn_class(Swbf2, &ordinary));
    }

    #[test]
    fn a_destroyed_post_shows_no_capture_gauge() {
        let capture = bfe_content::json::parse(r#"{"type":"box","center":[0,0,0],"size":[4,4,4]}"#).unwrap();
        let mut row = [0.; P::WORDS];
        row[P::ACTIVE] = 1.;
        let mut post = Post { id: 1, row, label: String::new(), map: String::new(), region: Some(bfe_content::regions::build_region(&capture)),
            counts: [[0.; PC::WORDS]; 8], count: 0, building: true, seen: None, mobile: None };
        assert!(post.holds([0.5, 0.5, 0.5]));
        assert!(!post.holds([9., 0., 0.]));
        post.row[P::ACTIVE] = 0.;
        assert!(!post.holds([0.5, 0.5, 0.5]));
    }
    #[test]
    fn launcher_marker_uses_simulation_progress_and_hides_while_busy() {
        let mut row = [0.; W::WORDS];
        row[W::LOCK] = 1.;
        row[W::LOCK_TIME] = 1.;
        let mut weapon = bfe_sim::gen::Weapon {
            lock_target_id: 7., lock_generation: 3., lock_elapsed: 0.5,
            throw_time: -1., ..Default::default()
        };
        assert_eq!(weapon_lock(&row, &weapon), Some(Lock { key: (7, 3), progress: 0.5 }));
        weapon.salvos_left = 1.;
        assert!(weapon_lock(&row, &weapon).is_none());
        weapon.salvos_left = 0.; weapon.wait = 0.1;
        assert!(weapon_lock(&row, &weapon).is_none());
        weapon.wait = 0.; weapon.reload_left = 1.;
        assert!(weapon_lock(&row, &weapon).is_none());
        weapon.reload_left = 0.; weapon.lock_target_id = -1.;
        assert!(weapon_lock(&row, &weapon).is_none());
        weapon.lock_target_id = 7.; row[W::LOCK_TIME] = 0.; row[W::MAX_PRESSED] = 2.;
        assert_eq!(weapon_lock(&row, &weapon).unwrap().progress, 0.25);
        row[W::LOCK] = 0.;
        assert!(weapon_lock(&row, &weapon).is_none());
    }

    #[test]
    fn a_2004_bar_shows_only_a_launchers_lock_and_no_ring_without_a_reticle() {
        let mut row = [0.; W::WORDS];
        row[W::LOCK_TIME] = 1.;
        row[W::LOCK_OFF_ANGLE] = 10.;
        let mut weapon = bfe_sim::gen::Weapon { lock_target_id: 7., throw_time: -1., ..Default::default() };
        let shown = |row: &[f64; W::WORDS], weapon: &bfe_sim::gen::Weapon| {
            [true, false].map(|first| lock_bar(first, weapon_lock(row, weapon), weapon))
        };
        // A cannon whose rounds home, then a launcher taking its lock, then at its reload.
        assert_eq!(shown(&row, &weapon), [false, true]);
        row[W::LOCK] = 1.;
        assert_eq!(shown(&row, &weapon), [true, true]);
        weapon.reload_left = 2.;
        assert_eq!(shown(&row, &weapon), [false, true]);
        assert_eq!(swbf1_lock_ring(&row), 0.);
        row[W::RETICLE] = 3.;
        assert_eq!(swbf1_lock_ring(&row), 10.);
    }

    #[test]
    fn a_scope_sharing_its_name_with_an_icon_and_reticle_has_its_own_handle() {
        let mut assets = vec![
            super::Asset { image: None, width: 0., height: 0. },
            super::Asset { image: Some(7), width: 512., height: 512. },
        ];
        let mut weapons = [1, 1, 0].map(|scope| {
            let mut row = [0.; W::WORDS];
            row[W::ICON] = 1.;
            row[W::RETICLE] = 1.;
            super::Weapon { row, channel: 0, scope, scope_name: String::new(), sniper_scope: false, zoom_first_person: false }
        });
        super::separate_scope_assets(&mut weapons, &mut assets);
        assert_eq!(assets.len(), 3);
        assert_eq!(assets[1].image, assets[2].image);
        assert_eq!(weapons.each_ref().map(|w| w.scope), [2, 2, 0]);
        assert!(weapons.iter().all(|w| w.row[W::ICON] == 1. && w.row[W::RETICLE] == 1.));
        assert_eq!(super::scope_assets(&weapons).into_iter().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn only_the_pictures_weapons_name_as_scopes_are_clamped() {
        let weapon = |scope| super::Weapon {
            row: [0.; W::WORDS], channel: 0, scope, scope_name: String::new(), sniper_scope: false, zoom_first_person: false,
        };
        let weapons = [weapon(0), weapon(7), weapon(4), weapon(7)];
        assert_eq!(super::scope_assets(&weapons).into_iter().collect::<Vec<_>>(), [4, 7]);
        assert!(super::scope_assets(&weapons[..1]).is_empty());
    }

    /// The scope as the HUD builds it, sampled on the CPU with the settings the picture is
    /// uploaded with: clear at the centre, black at the outer edges, like the 2004 art.
    #[test]
    fn a_clamped_scope_has_no_line_where_its_quarters_meet() {
        const N: usize = 64;
        let alpha = |x: usize, y: usize| if x < 4 || y < 4 { 104. } else { 0. };
        let sample = |settings: &str, u: f64, v: f64| {
            let settings: Value = serde_json::from_str(settings).unwrap();
            let axis = |at: f64, wrap: &Value| {
                let texel = at * N as f64 - 0.5;
                let pick = |i: i32| match wrap.as_f64() {
                    Some(1000.) => i.rem_euclid(N as i32) as usize,
                    Some(1001.) => i.clamp(0, N as i32 - 1) as usize,
                    other => panic!("{other:?}"),
                };
                let low = texel.floor();
                ([pick(low as i32), pick(low as i32 + 1)], texel - low)
            };
            let ([x0, x1], fx) = axis(u, &settings["wrapS"]);
            let ([y0, y1], fy) = axis(v, &settings["wrapT"]);
            (alpha(x0, y0) * (1. - fx) + alpha(x1, y0) * fx) * (1. - fy) + (alpha(x0, y1) * (1. - fx) + alpha(x1, y1) * fx) * fy
        };
        let mut hud = bfe_render::hud_model::HudModel::new();
        hud.assets[9].texture = 9;
        hud.assets[9].ready = true;
        hud.input[H::HEIGHT] = 768.;
        hud.input[H::SCOPE] = 9.;
        hud.build(0);
        // Every quarter puts the picture's far corner, u and v 1, at the screen's centre.
        assert_eq!((hud.batch.draws[0].texture, hud.batch.draws[0].count), (9, 4 * 6));
        let far = |uv: &[f32]| uv.as_chunks::<2>().0.iter().filter(|uv| **uv == [1., 1.]).count();
        assert_eq!(far(&hud.batch.uv[..4 * 4 * 2]), 4);
        // The last pixel before the centre of a quarter `pixels` wide.
        let line = |clamped: bool, pixels: f64| {
            let settings = crate::scene::image_sampling(1., false, clamped);
            let edge = 1. - 0.5 / pixels;
            [sample(&settings, edge, 0.5), sample(&settings, 0.5, edge)]
        };
        for scale in [1.25, 1.875, 3.75] {
            let pixels = N as f64 * scale;
            assert!(line(false, pixels).iter().all(|&a| a > 5.), "the repeating picture shows the line");
            assert_eq!(line(true, pixels), [0., 0.]);
        }
        // The outer edge keeps its darkness.
        let settings = crate::scene::image_sampling(1., false, true);
        assert_eq!(sample(&settings, 0., 0.), 104.);
    }

    #[test]
    fn clamping_changes_only_the_edges_of_an_image() {
        for anisotropy in [1., 16.] {
            for compressed in [false, true] {
                let parsed = |clamped| -> Value { serde_json::from_str(&crate::scene::image_sampling(anisotropy, compressed, clamped)).unwrap() };
                let (plain, mut clamped) = (parsed(false), parsed(true));
                assert_eq!((&plain["wrapS"], &plain["wrapT"]), (&1000.into(), &1000.into()));
                assert_eq!((&clamped["wrapS"], &clamped["wrapT"]), (&1001.into(), &1001.into()));
                assert_eq!(plain["mipmaps"], !compressed);
                assert_eq!((&plain["min"], &plain["mag"]), (&1008.into(), &1006.into()));
                for key in ["wrapS", "wrapT"] {
                    clamped[key] = 1000.into();
                }
                assert_eq!(plain, clamped);
            }
        }
    }

    #[test]
    fn raster_hud_upgrades_pixels_without_scaling_layout_and_falls_back() {
        let root = std::env::temp_dir().join(format!("bfe-hud-atlas-{}", std::process::id()));
        std::fs::create_dir_all(root.join("common/raster-hud")).unwrap();
        for (path, width, height) in [("common/icon.png", 2, 3), ("common/raster-hud/icon.png", 8, 12)] {
            let file = std::fs::File::create(root.join(path)).unwrap();
            let mut encoder = png::Encoder::new(file, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header().unwrap().write_image_data(&vec![255; (width * height * 4) as usize]).unwrap();
        }
        let mut textures = bfe_content_native::textures::Library::new(&root, false, 1024, 0).unwrap();
        let mut raster = serde_json::json!({"scale":4,"textures":{"icon.png":{"file":"icon.png","width":2,"height":3}}});
        let upgraded = Asset::load(&mut textures, "common/icon.png", &raster).unwrap();
        assert_eq!((upgraded.width, upgraded.height), (2., 3.));
        let image = &textures.images[upgraded.image.unwrap()];
        assert_eq!((image.width, image.height), (8, 12));
        raster["textures"]["icon.png"]["width"] = 3.into();
        for manifest in [raster, Value::Null] {
            let original = Asset::load(&mut textures, "common/icon.png", &manifest).unwrap();
            assert_eq!((original.width, original.height), (2., 3.));
            let image = &textures.images[original.image.unwrap()];
            assert_eq!((image.width, image.height), (2, 3));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flight_prompts_follow_the_pilot_checkpoint_and_refusal() {
        let mut own = super::super::receiver::Own {
            alive: true,
            mount_kind: k::VEHICLE,
            mount: Some((7, 2, 0)),
            flight: Some(bfe_sim::gen::FlightState::Landed as u8),
            ..Default::default()
        };
        assert_eq!(flight_status(&own), [1., 1., 0., 0.]);
        own.flight = Some(bfe_sim::gen::FlightState::Flying as u8);
        own.flight_can_land = true;
        own.flight_warning = bfe_sim::flight::Message::TooFast as u8;
        assert_eq!(flight_status(&own), [1., 2., 3., 1.]);
        own.mount = Some((7, 2, 1));
        assert_eq!(flight_status(&own), [0.; 4]);
    }

    #[test]
    fn a_jetpack_bar_is_red_under_its_border_and_pulses_while_jetting() {
        assert_eq!(second_look(false, true), 0.);
        assert_eq!(second_look(false, false), 0.);
        assert_eq!(second_look(true, false), 1.);
        assert_eq!(second_look(true, true), 2.);
    }

    #[test]
    fn a_lock_is_measured_from_the_aim_point_under_the_reticle() {
        let mut view = crate::scene::View {
            values: [0.; bfe_render::shader::FRAME_FLOATS],
        };
        view.values[16..32].copy_from_slice(&three::Matrix4::default().elements);
        let aim = [0., 0., -1024.];
        // 5 m beside a target 100 m out: about 2.9 degrees, inside a 10
        // degree release cone; 30 m beside it: about 16.7 degrees, outside.
        let near = off_aim(&view, aim, [5., 0., -100.], 0.).unwrap();
        let far = off_aim(&view, aim, [30., 0., -100.], 0.).unwrap();
        assert!((near - 2.862).abs() < 0.01, "{near}");
        assert!((far - 16.699).abs() < 0.01, "{far}");
        assert_eq!(off_aim(&view, aim, [0., 0., 10.], 0.), None);
        // The 2004 cone reaches a hull 7 m about its middle: beside it by 9 m at 15 m out the
        // ball starts 2 m off the line, 2/15 of a radian as that cone widens; the line through the ball is 0.
        let hull = off_aim(&view, aim, [9., 0., -15.], 7.).unwrap();
        assert!((hull - 7.639).abs() < 0.01, "{hull}");
        assert_eq!(off_aim(&view, aim, [5., 0., -15.], 7.), Some(0.));
    }

    #[test]
    fn aim_anchor_projects_into_screen_fractions_and_hides_behind_camera() {
        let mut view = crate::scene::View {
            values: [0.; bfe_render::shader::FRAME_FLOATS],
        };
        view.values[0] = 1.;
        view.values[5] = 2.;
        view.values[16..32].copy_from_slice(&three::Matrix4::default().elements);
        assert_eq!(aim_anchor(&view, [0., 0., -100.]), Some([0.5, 0.5]));
        assert_eq!(aim_anchor(&view, [0., 25., -100.]), Some([0.5, 0.25]));
        assert_eq!(aim_anchor(&view, [0., -25., -100.]), Some([0.5, 0.75]));
        assert_eq!(aim_anchor(&view, [50., 0., -100.]), Some([0.75, 0.5]));
        assert_eq!(aim_anchor(&view, [0., 0., 100.]), None);
        let pilot = |point| super::Aim { point, project_x: true, detached_pilot: true };
        for enhanced in [false, true] {
            for z in [0., 0.001, 100.] {
                assert_eq!(pilot([1., 0., z]).anchor(&view, enhanced), None);
            }
            assert_eq!(pilot([0., 1., -1e-12]).anchor(&view, enhanced), None);
        }
        for side in [-1., 1.] {
            let aim = pilot([side, 0., -1e-12]);
            assert_eq!(aim.anchor(&view, true), None);
            assert_eq!(aim.anchor(&view, false), Some([0.5, 0.5]));
            let gunner = super::Aim { detached_pilot: false, ..pilot([side, 0., -2.]) };
            assert_eq!(gunner.anchor(&view, false), Some([0.5 + side * 0.25, 0.5]));
        }
    }

    #[test]
    fn a_soldier_who_boards_between_corrections_leaves_the_reticle_at_once() {
        use crate::online::{hud_target::Marked, space_receiver::tests::seat_unit};
        let mut receiver = Box::new(Receiver::new(Value::Null));
        receiver.corrections = 7;
        let mut hud = Hud::empty_for_test();
        let mut input = vec![0.; H::TARGET_RELATION + 1];
        assert!(hud.target_due(&receiver, &mut input), "a new correction");
        // What that search found, kept until the next correction.
        let unit = Hovered { key: (3, 1), kind: k::SOLDIER, source: 0, team: 2, health: 80., relation: 2., shield: None };
        let hold = |hud: &mut Hud, input: &mut [f64], unit: Hovered| {
            hud.hover_target = Some(unit);
            hud.marked = Some(Marked { target: unit, point: [0.; 3], radius: 1., max_health: None });
            (hud.reticle_relation, input[H::TARGET_RELATION]) = (2., 2.);
        };
        let shown = |hud: &Hud, input: &[f64]| (hud.hover_target.is_some(), hud.marked.is_some(), hud.reticle_relation, input[H::TARGET_RELATION]);
        let (kept, gone) = ((true, true, 2., 2.), (false, false, 4., 4.));
        hold(&mut hud, &mut input, unit);
        assert!(!hud.target_due(&receiver, &mut input));
        assert_eq!(shown(&hud, &input), kept, "on foot");
        seat_unit(&mut receiver, 3, true);
        assert!(!hud.target_due(&receiver, &mut input));
        assert_eq!(shown(&hud, &input), kept, "at a chair he is still drawn");
        seat_unit(&mut receiver, 3, false);
        assert!(!hud.target_due(&receiver, &mut input), "no correction came with the seats");
        assert_eq!(shown(&hud, &input), gone, "aboard a craft");
        // A vehicle's own id can equal his unit's.
        hold(&mut hud, &mut input, Hovered { kind: k::VEHICLE, ..unit });
        assert!(!hud.target_due(&receiver, &mut input));
        assert_eq!(shown(&hud, &input), kept, "a vehicle of the same number");
        receiver.corrections += 1;
        assert!(hud.target_due(&receiver, &mut input));
    }

    #[test]
    fn weapon_art_resolves_from_the_admitted_side_catalog() {
        let Some(root) = std::env::var_os("BFE_CONTENT_DIR") else {
            return;
        };
        let mut loader = bfe_content_native::loader::Loader::new(root, bfe_family::GameFamily::Swbf1);
        loader.compressed = false;
        let mut content = loader.load("nab2", "map=nab2&side=rep&seed=1").unwrap();
        let defs = content.defs().unwrap();
        let class = defs
            .classes
            .iter()
            .find(|class| defs.names.text(class.name) == "rep_inf_clone_trooper")
            .unwrap();
        let weapon_ids = class.weapons.clone();
        let prepared = Prepared::new(&mut content).unwrap();
        // Exercise the complete cold path: definitions name HUD art, the
        // side catalog resolves it, and decoded images back the weapon rows.
        // Panels/ammo can work even when every art handle is unready.
        for field in [W::ICON, W::RETICLE] {
            let mut named = 0;
            for &weapon_id in &weapon_ids {
                let id = prepared.weapons[weapon_id].row[field] as usize;
                if id == 0 {
                    continue;
                }
                named += 1;
                let asset = &prepared.assets[id];
                assert!(
                    asset.image.is_some(),
                    "unresolved weapon HUD asset {id}: {:?}",
                    prepared
                        .names
                        .iter()
                        .find(|(_, value)| **value == id as u32)
                        .map(|(name, _)| name)
                );
                assert!(asset.width > 0. && asset.height > 0.);
            }
            assert!(named > 0, "fixture did not exercise weapon art");
        }
    }
}

struct HudWeaponFields {
    scope_asset: String,
    scope_name: String,
    sniper_scope: bool,
    zoom_first_person: bool,
    stats: [(usize, f64); 10],
    channel: usize,
}

const HUD_WEAPON_STAT_KEYS: [(usize, &str); 10] = [
    (W::LOCK_TIME, "LockTime"),
    (W::MAX_PRESSED, "MaxPressedTime"),
    (W::RELOAD_TIME, "ReloadTime"),
    (W::HEAT_PER_SHOT, "HeatPerShot"),
    (W::ROUNDS_PER_CLIP, "RoundsPerClip"),
    (W::SHOT_DELAY, "ShotDelay"),
    (W::LOCK_OFF_ANGLE, "LockOffAngle"),
    (W::STILL_SPREAD, "StandStillSpread"),
    (W::YAW_SPREAD, "YawSpread"),
    (W::PITCH_SPREAD, "PitchSpread"),
];

fn read_hud_weapon_fields_released(d: &serde_json::Value, mounted_channel: Option<usize>) -> HudWeaponFields {
    let scope_asset = d["ScopeTexture"].as_str().unwrap_or("").to_string();
    let zoom_first_person = d["ZoomFirstPerson"]
        .as_bool()
        .unwrap_or_else(|| d["ZoomFirstPerson"].as_f64().unwrap_or(0.) != 0.);
    let stats = HUD_WEAPON_STAT_KEYS.map(|(at, key)| (at, d[key].as_f64().unwrap_or(0.)));
    let channel = mounted_channel
        .unwrap_or_else(|| {
            d["channel"]
                .as_u64()
                .or_else(|| d["channel"].as_f64().map(|n| n as u64))
                .unwrap_or(0) as usize
        })
        .min(1);
    HudWeaponFields {
        scope_asset,
        scope_name: String::new(),
        sniper_scope: false,
        zoom_first_person,
        stats,
        channel,
    }
}

/// Degrees off the aim at which a soldier's 2005 launcher loses its lock (a
/// cosine of 0.9).
const HAND_LOCK_ANGLE: f64 = 25.841_932_763_167_126;

fn read_hud_weapon_fields_swbf2(d: &serde_json::Value, mounted_channel: Option<usize>) -> HudWeaponFields {
    let scope_name = d["ScopeTexture"].as_str().unwrap_or("").to_ascii_lowercase();
    let sniper_scope = json_num(&d["SniperScope"]) != 0.;
    let zoom_first_person = json_num(&d["ZoomFirstPerson"]) != 0.;
    let mut stats = HUD_WEAPON_STAT_KEYS.map(|(at, key)| (at, json_num(&d[key])));
    // A soldier's 2005 launcher keeps its lock inside one fixed cone; the
    // angles in its data are the bots'.
    if mounted_channel.is_none() {
        for (at, value) in &mut stats {
            if *at == W::LOCK_OFF_ANGLE {
                *value = HAND_LOCK_ANGLE;
            }
        }
    }
    let channel = mounted_channel
        .unwrap_or_else(|| json_num(&d["channel"]).max(0.) as usize)
        .min(1);
    HudWeaponFields {
        scope_asset: scope_name.clone(),
        scope_name,
        sniper_scope,
        zoom_first_person,
        stats,
        channel,
    }
}

fn read_hud_weapon_fields_for_family(
    family: bfe_family::GameFamily,
    d: &serde_json::Value,
    mounted_channel: Option<usize>,
) -> HudWeaponFields {
    match family {
        bfe_family::GameFamily::Swbf1 => read_hud_weapon_fields_released(d, mounted_channel),
        bfe_family::GameFamily::Swbf2 => read_hud_weapon_fields_swbf2(d, mounted_channel),
    }
}

fn seat_position_key(record: &bfe_content::Value) -> &str {
    record
        .get("position")
        .or_else(|| {
            record
                .get("settings")
                .and_then(|s| s.get("da1b8c0c").or_else(|| s.get("VehiclePosition")))
        })
        .and_then(bfe_content::Value::as_str)
        .unwrap_or("")
}

#[cfg(test)]
mod occupancy_tests;

#[cfg(test)]
pub(super) mod heading_tests {
    use super::heading;
    use crate::online::receiver::Own;

    #[test]
    fn seat_position_prefers_exported_plural_key_over_settings() {
        let swbf2_seat = bfe_content::json::parse(
            r#"{"position":"common.vehiclepositions.gunner","settings":{"VehiclePosition":"common.vehicleposition.gunner"}}"#,
        )
        .unwrap();
        assert_eq!(super::seat_position_key(&swbf2_seat), "common.vehiclepositions.gunner");

        let swbf1_seat = bfe_content::json::parse(
            r#"{"settings":{"da1b8c0c":"common.vehiclepositions.pilot"}}"#,
        )
        .unwrap();
        assert_eq!(super::seat_position_key(&swbf1_seat), "common.vehiclepositions.pilot");
    }

    #[test]
    fn vehicle_weapon_loadout_trims_name_falls_back_icon_and_reads_display_refire() {
        use crate::online::mission::Loadout;
        let missile = bfe_content::json::parse(
            r#"{"displayName":"Concussion Missile ","base":"launcher","HUDTag":"hud_concussion_missile","ReticuleTexture":"reticule_00","RoundsPerClip":"6"}"#,
        )
        .unwrap();
        let out = Loadout::of(&missile);
        assert_eq!(out.name.as_str(), "Concussion Missile");
        assert_eq!(out.icon.as_str(), "hud_concussion_missile");
        assert_eq!(out.reticle.as_str(), "reticule_00");
        assert_eq!(out.rounds, 6.);
        assert!(out.display_refire);

        let cannon = bfe_content::json::parse(
            r#"{"displayName":"Blaster Cannon","HUDModel":"hud_cannon_fallback","DisplayRefire":"0"}"#,
        )
        .unwrap();
        let out = Loadout::of(&cannon);
        assert_eq!(out.icon.as_str(), "hud_cannon_fallback");
        assert!(!out.display_refire);
    }

    #[test]
    fn the_minimap_heading_follows_the_view_except_in_a_recon_droid_or_a_plain_seat() {
        let foot = Own { yaw: 0.5, ..Default::default() };
        assert_eq!(heading(&foot, false, 0.7), 0.7);
        // A recon droid: the yaw the server gave the droid, not the soldier's look preview.
        let droid = Own { yaw: 0.5, remote: Some((3, 1, 2)), remote_yaw: 1.9, ..Default::default() };
        assert_eq!(heading(&droid, false, 0.7), 1.9);
        // A seat without a shown aim keeps the body's yaw; a predicted hull's pilot has the view's.
        let seat = Own { yaw: 0.5, mount: Some((8, 1, 1)), ..Default::default() };
        assert_eq!(heading(&seat, false, 0.7), 0.5);
        assert_eq!(heading(&seat, true, 0.7), 0.7);
    }

    #[test]
    fn numeric_weapon_fields_parse_from_json_strings_and_booleans() {
        use super::json_num;
        assert_eq!(json_num(&serde_json::json!("1")), 1.);
        assert_eq!(json_num(&serde_json::json!("0")), 0.);
        assert_eq!(json_num(&serde_json::json!("0.65")), 0.65);
        assert_eq!(json_num(&serde_json::json!(true)), 1.);
        assert_eq!(json_num(&serde_json::json!(false)), 0.);
        assert_eq!(json_num(&serde_json::json!(42.5)), 42.5);
        assert_eq!(json_num(&serde_json::json!("invalid")), 0.);
    }

    #[test]
    fn a_sight_shows_zoomed_through_the_eyes_and_drops_on_zoom_out() {
        let mut hud = empty_hud();
        hud.weapons.push(super::Weapon {
            row: [0.; super::W::WORDS], channel: 0, scope: 0,
            scope_name: "weapon_scope2".into(), sniper_scope: false, zoom_first_person: false,
        });
        hud.scope_weapon = Some(0);
        // Unzoomed, and zoomed from the chase camera: no sight.
        assert_eq!(hud.active_scope(), None);
        hud.scoped = true;
        assert_eq!(hud.active_scope(), None);
        // The same zoom through the soldier's own eyes: the launcher sight.
        hud.scope_view = true;
        assert_eq!(hud.active_scope(), Some("weapon_scope2"));
        // Zooming back out drops it again.
        hud.scoped = false;
        assert_eq!(hud.active_scope(), None);
        // A weapon that forces the eye view shows its sight once the camera is at the eyes. A class
        // without first-person arms keeps the chase camera: no sight over the soldier's back.
        hud.scoped = true;
        hud.scope_view = false;
        hud.zoom_first_person = true;
        assert_eq!(hud.active_scope(), None);
        hud.scope_view = true;
        assert_eq!(hud.active_scope(), Some("weapon_scope2"));
    }

    #[test]
    fn sniper_scope_falls_back_to_default_texture_when_scope_texture_omitted() {
        use super::resolve_scope_texture;
        assert_eq!(resolve_scope_texture("weapon_scope3", true), Some("weapon_scope3"));
        assert_eq!(resolve_scope_texture("weapon_scope4", false), Some("weapon_scope4"));
        assert_eq!(resolve_scope_texture("", true), Some("weapon_scope2"));
        assert_eq!(resolve_scope_texture("", false), None);
    }

    #[test]
    fn hud_weapon_readers_keep_released_2004_rules_on_odd_inputs() {
        use super::read_hud_weapon_fields_for_family;
        let odd = serde_json::json!({
            "ScopeTexture": "Scope_Upper",
            "SniperScope": "1",
            "ZoomFirstPerson": "1",
            "ShotDelay": "0.75",
            "channel": "1"
        });
        let swbf1 = read_hud_weapon_fields_for_family(bfe_family::GameFamily::Swbf1, &odd, None);
        assert_eq!(swbf1.scope_asset, "Scope_Upper");
        assert!(!swbf1.zoom_first_person);
        assert!(!swbf1.sniper_scope);
        assert_eq!(swbf1.stats[5].1, 0.);
        assert_eq!(swbf1.channel, 0);

        let swbf2 = read_hud_weapon_fields_for_family(bfe_family::GameFamily::Swbf2, &odd, None);
        assert_eq!(swbf2.scope_asset, "scope_upper");
        assert!(swbf2.zoom_first_person);
        assert!(swbf2.sniper_scope);
        assert_eq!(swbf2.stats[5].1, 0.75);
        assert_eq!(swbf2.channel, 1);
        // Only a soldier's launcher locks inside the fixed cone.
        let cone = |mounted| {
            let fields = super::read_hud_weapon_fields_swbf2(&serde_json::json!({ "LockOffAngle": "10" }), mounted);
            fields.stats.iter().find(|(at, _)| *at == super::W::LOCK_OFF_ANGLE).unwrap().1
        };
        assert!((cone(None).to_radians().cos() - 0.9).abs() < 1e-12);
        assert_eq!(cone(Some(0)), 10.);
    }

    #[test]
    fn a_post_warns_only_while_an_attacking_team_is_present() {
        use super::{Post, P, PC};
        let mut post = Post { id: 1, row: [0.; P::WORDS], label: String::new(), map: String::new(),
            region: None, counts: [[0.; PC::WORDS]; 8], count: 2, building: false, seen: None, mobile: None };
        post.row[P::ACTIVE] = 1.;
        post.row[P::TEAM] = 1.;
        post.counts[0][PC::TEAM] = 1.;
        post.counts[1][PC::TEAM] = 2.;
        post.counts[1][PC::COUNT] = 1.;
        assert_eq!(post.map_attacker(), None);
        post.row[P::NEUTRALIZE] = 0.2;
        assert_eq!(post.map_attacker(), Some(2));
        post.row[P::TEAM] = 0.;
        post.row[P::NEUTRALIZE] = 0.;
        post.row[P::TOWARD] = 2.;
        post.row[P::PROGRESS] = 0.4;
        assert_eq!(post.map_attacker(), Some(2));
        post.counts[1][PC::COUNT] = 0.;
        assert_eq!(post.map_attacker(), None, "progress can remain when everyone leaves");
        post.counts[0][PC::COUNT] = 1.;
        assert_eq!(post.map_attacker(), Some(1), "reversing the previous team's progress");
        post.row[P::CONTESTED] = 1.;
        post.counts[1][PC::COUNT] = 1.;
        assert_eq!(post.map_attacker(), None, "neutral capture paused");
        post.row[P::TEAM] = 1.;
        post.row[P::PROGRESS] = 0.;
        assert_eq!(post.map_attacker(), None);
    }

    #[test]
    fn the_capture_icon_shows_the_post_the_soldier_stands_in_while_his_team_does_not_hold_it() {
        use super::{Post, P, PC};
        let mut hud = empty_hud();
        let capture = bfe_content::json::parse(r#"{"type":"box","center":[0,0,0],"size":[4,4,4]}"#).unwrap();
        let mut row = [0.; P::WORDS];
        row[P::ACTIVE] = 1.;
        row[P::TEAM] = 2.;
        row[P::NEUTRALIZE] = 0.25;
        hud.posts.push(Post { id: 1, row, label: String::new(), map: String::new(), region: Some(bfe_content::regions::build_region(&capture)),
            counts: [[0.; PC::WORDS]; 8], count: 0, building: false, seen: None, mobile: None });
        let inside = [0.5, 0.5, 0.5];
        // An enemy post drains its owner's colour as he neutralises it; outside it, or in his own post, nothing.
        assert_eq!(hud.capture_gauge(1, inside), Some((0.25, 2, None)));
        assert_eq!(hud.capture_gauge(1, [9., 0., 0.]), None);
        assert_eq!(hud.capture_gauge(2, inside), None);
        // A neutral post fills from the bottom in the colour of the team taking it.
        let post = &mut hud.posts[0];
        post.row[P::TEAM] = 0.;
        post.row[P::TOWARD] = 1.;
        post.row[P::PROGRESS] = 0.75;
        assert_eq!(hud.capture_gauge(1, inside), Some((0.25, 1, None)));
        // Another team in it too: that team, for the flashing part.
        let post = &mut hud.posts[0];
        post.row[P::CONTESTED] = 1.;
        post.count = 2;
        post.counts[0][PC::TEAM] = 1.;
        post.counts[0][PC::COUNT] = 1.;
        post.counts[1][PC::TEAM] = 2.;
        post.counts[1][PC::COUNT] = 3.;
        assert_eq!(hud.capture_gauge(1, inside), Some((0.25, 1, Some(2))));
        // A destroyed post shows none.
        hud.posts[0].row[P::ACTIVE] = 0.;
        assert_eq!(hud.capture_gauge(1, inside), None);
    }

    #[test]
    fn hover_health_uses_the_placed_guns_damage_scale() {
        use super::{k, Hovered, Receiver};
        let mut hud = empty_hud();
        hud.max_health = vec![63., 320.];
        hud.buildings = vec![(f64::INFINITY, 0), (18., 0)];
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.insert_swbf2_max_health(7, 2, 4000);
        let target = |kind, source| Hovered { key: (7, 2), kind, source, team: 2, health: 9., relation: 2., shield: None };
        assert_eq!(hud.target_max_health(&receiver, target(k::TURRET, 1)), Some(18.));
        assert_eq!(hud.target_max_health(&receiver, target(k::VEHICLE, 1)), Some(320.));
        assert_eq!(hud.target_max_health(&receiver, target(k::TURRET, 0)), None);
        assert_eq!(hud.target_max_health(&receiver, target(k::TURRET, 2)), None);
    }

    #[test]
    fn a_struck_building_has_its_current_team_and_health() {
        use super::Receiver;
        let mut hud = empty_hud();
        hud.buildings = vec![(20_000., 0), (f64::INFINITY, 0)];
        hud.building_classes = vec![("post".to_owned(), 2), ("scenery".to_owned(), 0)];
        assert!(hud.struck(0, [0.; 3]).is_none(), "no state yet");
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut sink = bfe_render::hud_model::HudModel::new();
        let mut told = |hud: &mut super::Hud, id: usize, state: &[u8]| {
            use bfe_presentation::network_layout::net_record as r;
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = f64::from(super::k::SUMMARY);
            row[r::ID] = f64::from(super::super::hud_feed::BUILDING_STATE_ID) + id as f64;
            row[r::SCHEMA] = 7.;
            receiver.publications.clear();
            receiver.publications.push(&row, state);
            hud.feed.frame(&mut sink, &receiver, &super::super::radar::Teams::default());
        };
        let read = |hud: &super::Hud, at| hud.struck(at, [0.; 3]).map(|s| (s.team, s.health));
        told(&mut hud, 0, br#"[0,"built",12000,2,null,0,0,0,0,false,false]"#);
        assert_eq!(read(&hud, 0), Some((2, 12_000.)));
        told(&mut hud, 0, br#"[0,"built",11000,1,null,0,0,0,0,false,false]"#);
        assert_eq!(read(&hud, 0), Some((1, 11_000.)), "the mission gave it to the other side");
        told(&mut hud, 0, br#"[0,"destroyed",0,1,null,0,0,0,0,false,false]"#);
        assert_eq!(read(&hud, 0), None, "wreck");
        told(&mut hud, 1, br#"[1,"built",null,0,null,0,0,0,0,false,false]"#);
        assert_eq!(read(&hud, 1), None, "cannot be hurt");
    }

    #[test]
    fn a_droideka_target_gives_its_shield_only_while_it_is_up() {
        use super::{k, Hovered};
        let mut hud = empty_hud();
        hud.shield_max = vec![0., 3000.];
        let target = |shield| Hovered { key: (7, 2), kind: k::DROIDEKA, source: 1, team: 2, health: 550., relation: 2., shield };
        assert_eq!(hud.target_shield(target(Some(1500.))), Some((1500., 3000.)));
        assert_eq!(hud.target_shield(target(Some(4000.))), Some((3000., 3000.)), "clamped to MaxShield");
        assert_eq!(hud.target_shield(target(Some(0.))), None, "a spent shield gives the health again");
        assert_eq!(hud.target_shield(target(None)), None, "shield down");
        assert_eq!(hud.target_shield(Hovered { source: 0, ..target(Some(1500.)) }), None, "a class with no shield");
    }

    #[test]
    fn in_space_the_ship_round_the_player_does_not_hide_what_he_looks_at() {
        use super::{k, Hovered, Receiver};
        use crate::local::space::{Counts, History};
        let mut hud = empty_hud();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        for (kind, in_space) in [(k::TURRET, false), (k::SOLDIER, true), (k::VEHICLE, true)] {
            hud.hover_target = Some(Hovered { key: (7, 2), kind, source: 0, team: 0, health: 65_535., relation: 0., shield: None });
            receiver.space = None;
            assert!(hud.panel_hover(&receiver).is_some(), "on the ground");
            receiver.space = Some(History::new(Counts::default()));
            assert_eq!(hud.panel_hover(&receiver).is_some(), in_space, "{kind}");
        }
    }

    #[test]
    fn reticle_and_hover_follow_the_scripted_maximum_for_one_unit_life() {
        use super::{k, Hovered, Receiver};
        let mut hud = empty_hud();
        hud.max_health = vec![0., 150.];
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.insert_swbf2_max_health(7, 2, 4000);
        for kind in [k::SOLDIER, k::DROIDEKA] {
            let target = Hovered { key: (7, 2), kind, source: 1, team: 2, health: 2000., relation: 2., shield: None };
            assert_eq!(hud.enemy_bar(&receiver, target).0, 0.5);
            assert_eq!(hud.target_max_health(&receiver, target), Some(4000.));
            for key in [(7, 3), (8, 2)] {
                let other = Hovered { key, health: 75., ..target };
                assert_eq!(hud.enemy_bar(&receiver, other).0, 0.5);
                assert_eq!(hud.target_max_health(&receiver, other), Some(150.));
            }
        }
    }

    // The server's flag speaks for its own side and reaches every player as it is. Each player's label
    // follows the clock of his own side, whichever side the server's is.
    #[test]
    fn the_post_countdown_reads_victory_or_defeat_from_the_players_own_side() {
        let mut hud = empty_hud();
        let mut receiver = super::Receiver::new(serde_json::Value::Null);
        receiver.own.team = 1;
        for stranded in [1usize, 2] {
            for servers in [1usize, 2] {
                hud.teams[1][2] = 20.;
                hud.teams[2][2] = 20.;
                hud.teams[stranded][2] = 12.25;
                (hud.countdown, hud.losing) = (12.25, stranded == servers);
                assert_eq!(hud.end_countdown(&receiver, 0), None, "no team selected");
                for team in [1u8, 2] {
                    assert_eq!(hud.end_countdown(&receiver, team), Some((12, usize::from(team) == stranded)));
                    assert_eq!(hud.losing(team), usize::from(team) == stranded, "team {team}, {stranded} without a post, server's side {servers}");
                }
            }
        }
    }

    #[test]
    fn a_visible_system_uses_its_current_owner_and_mission_health() {
        use crate::local::space::{Frame, System};
        let mut hud = empty_hud();
        hud.buildings = vec![(700., 0)];
        hud.building_classes = vec![("relay".to_owned(), 2)];
        let mut frame = Frame::default();
        assert!(hud.building_target(&frame, 0, None).is_none());
        frame.systems.push(System {
            building: 0, generation: 4, team: 1, alive: true, health: 12., max_health: 24.,
            shield: 0., max_shield: 0.,
        });
        let id = super::super::hud_feed::BUILDING_STATE_ID;
        assert_eq!(hud.building_target(&frame, 0, None), Some(super::BuildingTarget { id, team: 1, value: 12., maximum: 24., shielded: false }));
        // With its shield up the panel gives the shield, not the hull.
        (frame.systems[0].shield, frame.systems[0].max_shield) = (5., 40.);
        assert_eq!(hud.building_target(&frame, 0, None), Some(super::BuildingTarget { id, team: 1, value: 5., maximum: 40., shielded: true }));
        frame.systems[0].shield = 0.;
        assert!(!hud.building_target(&frame, 0, None).unwrap().shielded);
        frame.systems[0].alive = false;
        assert!(hud.building_target(&frame, 0, None).is_none());
    }

    pub(in crate::online) fn empty_hud() -> super::Hud {
        super::Hud {
            loadouts: Vec::new(),
            weapons: Vec::new(),
            mounts: Vec::new(),
            remotes: Vec::new(),
            size: [0, 0],
            quads: 0,
            frames: 0,
            teams: [[0.; 4]; 8],
            health_subject: None,
            radar: super::super::radar::Teams::default(),
            map: None,
            posts: Vec::new(),
            max_health: Vec::new(),
            unit_defs: Vec::new(),
            countdown: 0.,
            spawn_countdown: super::SpawnCountdown::default(),
            losing: false,
            over: false,
            game_over: false,
            finished: false,
            loser: 0,
            end_labels: [0, 0],
            names: std::collections::HashMap::new(),
            map_icons: Vec::new(),
            strings: std::collections::HashMap::new(),
            class_meta: Vec::new(),
            jet_threshold: Vec::new(),
            post_meta: Vec::new(),
            space_posts: Vec::new(),
            record_names: super::RecordNames::default(),
            own_summary: super::HudOwnSummary::default(),
            auto_build: false,
            flight_key: String::new(),
            use_key: String::new(),
            scope: 0,
            scope_weapon: None,
            sharp: None,
            enhanced_reticle: true,
            zoom_first_person: false,
            scoped: false,
            scope_view: false,
            gun_scope: None,
            sight: Default::default(),
            reticle_at: [0., 0.],
            reticle_visible: false,
            reticle_ray: None,
            reticle_relation: 0.,
            hover_target: None,
            lock_target: None,
            marked: None,
            aimed_space: None,
            feed: super::super::hud_feed::Feed::new(super::super::hud_feed::Tables::default()),
            team_names: Default::default(),
            post_changes: Vec::new(),
            targets: super::super::hud_target::Targets::new(Vec::new(), Vec::new()),
            reticles: Vec::new(),
            target_icons: Vec::new(),
            aimed: [None, None],
            locks: [None, None],
            seat_weapons: [None, None],
            gunner_yaw: None,
            recon: None,
            infantry_weapons: 0,
            no_enter: Vec::new(),
            enterable_mount: None,
            corrected: 0,
            craft_classes: Vec::new(),
            craft: None,
            score: None,
            shield_max: Vec::new(),
            shield_icon: 0,
            buildings: Vec::new(),
            building_classes: Vec::new(),
            repair_icon: 0,
            end_picture: 0,
        }
    }

    #[test]
    fn ground_seat_uses_the_vehicle_quaternion_heading_as_it_turns() {
        use super::{k, r, Holder, Receiver};
        let mut hud = empty_hud();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.alive = true;
        receiver.own.id = 1.;
        receiver.own.mount = Some((7, 2, 0));
        receiver.own.mount_kind = k::VEHICLE;

        for yaw in [0.0_f64, 1.25, -2.1, 2.85] {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::VEHICLE as f64;
            row[r::ID] = 7.;
            row[r::GENERATION] = 2.;
            row[r::SEAT_COUNT] = 2.;
            row[r::HEALTH] = 800.;
            // Vehicle records leave r::YAW at 0 and publish orientation via quaternion.
            row[r::YAW] = 0.;
            let mut q = three::Quaternion::default();
            q.set_from_euler(&three::Euler::new(0.12, yaw, -0.08, three::EulerOrder::YXZ));
            row[r::QUATERNION] = q.x;
            row[r::QUATERNION + 1] = q.y;
            row[r::QUATERNION + 2] = q.z;
            row[r::QUATERNION + 3] = q.w;
            receiver.insert_fact(k::VEHICLE, row);

            let seat = hud.ground_seat(&receiver).expect("seated in ground vehicle");
            let expected = super::super::hulls::hull_heading(&row);
            assert!((seat.yaw - expected).abs() < 1e-12, "yaw {yaw}: got {}, expected {expected}", seat.yaw);
            assert!((seat.yaw - yaw).abs() < 1e-9, "yaw {yaw}: got {}", seat.yaw);
            assert_eq!(seat.holders[0], Some(Holder::Own));
        }

        // A 2005 ground hull with a boost shows its energy against its class's bar; one without shows none.
        hud.mounts.push(super::MountHud { kind: k::VEHICLE as f64, source: 0, health: 1000., icon: 0, target_icon: 0, seats: vec![], seat_keys: vec![],
            has_energy: true, energy_bar: 50. });
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::VEHICLE as f64;
        row[r::ID] = 7.;
        row[r::GENERATION] = 2.;
        row[r::SEAT_COUNT] = 2.;
        row[r::POWER] = 20.;
        receiver.insert_fact(k::VEHICLE, row);
        assert_eq!(hud.ground_seat(&receiver).and_then(|s| s.boost), Some(0.4));
        hud.mounts[0].energy_bar = 0.;
        hud.mounts[0].has_energy = false;
        assert_eq!(hud.ground_seat(&receiver).and_then(|s| s.boost), None);

        // A turret whose record has not come, and on foot, return None.
        receiver.own.mount_kind = k::TURRET;
        assert!(hud.ground_seat(&receiver).is_none());
        receiver.own.mount = None;
        assert!(hud.ground_seat(&receiver).is_none());
    }

    #[test]
    fn a_manned_turret_is_a_seat_with_its_health_place_aim_and_weapon() {
        use super::{k, r, Receiver, W};
        let mut hud = empty_hud();
        hud.infantry_weapons = 1;
        hud.weapons.push(super::Weapon { row: [0.; W::WORDS], channel: 0, scope: 0, scope_name: String::new(), sniper_scope: false, zoom_first_person: false });
        let mut turret_row = [0.; W::WORDS];
        turret_row[W::SHOT_DELAY] = 1.5;
        hud.weapons.push(super::Weapon { row: turret_row, channel: 0, scope: 0, scope_name: String::new(), sniper_scope: false, zoom_first_person: false });
        hud.targets = super::super::hud_target::Targets::new(Vec::new(), vec![(0, [99., 0., 99.], 4.), (3, [10., 2., -40.], 4.)]);
        hud.mounts.push(super::MountHud { kind: k::TURRET as f64, source: 0, health: 500., icon: 0, target_icon: 0, seats: vec![], seat_keys: vec![],
            has_energy: false, energy_bar: 0. });
        hud.mounts.push(super::MountHud { kind: k::TURRET as f64, source: 3, health: 4000., icon: 0, target_icon: 0, seats: vec![], seat_keys: vec![],
            has_energy: false, energy_bar: 0. });
        hud.gunner_yaw = Some(1.2);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.alive = true;
        receiver.own.id = 1.;
        receiver.own.position = [1., 2., 3.];
        receiver.own.mount = Some((5, 1, 0));
        receiver.own.mount_kind = k::TURRET;
        let weapon = bfe_sim::gen::Weapon { def: bfe_sim::store::DefId(2), clip: 1., reserve: f64::INFINITY, bottomless: true, ..Default::default() };
        hud.collect_seat_weapons(&receiver, [weapon]);
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::TURRET as f64;
        row[r::ID] = 5.;
        row[r::GENERATION] = 1.;
        row[r::BUILDING] = 3.;
        row[r::HEALTH] = 3000.;
        receiver.insert_fact(k::TURRET, row);
        let seat = hud.ground_seat(&receiver).expect("a manned turret is a seat");
        assert_eq!(seat.hull, (5, 1));
        assert!((seat.health - 0.75).abs() < 1e-12);
        assert_eq!(seat.position, [10., 2., -40.]);
        assert_eq!(seat.yaw, 1.2);
        // One seat, so no seating chart and no seat-change hint; no boost.
        assert_eq!((seat.seats, seat.boost), (0, None));
        assert_eq!(seat.weapons[0].map(|w| w.definition), Some(2));
        // Hostile NaN health and negative/NaN building never produce NaN or match building 0.
        for bad_building in [-1., f64::NAN] {
            let mut bad = row;
            bad[r::ID] = 6.;
            bad[r::BUILDING] = bad_building;
            bad[r::HEALTH] = f64::NAN;
            receiver.insert_fact(k::TURRET, bad);
            receiver.own.mount = Some((6, 1, 0));
            let s = hud.ground_seat(&receiver).expect("hostile turret row still yields finite seat");
            assert_eq!(s.health, 0.);
            assert_eq!(s.position, [1., 2., 3.]);
        }
        // A dead gunner has no seat.
        receiver.own.mount = Some((5, 1, 0));
        receiver.own.alive = false;
        assert!(hud.ground_seat(&receiver).is_none());
    }

    #[test]
    fn repair_health_bar_tracks_vehicle_by_entity_id_across_mismatched_pads_and_variants() {
        use super::{k, r, Receiver};
        let mut hud = empty_hud();
        hud.repair_icon = 99;
        // Class 1 = damaged TIE Bomber (max 2500, icon 11), class 2 = undamaged X-Wing (max 1500, icon 22).
        hud.max_health = vec![0., 2500., 1500.];
        hud.target_icons = vec![0, 11, 22];
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.corrections = 1;
        receiver.own.alive = true;
        receiver.own.id = 7.;
        receiver.own.generation = 2.;

        let vehicle = |id: f64, generation: f64, class: f64, health: f64, state: f64| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::VEHICLE as f64;
            row[r::ID] = id;
            row[r::GENERATION] = generation;
            row[r::CLASS_ID] = class;
            row[r::HEALTH] = health;
            row[r::STATE] = state;
            row
        };
        // Bespin-like layout: damaged TIE Bomber has entity id 15 on pad 1 (health 625 / 2500 = 0.25);
        // undamaged X-Wing has entity id 20 on pad 0 (health 1500 / 1500 = 1.0).
        // A late-activated team variant on pad 1 has entity id 42 (health 1000 / 2500 = 0.40).
        receiver.insert_fact(k::VEHICLE, vehicle(15., 1., 1., 625., 5.));
        receiver.insert_fact(k::VEHICLE, vehicle(20., 1., 2., 1500., 5.));
        receiver.insert_fact(k::VEHICLE, vehicle(42., 1., 1., 1000., 5.));

        let push_lock = |receiver: &mut Receiver, key: &[u8]| {
            let mut state = vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, key.len() as u8];
            state.extend_from_slice(key);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SUMMARY as f64;
            row[r::ID] = 100007.;
            row[r::GENERATION] = 2.;
            row[r::SCHEMA] = 6.;
            receiver.publications.push(&row, &state);
        };
        // Late joiner with no MOUNT publications at all, locking vehicle entity id 15 ("v15").
        push_lock(&mut receiver, b"v15");
        let mut sink = bfe_render::hud_model::HudModel::new();
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((11., 0.25, 1.)));

        // Late-activated second variant sharing the same spawn pad (entity id 42) shows its own health.
        push_lock(&mut receiver, b"v42");
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((11., 0.4, 1.)));

        // Repairing vehicle 15 past 50% turns the bar from red (1.) to normal (0.).
        receiver.insert_fact(k::VEHICLE, vehicle(15., 1., 1., 1875., 5.));
        push_lock(&mut receiver, b"v15");
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((11., 0.75, 0.)));

        // Dying vehicle (state 6) hides the repair bar.
        receiver.insert_fact(k::VEHICLE, vehicle(15., 1., 1., 0., 6.));
        assert_eq!(hud.repair_bar(&receiver), None);

        // Respawned vehicle (same entity id 15, new generation 2) damaged again tracks cleanly.
        receiver.insert_fact(k::VEHICLE, vehicle(15., 2., 1., 500., 5.));
        assert_eq!(hud.repair_bar(&receiver), Some((11., 0.2, 1.)));
    }

    #[test]
    fn repair_health_bar_tracks_turrets_droids_traps_and_buildings() {
        use super::{k, r, Receiver};
        let mut hud = empty_hud();
        hud.repair_icon = 99;
        // Building 0 = turret (max 500, icon 31), 1 = medical droid (max 80, no icon -> 99),
        // 2 = Ewok trap (max 1000, no icon -> 99), 3 = command post building (max 4000, icon 34).
        hud.buildings = vec![(500., 31), (80., 0), (1000., 0), (4000., 34)];
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.corrections = 1;
        receiver.own.alive = true;
        receiver.own.id = 7.;
        receiver.own.generation = 2.;

        let turret = |health: f64| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::TURRET as f64;
            row[r::ID] = 30.;
            row[r::GENERATION] = 1.;
            row[r::BUILDING] = 0.;
            row[r::HEALTH] = health;
            row
        };
        let push_lock = |receiver: &mut Receiver, key: &[u8]| {
            let mut state = vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, key.len() as u8];
            state.extend_from_slice(key);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SUMMARY as f64;
            row[r::ID] = 100007.;
            row[r::GENERATION] = 2.;
            row[r::SCHEMA] = 6.;
            receiver.publications.push(&row, &state);
        };
        let push_building = |receiver: &mut Receiver, index: usize, state_name: &str, health: f64| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SUMMARY as f64;
            row[r::ID] = f64::from(super::super::hud_feed::BUILDING_STATE_ID) + index as f64;
            row[r::GENERATION] = 1.;
            row[r::SCHEMA] = 7.;
            let payload = format!(r#"[{index},"{state_name}",{health},1,null,0,0,0,0,false,false]"#);
            receiver.publications.push(&row, payload.as_bytes());
        };
        let mut sink = bfe_render::hud_model::HudModel::new();

        // Damaged turret (200 / 500 = 0.4, red) and destroyed turret rebuilding (0 -> 300 / 500 = 0.6, normal).
        receiver.insert_fact(k::TURRET, turret(200.));
        push_lock(&mut receiver, b"l0");
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((31., 0.4, 1.)));
        receiver.insert_fact(k::TURRET, turret(0.));
        assert_eq!(hud.repair_bar(&receiver), Some((31., 0.0, 1.)));
        receiver.insert_fact(k::TURRET, turret(300.));
        assert_eq!(hud.repair_bar(&receiver), Some((31., 0.6, 0.)));

        // Medical/ammo droid (powerupstation, 80 max, fallback repair_icon): damaged, destroyed, rebuilding.
        push_lock(&mut receiver, b"l1");
        push_building(&mut receiver, 1, "built", 20.);
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((99., 0.25, 1.)));
        push_building(&mut receiver, 1, "destroyed", 0.);
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((99., 0.0, 1.)));
        push_building(&mut receiver, 1, "destroyed", 60.);
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((99., 0.75, 0.)));

        // Ewok trap (unbuilt / damaged) and command post building.
        push_lock(&mut receiver, b"l2");
        push_building(&mut receiver, 2, "unbuilt", 250.);
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((99., 0.25, 1.)));

        push_lock(&mut receiver, b"l3");
        push_building(&mut receiver, 3, "built", 3000.);
        hud.feed.frame(&mut sink, &receiver, &hud.radar);
        receiver.publications.clear();
        assert_eq!(hud.repair_bar(&receiver), Some((34., 0.75, 0.)));
    }

    #[test]
    fn prepared_hud_fonts_recover_mixed_case_partial_pages_and_total_fallback() {
        use super::{install_fallback_hud_fonts, load_prepared_fonts, Asset, G};
        let common = serde_json::json!({
            "fonts": {
                "GameFont_Medium": {
                    "lineHeight": 23,
                    "pages": ["sheet0", "missing_sheet"],
                    "glyphs": [
                        [65, 0, 10, 0, 8, 2, 16, 0.0, 0.0, 0.5, 0.5],
                        [32, 255, 5, 0, 0, 0, 0, 0.0, 0.0, 0.0, 0.0],
                        [228, 1, 10, 0, 8, 2, 16, 0.0, 0.0, 0.5, 0.5]
                    ]
                }
            }
        });
        let mut fonts = Vec::new();
        load_prepared_fonts(&common, &mut fonts, |page| match page {
            "sheet0" => Ok(Some(14)),
            "missing_sheet" => Err("missing file".into()),
            _ => Ok(None),
        })
        .unwrap();
        assert_eq!(fonts.len(), 4);
        for (height, rows) in &fonts {
            assert_eq!(*height, 23.0);
            assert_eq!(rows.len(), 2 * G::WORDS);
            assert_eq!(rows[G::CODE], 65.0);
            assert_eq!(rows[G::PAGE], 14.0);
            assert_eq!(rows[G::WORDS + G::CODE], 32.0);
            assert_eq!(rows[G::WORDS + G::PAGE], 0.0);
        }

        // Completely empty font catalog installs the built-in fallback atlas into Library + assets.
        let empty = serde_json::json!({"fonts": {}});
        let mut empty_fonts = Vec::new();
        load_prepared_fonts(&empty, &mut empty_fonts, |_| Ok(None)).unwrap();
        assert!(empty_fonts.iter().all(|(_, rows)| rows.is_empty()));
        let dir = tempfile::tempdir().unwrap();
        let mut library = bfe_content_native::textures::Library::new(dir.path(), false, 1024, 0).unwrap();
        let mut assets = vec![Asset { image: None, width: 0., height: 0. }];
        install_fallback_hud_fonts(&mut library, &mut assets, &mut empty_fonts);
        assert_eq!(library.images.len(), 1);
        assert_eq!((library.images[0].width, library.images[0].height), (128, 64));
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[1].image, Some(0));
        assert_eq!(empty_fonts.len(), 4);
        for (height, rows) in &empty_fonts {
            assert!(*height >= 18.0);
            assert!(rows.as_chunks::<{ G::WORDS }>().0.iter().any(|r| r[G::CODE] == f64::from(b'H') && r[G::PAGE] == 1.0));
            assert!(rows.as_chunks::<{ G::WORDS }>().0.iter().any(|r| r[G::CODE] == f64::from('Ä' as u16) && r[G::PAGE] == 1.0));
        }
    }
}
