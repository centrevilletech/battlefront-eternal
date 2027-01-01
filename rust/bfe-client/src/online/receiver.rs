//! delivery boundary.
//! Packet callbacks consume leases before the next datagram can recycle them;
//! only resource identities and the own camera checkpoint are retained here.
use super::feedback::{Ids, Results};
use bfe_presentation::{
    network::{Session, Shared},
    network_layout::{net_header as h, net_kind as k, net_limits as l, net_record as r},
};
use bfe_sim::prediction::{
    corrections::{decode_compact_soldier_fixed, decode_droideka, decode_own_player_header},
    reconcile::EstimatorState,
};
use serde::Deserialize;
use std::{cell::RefCell, rc::Rc};
use bfe_sim::wire::{store_world::{buffs, cloak}, PositionBounds};

// Only the shared unit pool releases identities with tombstones. Items
// and remote droids have independent slots and retain their inactive rows,
// even when the id and generation match a unit removed in the same delta.
const UNIT_KINDS: [u32; 4] = [k::SOLDIER, k::DROIDEKA, k::VEHICLE, k::TURRET];

#[derive(Default, Clone, Copy)]
pub struct Own {
    pub id: f64,
    pub generation: f64,
    pub class: usize,
    pub team: u8,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f64,
    pub pitch: f64,
    pub alive: bool,
    pub dead: bool,
    pub removed: bool,
    pub tick: f64,
    pub body_schema: u8,
    /// The own body is a droideka. Its state shares schema 10 with a ground
    /// vehicle's (DROIDEKA_BODY_SCHEMA and GROUND_CORRECTION_SCHEMA); the
    /// header's vehicle id tells them apart, as network-entity-player.js does.
    pub walker: bool,
    pub health: f64,
    pub vehicle: f64,
    pub vehicle_generation: f64,
    pub posture: usize,
    pub air: u8,
    pub zoom: f64,
    pub zoom_step: u8,
    pub dive: f64,
    pub fuel: f64,
    pub lock: f64,
    /// Standing on ground, settled at its current feet, and (for 2005 soldiers) not busy rolling/tumbling/recovering.
    pub grounded: bool,
    pub settled: bool,
    pub swbf2_busy: bool,
    /// A 2005 hero's power lock target (unit slot and life) while one holds,
    /// from his own soldier body.
    pub power_lock: Option<(u16, u32)>,
    pub walker_mode: u8,
    pub walker_reverse: bool,
    pub walker_time: f64,
    pub walker_legs: f64,
    pub walker_roll: f64,
    pub walker_lean: f64,
    // The droideka's gun counter as the world last had it (its next round
    // comes from gun counter % guns).
    pub walker_gun: f64,
    pub shield: Option<f64>,
    pub shield_on: bool,
    pub mount: Option<(u32, u32, usize)>,
    pub mount_kind: u32,
    /// Asked yaw and pitch of the gunner's manned 2005 turret (`(tick, turret_id, [yaw, pitch])`),
    /// tied to the tick of his own `BNO1` correction.
    pub turret_ask: Option<(f64, u32, [f64; 2])>,
    /// A 2005 saber hero's own combo state (record kind 38) as the own datagram of his newest
    /// correction had it: `(tick, soldier id, life, record)`, the tick that correction's. Set with
    /// every correction, from that datagram's record or, when it sent none (unchanged), from its
    /// baseline's; none on a keyframe without it, on its removal, or when its baseline is unknown.
    pub hero_combo: Option<(f64, u32, u32, bfe_sim::wire::own_melee::OwnMelee)>,
    /// How far away the nearest missile is that guides on the 2005 craft or vehicle he flies or mans
    /// a gun of, in metres, as of his newest correction (record kind 40).
    pub missile: Option<f32>,
    pub flight: Option<u8>,
    pub flight_warning: u8,
    pub flight_can_land: bool,
    pub flight_power: f64,
    pub remote: Option<(u16, u32, usize)>,
    pub remote_position: [f64; 3],
    pub remote_velocity: [f64; 3],
    pub remote_yaw: f64,
    pub remote_pitch: f64,
    pub remote_health: f64,
    pub remote_countdown: f64,
    pub remote_zoom_step: u8,
    pub remote_weapons: [Option<([f64; 20], u8, u8)>; 2],
}
impl Own {
    fn apply_compact_soldier(&mut self, bytes: Option<&[u8]>) {
        if let Ok(body) = decode_compact_soldier_fixed(bytes, &[true; 6]) {
            self.position = body.vectors[0];
            self.velocity = body.vectors[1];
            self.fuel = body.numbers[0];
            self.yaw = body.numbers[1];
            self.pitch = body.numbers[2];
            self.posture = body.posture as usize;
            self.air = body.air;
            self.dive = body.numbers[3];
            self.lock = body.numbers[5];
            self.grounded = body.grounded;
            self.settled = body.flags & 1 == 0
                || body.vectors[0]
                    .iter()
                    .zip(body.vectors[3])
                    .all(|(a, b)| a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-4);
            self.swbf2_busy = false;
        }
    }
}
// Server diagnostics are terminal observations, not retained JSON objects.
// Keep at most the client's 240 characters, including escaped JSON text;
// four UTF-8 bytes per scalar fit the cold diagnostic reservation exactly.
struct Notice {
    bytes: [u8; 960],
    length: usize,
}
impl Notice {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }
}
impl<'de> Deserialize<'de> for Notice {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Text;
        impl<'de> serde::de::Visitor<'de> for Text {
            type Value = Notice;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("server diagnostic text")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Notice, E> {
                let mut out = Notice { bytes: [0; 960], length: 0 };
                for c in value.chars().take(240) {
                    let mut encoded = [0; 4];
                    let text = c.encode_utf8(&mut encoded);
                    out.bytes[out.length..out.length + text.len()].copy_from_slice(text.as_bytes());
                    out.length += text.len();
                }
                Ok(out)
            }
        }
        d.deserialize_str(Text)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a> {
    #[serde(default, rename = "records", deserialize_with = "super::events::ignore")]
    _records: (),
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(default)]
    epoch: Option<f64>,
    #[serde(default)]
    generation: Option<f64>,
    #[serde(default)]
    player_id: Option<f64>,
    #[serde(default)]
    tick: Option<f64>,
    #[serde(default)]
    server_tick: Option<f64>,
    #[serde(default)]
    ack: Option<f64>,
    #[serde(default)]
    ack_tick: Option<f64>,
    #[serde(default)]
    dropped: Option<f64>,
    #[serde(default)]
    spectator: bool,
    #[serde(default)]
    team_select: bool,
    #[serde(default)]
    message: Option<Notice>,
    #[serde(default)]
    time: Option<f64>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    delay_ms: Option<f64>,
    #[serde(default)]
    received: Ids,
    #[serde(default)]
    results: Results,
}
fn read_server_message(bytes: &[u8]) -> Result<Message<'_>, &'static str> {
    if bytes.len() > 262144 { return Err("server message exceeds bounds"); }
    let m: Message = serde_json::from_slice(bytes).map_err(|_| "invalid server message")?;
    let counter = |value: Option<f64>| value.is_none_or(|v| (0.0..=f64::from(u32::MAX)).contains(&v) && v.fract() == 0.);
    let valid = match m.kind {
        "welcome" => counter(m.epoch) && counter(m.tick) && (m.player_id == Some(-1.) || counter(m.player_id)),
        "input-ack" => [m.epoch, m.generation, m.ack, m.ack_tick, m.server_tick, m.dropped].into_iter().all(counter),
        "entity-edge-results" => counter(m.epoch) && counter(m.generation),
        _ => true,
    };
    if valid { Ok(m) } else { Err("invalid server message counter") }
}
/// A 2005 welcome's `flightCeiling`: a JSON number that is a finite IEEE
/// binary32 (magnitude at most 3.4028234663852886e38) widened exactly, as a
/// mission script supplies it; none when absent or anything else.
/// The most deployed definitions an entity registry message may name.
pub const DEPLOYED_PATHS_MAX: usize = 4096;

/// The deployed definitions' paths an entity registry message names beside
/// its registry (`deployed`): an empty list from a server that names none;
/// None (nothing deployed is used) for a field that is not a list of at most
/// DEPLOYED_PATHS_MAX texts. It is judged whole before anything is kept: one
/// stray entry would shift every id after it.
pub(crate) fn deployed_paths(message: &serde_json::Value) -> Option<Vec<String>> {
    let Some(field) = message.get("deployed") else { return Some(Vec::new()) };
    let paths = field.as_array()?;
    if paths.len() > DEPLOYED_PATHS_MAX || !paths.iter().all(serde_json::Value::is_string) {
        return None;
    }
    Some(paths.iter().filter_map(|p| p.as_str().map(str::to_string)).collect())
}

/// What a server line says about the battle's wait to start (an operator's line marked
/// `"waiting"`): its words while it waits, none once it is over, and whether world state comes
/// meanwhile (`"held"`: the bot hold). None for any other chat line.
fn waiting_line(bytes: &[u8]) -> Option<(Option<String>, bool)> {
    #[derive(Deserialize)]
    struct Line {
        text: String,
        #[serde(default)]
        admin: bool,
        waiting: Option<bool>,
        #[serde(default)]
        held: bool,
    }
    let line: Line = serde_json::from_slice(bytes).ok()?;
    let waiting = line.waiting.filter(|_| line.admin)?;
    Some((waiting.then(|| line.text.chars().take(240).collect()), line.held))
}

/// The session's Show Player Names from a welcome: only `"showNames": false` turns the names
/// off; a welcome without it (every server that has the game's start value) leaves them on.
fn welcome_shows_names(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Welcome {
        #[serde(rename = "showNames")]
        show_names: Option<serde_json::Value>,
    }
    serde_json::from_slice::<Welcome>(bytes).ok().and_then(|w| w.show_names) != Some(serde_json::Value::Bool(false))
}

/// The host's spawn protection seconds from a welcome: 0 to 10, 0 when it says none or nothing.
fn welcome_spawn_protection(bytes: &[u8]) -> u8 {
    #[derive(Deserialize)]
    struct Welcome {
        #[serde(rename = "spawnProtection")]
        spawn_protection: Option<serde_json::Value>,
    }
    serde_json::from_slice::<Welcome>(bytes).ok().and_then(|w| w.spawn_protection).and_then(|v| v.as_f64()).filter(|s| *s > 0.).map_or(0, |s| s.min(10.) as u8)
}

/// An opening auto-spawn life announced in `welcome` (`autoSpawn: true` and not spectating):
/// its `((playerId, generation), tick)` so the HUD counts down its spawn protection from the
/// exact server spawn tick without mistaking a reconnect into an already-running life.
fn welcome_opening_spawn(bytes: &[u8]) -> Option<((f64, f64), f64)> {
    #[derive(Deserialize)]
    struct Welcome {
        #[serde(rename = "autoSpawn")]
        auto_spawn: Option<bool>,
        spectator: Option<bool>,
        #[serde(rename = "playerId")]
        player_id: Option<f64>,
        generation: Option<f64>,
        tick: Option<f64>,
    }
    let w = serde_json::from_slice::<Welcome>(bytes).ok()?;
    if w.auto_spawn != Some(true) || w.spectator == Some(true) {
        return None;
    }
    let (id, gen, tick) = (w.player_id?, w.generation?, w.tick?);
    (id.is_finite() && gen.is_finite() && tick.is_finite()).then_some(((id, gen), tick))
}

fn welcome_flight(bytes: &[u8]) -> Option<(f64, Vec<usize>)> {
    #[derive(Deserialize)]
    struct Welcome {
        #[serde(rename = "flightCeiling")]
        flight_ceiling: Option<serde_json::Value>,
        #[serde(rename = "landingRegions", default)]
        landing_regions: Vec<usize>,
    }
    let welcome = serde_json::from_slice::<Welcome>(bytes).ok()?;
    let ceiling = welcome.flight_ceiling?.as_f64()?;
    (ceiling.is_finite() && f64::from(ceiling as f32) == ceiling
        && welcome.landing_regions.len() <= bfe_content::regions::MAX_REGIONS)
        .then_some((ceiling, welcome.landing_regions))
}
#[derive(Clone, Copy)]
struct Early {
    bytes: [u8; l::PAYLOAD],
    length: usize,
    now: f64,
}
fn swbf2_display_schema() -> u16 { bfe_sim::movement::soldier::swbf2::body::DISPLAY_SCHEMA }
type Displays = std::collections::HashMap<u32, (u32, bfe_sim::movement::soldier::swbf2::body::Display)>;
// Match the negotiated display revision online. Local playback can also
// read the original revision. The field follows one life at id 100,000 + slot.
fn install_display(
    displays: &mut Displays,
    plan: Option<&bfe_sim::wire::revisions::Plan>,
    family: bfe_family::GameFamily,
    id: u32,
    life: u32,
    bytes: &[u8],
) -> Result<(), &'static str> {
    use bfe_sim::wire::revisions::{split_revision, Use, SOLDIER_DISPLAY};
    let revision = match plan {
        Some(plan) => match plan.of(SOLDIER_DISPLAY) {
            Use::Revision(revision) => Some(revision),
            _ => return Ok(()),
        },
        None if family == bfe_family::GameFamily::Swbf2 => None,
        None => return Ok(()),
    };
    let slot = id.checked_sub(100_000).filter(|slot| (*slot as usize) < l::SLOTS).ok_or("invalid Battlefront II soldier field")?;
    // An empty field is its removal: the soldier has departed.
    if bytes.is_empty() { displays.remove(&slot); return Ok(()); }
    let (written, body) = split_revision(bytes)?;
    if revision.is_some_and(|v| v != written) { return Err("invalid Battlefront II soldier field"); }
    let display = bfe_sim::movement::soldier::swbf2::body::read_display_revision(written, body)?;
    if displays.get(&slot).is_none_or(|&(known, _)| life >= known) {
        displays.insert(slot, (life, display));
    }
    Ok(())
}
fn install_buffs(rows: &mut Vec<(u32, u8)>, id: u32, payload: &[u8]) -> Result<(), &'static str> {
    if id as usize >= buffs::PAGES {
        return Err("invalid Battlefront II buff page");
    }
    let start = id as usize * buffs::PAGE;
    if payload.is_empty() {
        if let Some(page) = rows.get_mut(start..start + buffs::PAGE) {
            page.fill((0, 0));
        }
        return Ok(());
    }
    let active = buffs::read(id, payload)?;
    rows.resize(buffs::PAGES * buffs::PAGE, (0, 0));
    let page = &mut rows[start..start + buffs::PAGE];
    page.fill((0, 0));
    for (slot, life, mask) in active {
        page[slot] = (life, mask);
    }
    Ok(())
}
fn install_uniform(rows: &mut [(u32, Option<u32>)], tick: u32, id: u32, life: u32, bytes: &[u8]) {
    let Some(slot) = id.checked_sub(100000) else { return };
    let Some(row) = rows.get_mut(slot as usize).filter(|row| row.0 <= tick) else { return };
    let active = super::replicas::presented::disguised(slot, bytes);
    *row = (tick, active.then_some(life));
}

/// `switched_on` hears each life whose field this page shows on and the page
/// before it did not. A hit or a fade changes the level of a field that stays on.
fn install_cloak(rows: &mut Vec<(u32, u8, u8)>, id: u32, payload: &[u8], mut switched_on: impl FnMut((u32, u32))) -> Result<(), &'static str> {
    if id as usize >= cloak::PAGES {
        return Err("invalid Battlefront II cloak page");
    }
    let start = id as usize * cloak::PAGE;
    if payload.is_empty() {
        if let Some(page) = rows.get_mut(start..start + cloak::PAGE) {
            page.fill((0, 0, 0));
        }
        return Ok(());
    }
    let active = cloak::read(id, payload)?;
    rows.resize(cloak::PAGES * cloak::PAGE, (0, 0, 0));
    let page = &mut rows[start..start + cloak::PAGE];
    let mut before = [(0, 0, 0); cloak::PAGE];
    before.copy_from_slice(page);
    page.fill((0, 0, 0));
    for (slot, life, level, flags) in active {
        let (known, _, held) = before[slot];
        if flags & 2 != 0 && (known != life || held & 2 == 0) {
            switched_on(((start + slot) as u32, life));
        }
        page[slot] = (life, level, flags);
    }
    Ok(())
}

fn install_asteroids(current: &mut Option<bfe_sim::wire::world_anim::asteroids::Looks>, payload: &[u8])
    -> Result<(), &'static str>
{
    use bfe_sim::wire::{revisions::split_revision, world_anim};
    if payload.is_empty() {
        *current = None;
        return Ok(());
    }
    let (revision, body) = split_revision(payload)?;
    if revision != world_anim::REVISION { return Err("invalid Battlefront II asteroid revision"); }
    let next = world_anim::asteroids::Looks::read(body)?;
    if current.as_ref().is_some_and(|old| old.ids() != next.ids()) {
        return Err("Battlefront II asteroid range changed");
    }
    *current = Some(next);
    Ok(())
}

pub struct Receiver {
    pub(crate) recording: Option<super::recording::Recording>,
    pub(crate) space: Option<crate::local::space::History>,
    pub(crate) mission_view: Option<Box<crate::local::mission_view::Observation>>,
    pub(crate) mission_score: Option<bfe_sim::battle::script::MissionScore>,
    pub(crate) infantry_view: Option<super::own_view::LocalInfantry>,
    pub(crate) infantry: Option<bfe_sim::units::infantry::Sample>,
    pub(crate) contacts: Option<Box<bfe_sim::units::infantry::contact::Contacts>>,
    pub(crate) powers: Option<Box<bfe_sim::combat::powers::PowerFrame>>,
    pub(crate) hero_audio: Option<Box<bfe_sim::units::infantry::hero_audio::HeroAudioSnapshot>>,
    /// Game whose pilot and passenger controls apply to this battle.
    pub control_family: bfe_family::GameFamily,
    pub space_online: Option<Box<super::space_receiver::OnlineSpace>>,
    pub(crate) doors: crate::local::door_frames::DoorFrames,
    /// An online 2005 battle on the ground: its doors, stepped from the soldiers held here.
    pub(crate) ground_doors: Option<Box<super::ground_doors::GroundDoors>>,
    /// A 2005 ground battle's world animation clocks as its server last sent
    /// them (`wire::world_anim`); None before any, or from a server that sends none.
    pub world_anim_clocks: Option<Vec<(u16, u8, u32)>>,
    /// The most recent complete look field, retained across unchanged deltas.
    pub(crate) asteroid_looks: Option<bfe_sim::wire::world_anim::asteroids::Looks>,
    /// A battle on the ground: the look each building's state summary says
    /// stands (0 built, 1 destroyed, 2 unbuilt), by its place in the
    /// battle's building list; `None` before its summary arrives. A Space
    /// battle keeps these in `space_online`.
    pub(crate) building_looks: Vec<Option<u8>>,
    pub chat: bfe_battle_ui::ChatLog,
    flight: bfe_sim::prediction::corrections::FlightState,
    pub next_match: Option<super::rotation::NextMatch>,
    pub voting: super::vote::Voting,
    /// The checked plan of the 2005 match this client plays; none in a 2004 battle.
    pub swbf2_plan: Option<bfe_sim::wire::revisions::Plan>,
    /// A 2005 match's flight ceiling in metres, from its welcome: what
    /// prediction uses for the whole epoch in place of the client's files.
    pub flight_ceiling: Option<f64>,
    /// Indices into the Space map's authored boxes in registration order.
    pub(super) landing_regions: Vec<usize>,
    /// The session's Show Player Names (the host's, from the welcome): the names over other
    /// players are drawn only while it is on.
    pub show_names: bool,
    /// The host's spawn protection in whole seconds, from the welcome (0: none, or a server
    /// that does not say): the HUD counts it down after the player's soldier enters.
    pub spawn_protection: u8,
    /// When `welcome` placed the player directly onto the field (`autoSpawn: true`), the opening
    /// life `((playerId, generation), welcomeTick)` so its spawn-protection countdown anchors to
    /// the join spawn tick.
    pub opening_spawn: Option<((f64, f64), f64)>,
    /// The server's words while the battle waits to start (its waiting line, marked
    /// `"waiting"`), until world state arrives or, for a held battle, the server says it began.
    pub waiting_for_players: Option<String>,
    /// The waiting line is of a held battle, whose world state arrives while it waits.
    waiting_held: bool,
    /// The hero offer this player declined (its place and hero class): no longer shown, until it ends.
    pub declined_offer: Option<(usize, String)>,
    /// A 2005 match's combat checkpoint parts, reassembled against the
    /// accepted own correction and committed only together with it.
    pub combat_parts: Box<bfe_sim::wire::checkpoint::Assembly>,
    /// The mission of a scripted 2005 battle, as its authority replicates it;
    /// none in every other battle.
    pub mission: Option<Box<super::mission::Mission>>,
    /// Whether the welcome lets this player choose his team.
    pub team_select: bool,
    /// Each 2005 soldier's shared display by unit slot: the life it belongs
    /// to and what the field says. A display of an older life never replaces
    /// a newer one, and a consumer reads it only for the life it draws.
    pub swbf2_displays: Displays,
    /// (Life, active modifiers) by unit slot, empty until the first buff
    /// field. Older hosts only send the one-shot power events.
    swbf2_buffs: Vec<(u32, u8)>,
    /// (Life, quantized invisibility 0..=255, flags) by unit slot.
    swbf2_cloak: Vec<(u32, u8, u8)>,
    /// Last schema 6 tick and the disguised life, by body slot.
    uniforms: Vec<(u32, Option<u32>)>,
    /// A full shared snapshot has established the battle's initial cloak state.
    cloak_ready: bool,
    /// Latest `0x0205` hero combat display (`MeleePose`, `choked`, `tumble`) by unit slot.
    swbf2_combat_displays: std::collections::HashMap<u32, (u32, bfe_sim::wire::melee::Display)>,
    /// Tick of each combat change (including removals) published before
    /// the other parts arrived, and the latest whole world checked.
    combat_changed: Vec<u32>,
    combat_complete: Option<u32>,
    /// Newest completed snapshot tick whose entity table was reconciled into `facts`.
    facts_complete: Option<u32>,
    /// Latest `0x0206` thrown lightsaber state by unit slot.
    swbf2_throws: std::collections::HashMap<u32, (u32, bfe_sim::wire::thrown::Throw)>,
    /// Newest shared snapshot (`BNS1`) tick processed in this epoch.
    swbf2_summary_tick: f64,
    pub roster: super::roster::Roster,
    pub publications: Box<super::publications::Publications>,
    pub network: Shared,
    pub clock: super::clock::Clock,
    pub facts: Vec<[f64; r::STRIDE]>,
    indices: super::index::Index,
    free: Vec<usize>,
    pub own_fact: [f64; r::STRIDE],
    pub own: Own,
    pub welcomed: bool,
    pub spectator: bool,
    pub epoch: f64,
    pub latest: f64,
    pub complete: bool,
    pub registry: bool,
    /// The deployed definitions the server names beside its registry (2005
    /// deployables, numbered after the combat ids); empty when it names none,
    /// None when what it named was malformed (no deployed id is used).
    pub deployed: Option<Vec<String>>,
    /// A local battle: its world runs this client's own content, so the deployed
    /// ids are its own without a server naming them.
    pub deployed_local: bool,
    expected: serde_json::Value,
    bounds: PositionBounds,
    pub estimator: EstimatorState,
    pub ack: f64,
    /// The newest command sequence carried by an `input-ack` message (which
    /// supplies `ack_tick` and `ack_server_tick`). Snapshots advance `ack`
    /// without those timings, so lateness tracks `ack_measured` separately.
    pub ack_measured: f64,
    /// The tick the server ran the newest acknowledged command at, and its tick when it said so.
    pub ack_tick: f64,
    pub ack_server_tick: f64,
    /// Ticks the server's world has given up so far (it fell behind real time), from its input-ack.
    pub server_dropped: f64,
    pub packets: u64,
    pub corrections: u64,
    pub corrected_sequence: f64,
    pub refused: u64,
    pub body_bytes: Box<[u8; l::PAYLOAD]>,
    pub body_length: usize,
    pub checkpoint: Box<[u8; l::PAYLOAD]>,
    pub checkpoint_length: usize,
    pub fault: Option<&'static str>,
    fault_detail: String,
    pongs: [Option<f64>; 32],
    pong_at: usize,
    pong_count: usize,
    pong_bytes: [u8; 96],

    pub received: Ids,
    pub outcomes: Ids,
    /// The requests of the player that the server refused because they came too late.
    pub expired: Ids,
    early: Vec<Early>,
    early_at: usize,
    early_count: usize,
}

/// Notes in `looks` the look a ground building's state summary (`200000`
/// plus its number: its number, then its state's name) says stands. A
/// summary this build cannot read changes nothing.
fn note_building_look(looks: &mut Vec<Option<u8>>, id: u32, bytes: &[u8]) {
    /// More buildings than any map holds: a number past it is not one.
    const MOST: usize = 4096;
    use serde::de::IgnoredAny as Rest;
    let Some(index) = id.checked_sub(super::hud_feed::BUILDING_STATE_ID).map(|at| at as usize).filter(|at| *at < MOST) else { return };
    let Ok((number, state, ..)) = serde_json::from_slice::<(usize, &str, Rest, Rest, Rest, Rest, Rest, Rest, Rest, Rest, Rest)>(bytes) else { return };
    let Some(look) = ["built", "destroyed", "unbuilt"].iter().position(|name| *name == state).filter(|_| number == index) else { return };
    if looks.len() <= index {
        looks.resize(index + 1, None);
    }
    looks[index] = Some(look as u8);
}

/// The seat this soldier record occupies, qualified by the mount's life.
pub(crate) fn seat_lease(row: &[f64; r::STRIDE]) -> Option<(u32, u32, usize)> {
    (row[r::SEAT_PRESENT] != 0.).then(|| (
        row[r::SEAT_VEHICLE_ID] as u32,
        row[r::SEAT_VEHICLE_GENERATION] as u32,
        row[r::SEAT_INDEX] as usize,
    ))
}

/// Whether an own correction names the target its player marked, beside his seat or after his droideka.
fn names_mark(bytes: &[u8], head: &bfe_sim::prediction::corrections::OwnPlayerHeader) -> bool {
    bfe_sim::prediction::corrections::own_mounted(bytes).ok().flatten().is_some_and(|mount| mount.mark.is_some())
        || head.body_schema == 10 && head.vehicle_id == 0 && decode_droideka(head.body.get(bytes)).is_ok_and(|body| body.lock.is_some())
}

impl Receiver {
    /// Only the scripted suffix of this scene can change by this field. On
    /// removal or a new epoch the same placements start with the built look.
    pub(super) fn asteroid_look(&self, ids: &std::ops::Range<usize>, id: usize) -> Option<u8> {
        if !ids.contains(&id) { return None; }
        let Some(looks) = &self.asteroid_looks else { return Some(0) };
        if looks.ids() != *ids { return None; }
        looks.get(id)
    }

    pub(crate) fn replay_bounds(&self)->PositionBounds { self.bounds }
    pub(crate) fn enable_local_infantry_view(&mut self) {
        self.infantry_view = Some(super::own_view::LocalInfantry::new());
    }

    // Reserve both receiver baselines and the early-transport queue before
    // any live callback can arrive. Resource facts retain no payload pointer.
    pub fn new(expected: serde_json::Value) -> Self {
        Self::with_bounds(expected, PositionBounds::LEGACY)
    }

    pub(crate) fn with_bounds(expected: serde_json::Value, bounds: PositionBounds) -> Self {
        let mut session = Session::new();
        session.reserve_receive();
        Self {
            recording: None,
            infantry: None,
            space: None,
            mission_view: None,
            mission_score: None, contacts: None, powers: None, hero_audio: None,
            infantry_view: None,
            control_family: bfe_family::GameFamily::Swbf1,
            chat: bfe_battle_ui::ChatLog::new(),
            flight: bfe_sim::prediction::corrections::FlightState {
                numbers: Vec::with_capacity(37),
                vectors: Vec::with_capacity(7),
                quaternions: Vec::with_capacity(6),
                ..Default::default()
            },
            next_match: None,
            voting: Default::default(),
            swbf2_plan: None,
            flight_ceiling: None,
            landing_regions: Vec::new(),
            show_names: true,
            spawn_protection: 0,
            opening_spawn: None,
            waiting_for_players: None,
            waiting_held: false,
            declined_offer: None,
            combat_parts: Box::default(),
            mission: None,
            team_select: false,
            swbf2_displays: std::collections::HashMap::with_capacity(64),
            swbf2_buffs: Vec::new(),
            swbf2_cloak: Vec::new(),
            uniforms: vec![(0, None); l::SLOTS],
            cloak_ready: false,
            swbf2_combat_displays: std::collections::HashMap::with_capacity(l::SLOTS),
            combat_changed: vec![0; l::SLOTS],
            combat_complete: None,
            facts_complete: None,
            swbf2_throws: std::collections::HashMap::with_capacity(64),
            swbf2_summary_tick: 0.,
            roster: Default::default(),
            publications: Box::new(Default::default()),
            network: Rc::new(RefCell::new(session)),
            clock: Default::default(),
            facts: vec![[0.; r::STRIDE]; l::SLOTS],
            indices: super::index::Index::new(l::SLOTS),
            free: (0..l::SLOTS).rev().collect(),
            own_fact: [0.; r::STRIDE],
            own: Own::default(),
            welcomed: false,
            spectator: false,
            epoch: 1.,
            doors: Default::default(),
            ground_doors: None,
            world_anim_clocks: None,
            asteroid_looks: None,
            building_looks: Vec::new(),
            space_online: None,
            latest: 0.,
            complete: false,
            registry: false,
            deployed: Some(Vec::new()),
            deployed_local: false,
            expected,
            bounds,
            estimator: EstimatorState { hz: 60., window: 64., at: 0., count: 0., offset: None, dropped: None, offsets: vec![0.; 64] },
            ack: 0.,
            ack_measured: 0.,
            ack_tick: 0.,
            ack_server_tick: 0.,
            server_dropped: 0.,
            packets: 0,
            corrections: 0,
            corrected_sequence: 0.,
            refused: 0,
            body_bytes: vec![0u8; l::PAYLOAD].into_boxed_slice().try_into().unwrap(),
            body_length: 0,
            checkpoint: vec![0u8; l::PAYLOAD].into_boxed_slice().try_into().unwrap(),
            checkpoint_length: 0,
            fault: None,
            fault_detail: String::with_capacity(960),
            pongs: [None; 32],
            pong_at: 0,
            pong_count: 0,
            pong_bytes: [0; 96],
            received: Ids::default(),
            outcomes: Ids::default(),
            expired: Ids::default(),
            early: (0..256).map(|_| Early { bytes: [0; l::PAYLOAD], length: 0, now: 0. }).collect(),
            early_at: 0,
            early_count: 0,
        }
    }
    /// The shared snapshot and our own team and life arrive separately.
    pub(crate) fn has_player_state(&self) -> bool {
        self.complete && self.corrections > 0
    }

    pub fn message(&mut self, text: bool, bytes: &[u8], now: f64) {
        if self.fault.is_some() { return; }
        self.receive_message(text, bytes, now);
        if self.fault.is_some() { self.refused = self.refused.saturating_add(1); }
    }

    fn receive_message(&mut self, text: bool, bytes: &[u8], now: f64) {
        if text {
            self.text(bytes, now);
            // State and reliable bootstrap have independent transport order.
            // Keep bounded early state until registry/welcome admission, just
            // as NetworkSession's initial entity queue did in the client.
            if self.registry && self.welcomed {
                while self.early_count != 0 && self.fault.is_none() {
                    let early = self.early[self.early_at];
                    self.early_at = (self.early_at + 1) % self.early.len();
                    self.early_count -= 1;
                    self.receive_message(false, &early.bytes[..early.length], early.now);
                }
            }
            return;
        }
        // World state: the battle is under way, unless its host holds it for its players.
        if !self.waiting_held { self.waiting_for_players = None; }
        if !self.registry || !self.welcomed {
            if !(20..=l::PAYLOAD).contains(&bytes.len()) {
                self.fault = Some("invalid early snapshot");
                return;
            }
            if self.early_count == self.early.len() {
                self.early_at = (self.early_at + 64) % self.early.len();
                self.early_count -= 64;
                self.refused = self.refused.saturating_add(64);
            }
            let at = (self.early_at + self.early_count) % self.early.len();
            self.early[at].bytes[..bytes.len()].copy_from_slice(bytes);
            self.early[at].length = bytes.len();
            self.early[at].now = now;
            self.early_count += 1;
            return;
        }
        if self.swbf2_plan.is_none()
            && self.control_family != bfe_family::GameFamily::Swbf2
        {
            self.released_state(bytes, now);
        } else {
            self.swbf2_state(bytes, now);
        }
        if let Some(recording) = &mut self.recording {
            if self.fault.is_none() {
                if let Err(error) = recording.sample(&self.network.borrow()) {
                    eprintln!("Replay recording stopped: {error}");
                    self.recording = None;
                }
            }
        }
    }
    fn released_state(&mut self, bytes: &[u8], now: f64) {
        // Session.receive is the same decoder used by SnapshotClient. Its
        // publication lease lasts only until this callback receives again.
        let mut owner = self.network.borrow_mut();
        if let Err(e) = owner.receive_with_bounds(bytes, &self.bounds) {
            self.fault = Some(e);
            return;
        }
        // Count delivered datagrams separately from valid publications:
        // duplicate or incomplete parts may contribute no changed records.
        self.packets = self.packets.saturating_add(1);
        // An epoch invalidates every resource identity and arrival estimate.
        // Keep reservations, but never pair a new map with an old pose.
        if owner.header[h::EPOCH_CHANGED] != 0. {
            self.indices.clear();
            self.free.clear();
            self.free.extend((0..l::SLOTS).rev());
            self.facts.fill([0.; r::STRIDE]);
            self.facts_complete = None;
            self.complete = false;
            self.estimator.reset();
            self.clock.reset();
            self.doors.clear();
            if let Some(doors) = self.ground_doors.as_mut() { doors.reset(); }
            self.building_looks.clear();
            self.publications.reset();
            self.roster.reset();
        }
        self.epoch = owner.header[h::EPOCH];
        // A new battle clears the old one even when its first packet cannot
        // be read yet: the session reports the change only once.
        if owner.header[h::VALID] == 0. {
            return;
        }
        let tick = owner.header[h::TICK];
        if tick > self.latest {
            self.latest = tick;
            self.estimator.arrive(tick, now / 1000., 0.);
        }
        if let Err(error) = self.clock.arrive(tick, now / 1000., owner.header[h::INTERVAL]) {
            self.fault = Some(error);
            return;
        }
        self.complete |= owner.header[h::COMPLETE] != 0.;
        self.ack = self.ack.max(owner.header[h::ACK_INPUT]);
        for at in 0..(owner.header[h::RECORDS] as usize).min(owner.leases.publications.len()) {
            let lease = owner.leases.publications[at] as usize;
            let Some(row) = lease.checked_mul(r::STRIDE).and_then(|at| owner.leases.records.get(at..))
                .and_then(|tail| tail.get(..r::STRIDE)) else {
                self.fault = Some("invalid snapshot record lease");
                return;
            };
            let kind = row[r::KIND] as u32;
            let id = row[r::ID] as u32;
            if matches!(kind, k::SUMMARY | k::COMBAT) {
                let offset = row[r::PAYLOAD_OFFSET] as usize;
                let length = row[r::PAYLOAD_LENGTH] as usize;
                if let Some(bytes) = owner.leases.payloads.get(offset..).and_then(|tail| tail.get(..length)) {
                    if kind == k::SUMMARY && self.roster.receive(row[r::SCHEMA] as u32, id, bytes).is_none() {
                        self.fault = Some("invalid roster summary");
                        return;
                    }
                    // A ground building's state summary: the look its collision follows.
                    if kind == k::SUMMARY && row[r::SCHEMA] == 7. {
                        note_building_look(&mut self.building_looks, id, bytes);
                    }
                    self.publications.push(row, bytes);
                }
                continue;
            }
            if kind == k::MOUNT {
                self.publications.push(row, &[]);
                continue;
            }
            if kind == k::SEAT {
                if let Some(&index) = self.indices.get(&(k::SOLDIER, id)).or_else(|| self.indices.get(&(k::DROIDEKA, id))) {
                    if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                        self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&row[r::SEAT_PRESENT..=r::SEAT_INDEX]);
                    }
                }
                continue;
            }
            // Read only the shared correction prefix needed for the own
            // camera. Opaque arsenal state remains in the native receiver.
            if kind == k::CORRECTION && (!self.spectator || row[r::ID] == self.own.id) {
                self.own.id = row[r::ID];
                let offset = row[r::PAYLOAD_OFFSET] as usize;
                let length = row[r::PAYLOAD_LENGTH] as usize;
                let Some(bytes) = owner.leases.payloads.get(offset..).and_then(|tail| tail.get(..length)) else {
                    continue;
                };
                let Ok(head) = decode_own_player_header(bytes) else {
                    self.fault = Some("invalid own correction");
                    return;
                };
                if self.control_family == bfe_family::GameFamily::Swbf1 && names_mark(bytes, &head) {
                    self.fault = Some("a marked target in a Battlefront battle");
                    return;
                }
                let Some(checkpoint) = self.checkpoint.get_mut(..bytes.len()) else {
                    self.fault = Some("invalid own correction length");
                    return;
                };
                checkpoint.copy_from_slice(bytes);
                self.checkpoint_length = bytes.len();
                let mount = bfe_sim::prediction::corrections::own_mounted(bytes).ok().flatten();
                // Vehicle and emplacement ids occupy independent namespaces.
                // Passenger leases also name a hull when the body header does not.
                self.own.mount_kind = mount.as_ref().map_or(0, |mount| {
                    if mount.mode == 3 {
                        k::TURRET
                    } else {
                        k::VEHICLE
                    }
                });
                self.own.mount = mount.map(|mount| (mount.id, mount.generation, mount.index as usize));
                self.own.turret_ask = None;
                self.own.remote = None;
                self.own.remote_weapons = [None, None];
                if let Ok(own_state) = bfe_sim::prediction::corrections::decode_own_player(Some(bytes), true) {
                    if let Some(rem) = own_state.remote {
                        if let Some(rem_bytes) = rem.payload.get(bytes) {
                            if let Ok(recon) = bfe_sim::prediction::corrections::decode_recon_header(Some(rem_bytes)) {
                                if recon.bits & 2 != 0 && recon.bits & 1 == 0 {
                                    self.own.remote = Some((rem.id, rem.generation, rem.definition_id as usize));
                                    self.own.remote_yaw = recon.numbers[0];
                                    self.own.remote_pitch = recon.numbers[1];
                                    self.own.remote_health = recon.numbers[2];
                                    self.own.remote_countdown = recon.numbers[3];
                                    self.own.remote_zoom_step = recon.zoom_step;
                                    self.own.remote_position = recon.position;
                                    self.own.remote_velocity = recon.velocity;
                                    let mut cursor = recon.cursor;
                                    for slot in 0..(recon.weapon_count as usize).min(2) {
                                        if let Ok(wp) =
                                            bfe_sim::prediction::corrections::decode_recon_payload(rem_bytes, cursor)
                                        {
                                            cursor = wp.cursor;
                                            if let Ok(w) = bfe_sim::prediction::corrections::decode_weapon(
                                                wp.payload.get(rem_bytes),
                                            ) {
                                                self.own.remote_weapons[slot] = Some((w.numbers, w.flags, w.level));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                self.own.health = head.health;
                self.own.vehicle = head.vehicle_id as f64;
                self.own.vehicle_generation = head.vehicle_generation as f64;
                self.own.body_schema = head.body_schema;
                self.own.walker = head.body_schema == 10 && head.vehicle_id == 0;
                self.own.flight = None;
                self.own.flight_warning = 0;
                self.own.flight_can_land = false;
                self.own.flight_power = 0.;
                if let Some(body) = head.body.get(bytes) {
                    if body.len() > self.body_bytes.len() {
                        self.fault = Some("own body exceeds prediction reservation");
                        return;
                    }
                    self.body_length = body.len();
                    self.body_bytes[..body.len()].copy_from_slice(body);
                }
                self.own.generation = row[r::GENERATION];
                self.own.class = head.class_id as usize;
                self.own.team = head.team;
                self.own.dead = head.dead != 0;
                self.own.removed = head.removed != 0;
                self.own.alive = head.dead == 0 && head.removed == 0;
                self.own.tick = tick;
                self.own.zoom = head.zoom;
                self.own.zoom_step = head.zoom_step;
                self.own.shield = None;
                self.own.shield_on = false;
                if head.body_schema == 6 {
                    self.own.apply_compact_soldier(head.body.get(bytes));
                } else if self.own.walker {
                    if let Ok(body) = decode_droideka(head.body.get(bytes)) {
                        self.own.position = body.vectors[0];
                        self.own.velocity = body.vectors[1];
                        self.own.yaw = body.numbers[0];
                        self.own.pitch = body.numbers[1];
                        self.own.walker_mode = body.mode;
                        self.own.walker_reverse = body.flags & 2 != 0;
                        self.own.walker_time = body.numbers[3];
                        self.own.walker_legs = body.numbers[4];
                        self.own.walker_roll = body.numbers[6];
                        self.own.walker_lean = body.numbers[7];
                        self.own.walker_gun = body.numbers[11];
                        self.own.shield = body.shield;
                        self.own.shield_on = body.flags & 16 != 0;
                        // Droideka.posture: "crouch" (its rolled camera section) from FOLD on.
                        self.own.posture = (body.mode >= 11) as usize;
                        self.own.air = 0;
                        self.own.dive = 0.;
                        self.own.lock = 0.;
                        self.own.grounded = body.flags & 1 != 0;
                        self.own.settled = true;
                        self.own.swbf2_busy = false;
                    }
                } else if head.body_schema == 7 {
                    if bfe_sim::prediction::corrections::decode_compact_flight_into(
                        head.body.get(bytes),
                        true,
                        [true; 9],
                        [true; 4],
                        &mut self.flight,
                    )
                    .is_ok()
                    {
                        self.own.position = self.flight.vectors[0];
                        self.own.velocity = self.flight.vectors[1];
                        self.own.yaw = self.flight.seat[0].value;
                        self.own.pitch = self.flight.seat[1].value;
                        self.own.grounded = false;
                        self.own.settled = false;
                        self.own.swbf2_busy = false;
                        use bfe_sim::gen::ClientFlightEnumField as field;
                        self.own.flight = Some(self.flight.enums[field::State as usize]);
                        self.own.flight_warning = self.flight.enums[field::Warning as usize];
                        self.own.flight_can_land = self.flight.enums[field::Reason as usize]
                            == bfe_sim::flight::Message::PressSpace as u8;
                        self.own.flight_power = self.flight.numbers.get(15).copied().filter(|v| v.is_finite()).unwrap_or(100.);
                    }
                } else if head.body_schema == 10 {
                    if let Ok(body) = bfe_sim::prediction::corrections::decode_ground(head.body.get(bytes), true, [true; 2]) {
                        self.own.grounded = false;
                        self.own.settled = false;
                        self.own.swbf2_busy = false;
                        self.own.position = body.position;
                        self.own.velocity = body.velocity;
                        self.own.yaw = body.seat[0].value;
                        self.own.pitch = body.seat[1].value;
                    }
                }
                self.own_fact.fill(0.);
                let fact = &mut self.own_fact;
                fact[r::KIND] = if self.own.walker { k::DROIDEKA } else { k::SOLDIER } as f64;
                fact[r::ID] = self.own.id;
                fact[r::GENERATION] = self.own.generation;
                fact[r::CLASS_ID] = self.own.class as f64;
                fact[r::TEAM] = self.own.team as f64;
                fact[r::POSITION..r::POSITION + 3].copy_from_slice(&self.own.position);
                fact[r::VELOCITY..r::VELOCITY + 3].copy_from_slice(&self.own.velocity);
                fact[r::YAW] = self.own.yaw;
                fact[r::PITCH] = self.own.pitch;
                fact[r::POSTURE] = self.own.posture as f64;
                fact[r::STATE] = self.own.air as f64;
                fact[r::HEALTH] = self.own.health;
                fact[r::DEAD] = (!self.own.alive) as u8 as f64;
                if self.own.walker {
                    fact[r::MODE] = self.own.walker_mode as f64;
                    fact[r::REVERSE] = self.own.walker_reverse as u8 as f64;
                    fact[r::TIME] = self.own.walker_time;
                    fact[r::LEGS] = self.own.walker_legs;
                    fact[r::ROLL] = self.own.walker_roll;
                    fact[r::LEAN] = self.own.walker_lean;
                    fact[r::SHIELD] = self.own.shield.unwrap_or(-1.);
                    fact[r::SHIELD_ON] = self.own.shield_on as u8 as f64;
                }
                // This row survives corrections. An exit must release the
                // old rider binding as well as the own control checkpoint.
                fact[r::SEAT_PRESENT..=r::SEAT_INDEX].fill(0.);
                if let Some((id, generation, index)) = self.own.mount {
                    fact[r::SEAT_PRESENT] = 1.;
                    fact[r::SEAT_VEHICLE_ID] = id as f64;
                    fact[r::SEAT_VEHICLE_GENERATION] = generation as f64;
                    fact[r::SEAT_INDEX] = index as f64;
                }
                if let Ok((_, mut weapons)) = bfe_sim::prediction::corrections::own_weapons(bytes) {
                    if let Some(Ok(weapon)) = weapons.next() {
                        fact[r::WEAPON] = weapon.id as f64;
                    }
                }
                self.corrected_sequence = owner.header[h::ACK_INPUT];
                self.corrections = self.corrections.saturating_add(1);
                continue;
            }
            if kind == k::TOMBSTONE {
                self.publications.push(row, &[]);
                // A late tombstone cannot remove a newer generation.
                for removed in UNIT_KINDS {
                    if let Some(&index) = self.indices.get(&(removed, id)) {
                        if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                            self.indices.remove(&(removed, id));
                            self.facts[index].fill(0.);
                            self.free.push(index);
                        }
                    }
                }
                continue;
            }
            // Summary/combat leases are not model identities. Resource
            // admission below retains only the body/hull identity facts.
            if kind > k::REMOTE {
                continue;
            }
            let index = if let Some(&index) = self.indices.get(&(kind, id)) {
                index
            } else {
                let Some(index) = self.free.pop() else {
                    self.refused = self.refused.saturating_add(1);
                    continue;
                };
                self.indices.insert((kind, id), index);
                index
            };
            let seat = if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                Some([
                    self.facts[index][r::SEAT_PRESENT],
                    self.facts[index][r::SEAT_VEHICLE_ID],
                    self.facts[index][r::SEAT_VEHICLE_GENERATION],
                    self.facts[index][r::SEAT_INDEX],
                ])
            } else {
                None
            };
            self.facts[index].copy_from_slice(row);
            if let Some(seat) = seat {
                self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&seat);
            }
        }
        // Seat leases publish in their own bank, after changed body rows.
        // This ordering admits a rider whose hull arrived later in the part.
        for at in 0..(owner.header[h::SEATS] as usize).min(owner.leases.seats.len()) {
            let lease = owner.leases.seats[at] as usize;
            let Some(row) = lease.checked_mul(r::STRIDE).and_then(|at| owner.leases.records.get(at..))
                .and_then(|tail| tail.get(..r::STRIDE)) else {
                self.fault = Some("invalid snapshot record lease");
                return;
            };
            let id = row[r::ID] as u32;
            if let Some(&index) = self.indices.get(&(k::SOLDIER, id)).or_else(|| self.indices.get(&(k::DROIDEKA, id))) {
                if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                    self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&row[r::SEAT_PRESENT..=r::SEAT_INDEX]);
                }
            }
        }
        drop(owner);
        self.reconcile_completed_facts();
    }
    /// Reconciles soldier and droideka life/death state in `indices`/`facts`
    /// against the newest completed snapshot. Under packet loss, a keyframe
    /// emits no tombstones for vanished bodies, and a late part completing an
    /// earlier baseline skips gameplay emission; reconciling clears vanished
    /// bodies and applies missed death or generation transitions without
    /// overwriting newer partial-tick rows or vehicle/seat state.
    fn reconcile_completed_facts(&mut self) {
        let network = self.network.clone();
        let owner = network.borrow();
        let Some(world) = owner.recorded_snapshot() else { return };
        let at = world.tick();
        if f64::from(world.epoch()) != self.epoch || self.facts_complete.is_some_and(|checked| at <= checked) {
            return;
        }
        self.facts_complete = Some(at);
        let world_tick = f64::from(at);
        let mut seen = [false; l::SLOTS];
        for row in world.body_rows(&self.bounds) {
            let Some(&index) = self.indices.get(&(row[r::KIND] as u32, row[r::ID] as u32)) else {
                continue;
            };
            seen[index] = true;
            let existing = &mut self.facts[index];
            if existing[r::TICK] >= world_tick {
                continue;
            }
            let life_ended = existing[r::GENERATION] != row[r::GENERATION]
                || (crate::online::mission::snapshot_body_alive(existing)
                    && !crate::online::mission::snapshot_body_alive(&row));
            if life_ended {
                existing.copy_from_slice(&row);
            }
        }
        let mut stale = Vec::new();
        for &index in self.indices.values() {
            let kind = self.facts[index][r::KIND] as u32;
            if matches!(kind, k::SOLDIER | k::DROIDEKA)
                && !seen[index]
                && self.facts[index][r::TICK] > 0.
                && self.facts[index][r::TICK] <= world_tick
            {
                stale.push((kind, self.facts[index][r::ID] as u32));
            }
        }
        for key in stale {
            if let Some(index) = self.indices.remove(&key) {
                self.facts[index].fill(0.);
                self.free.push(index);
            }
        }
    }
    /// Whether the server names the world animation record: then a map
    /// without terrain's props are placed from it, not from the Space record.
    fn names_world_anim(&self) -> bool {
        use bfe_sim::wire::revisions::{Use, WORLD_ANIM};
        self.swbf2_plan.as_ref().is_some_and(|plan| plan.kinds.iter().any(|(kind, used)| *kind == WORLD_ANIM && matches!(used, Use::Revision(_))))
    }

    /// A ground building's state summary, as the receive loop notes it.
    #[cfg(test)]
    pub(crate) fn receive_building_summary(&mut self, id: u32, bytes: &[u8]) {
        note_building_look(&mut self.building_looks, id, bytes);
    }

    fn swbf2_state(&mut self, bytes: &[u8], now: f64) {
        // A 2005 match's checkpoint parts are datagrams of their own, read by
        // the match's plan.
        if bytes.get(..4) == Some(&bfe_sim::wire::checkpoint::MAGIC.to_le_bytes()[..]) {
            self.checkpoint_part(bytes);
            return;
        }
        let shared_snapshot = bytes.starts_with(b"BNS1");
        let mut owner = self.network.borrow_mut();
        owner.admit_swbf2();
        if let Err(e) = owner.receive_with_bounds(bytes, &self.bounds) {
            self.fault = Some(e);
            return;
        }
        self.packets = self.packets.saturating_add(1);
        if owner.header[h::EPOCH_CHANGED] != 0. {
            self.swbf2_displays.clear();
            self.swbf2_buffs.clear();
            self.swbf2_cloak.clear();
            self.uniforms.fill((0, None));
            self.cloak_ready = false;
            self.swbf2_combat_displays.clear();
            self.combat_changed.fill(0);
            self.combat_complete = None;
            self.facts_complete = None;
            self.swbf2_throws.clear();
            self.own.turret_ask = None;
            self.own.hero_combo = None;
            self.own.missile = None;
            self.swbf2_summary_tick = 0.;
            if let Some(mission) = &mut self.mission { mission.reset(); }
            if let Some(space) = &mut self.space_online { space.reset(); }
            if let Some(history) = &mut self.space { history.reset(); }
            self.indices.clear();
            self.free.clear();
            self.free.extend((0..l::SLOTS).rev());
            self.facts.fill([0.; r::STRIDE]);
            self.complete = false;
            self.estimator.reset();
            self.clock.reset();
            self.doors.clear();
            if let Some(doors) = self.ground_doors.as_mut() { doors.reset(); }
            // The next battle's world animation clocks come with its own snapshots.
            self.world_anim_clocks = None;
            self.asteroid_looks = None;
            self.building_looks.clear();
            self.publications.reset();
            self.roster.reset();
        }
        self.epoch = owner.header[h::EPOCH];
        // A new battle clears the old one even when its first packet cannot
        // be read yet: the session reports the change only once.
        if owner.header[h::VALID] == 0. {
            return;
        }
        let tick = owner.header[h::TICK];
        if shared_snapshot && tick > self.swbf2_summary_tick {
            self.swbf2_summary_tick = tick;
        }
        if tick > self.latest {
            self.latest = tick;
            self.estimator.arrive(tick, now / 1000., 0.);
        }
        if let Err(error) = self.clock.arrive(tick, now / 1000., owner.header[h::INTERVAL]) {
            self.fault = Some(error);
            return;
        }
        // Seed the field state from the first shared world. Spectators and
        // recordings can receive it without ever getting an own correction.
        let listening = self.cloak_ready;
        if !listening && shared_snapshot {
            self.cloak_ready = owner.recorded_snapshot().is_some();
        }
        self.complete |= owner.header[h::COMPLETE] != 0.;
        self.ack = self.ack.max(owner.header[h::ACK_INPUT]);
        // Whether this datagram carried his correction.
        let mut corrected = false;
        for at in 0..(owner.header[h::RECORDS] as usize).min(owner.leases.publications.len()) {
            let lease = owner.leases.publications[at] as usize;
            let Some(row) = lease.checked_mul(r::STRIDE).and_then(|at| owner.leases.records.get(at..))
                .and_then(|tail| tail.get(..r::STRIDE)) else {
                self.fault = Some("invalid snapshot record lease");
                return;
            };
            let kind = row[r::KIND] as u32;
            let id = row[r::ID] as u32;
            if matches!(kind, k::SUMMARY | k::COMBAT) {
                let offset = row[r::PAYLOAD_OFFSET] as usize;
                let length = row[r::PAYLOAD_LENGTH] as usize;
                if let Some(bytes) = owner.leases.payloads.get(offset..).and_then(|tail| tail.get(..length)) {
                    if kind == k::SUMMARY && self.roster.receive(row[r::SCHEMA] as u32, id, bytes).is_none() {
                        self.fault = Some("invalid roster summary");
                        return;
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == f64::from(swbf2_display_schema()) {
                        if let Err(error) = install_display(&mut self.swbf2_displays, self.swbf2_plan.as_ref(), self.control_family, id, row[r::GENERATION] as u32, bytes) {
                            self.fault = Some(error);
                            return;
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == f64::from(buffs::SCHEMA) {
                        if let Err(error) = install_buffs(&mut self.swbf2_buffs, id, bytes) {
                            self.fault = Some(error);
                            return;
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == f64::from(cloak::SCHEMA) {
                        let journal = &mut self.publications;
                        let heard = |id| if listening { journal.push_stealth_on(id) };
                        if let Err(error) = install_cloak(&mut self.swbf2_cloak, id, bytes, heard) {
                            self.fault = Some(error);
                            return;
                        }
                    }
                    if shared_snapshot && kind == k::SUMMARY && row[r::SCHEMA] == 6. {
                        install_uniform(&mut self.uniforms, tick as u32, id, row[r::GENERATION] as u32, bytes);
                    }
                    if shared_snapshot && kind == k::SUMMARY && row[r::SCHEMA] == bfe_sim::wire::melee::SCHEMA {
                        let slot = row[r::ID] - bfe_sim::wire::melee::ID_BASE;
                        let life = row[r::GENERATION] as u32;
                        if (0. ..l::SLOTS as f64).contains(&slot) && slot.fract() == 0. {
                            let slot = slot as u32;
                            self.combat_changed[slot as usize] = tick as u32;
                            if bytes.is_empty() {
                                if self.swbf2_combat_displays.get(&slot).is_some_and(|(known, _)| *known <= life) {
                                    self.swbf2_combat_displays.remove(&slot);
                                }
                            } else if let Some(display) = bfe_sim::wire::melee::Display::decode(bytes)
                                .filter(|_| self.swbf2_combat_displays.get(&slot).is_none_or(|(known, _)| life >= *known))
                            {
                                self.swbf2_combat_displays.insert(slot, (life, display));
                            }
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == bfe_sim::wire::thrown::SCHEMA {
                        let slot = row[r::ID] - bfe_sim::wire::thrown::ID_BASE;
                        let life = row[r::GENERATION] as u32;
                        if (0. ..f64::from(u16::MAX)).contains(&slot) && slot.fract() == 0. {
                            let slot = slot as u32;
                            if bytes.is_empty() {
                                if self.swbf2_throws.get(&slot).is_some_and(|(known, _)| *known <= life) {
                                    self.swbf2_throws.remove(&slot);
                                }
                            } else if let Some(throw) = bfe_sim::wire::thrown::Throw::decode(bytes)
                                .filter(|_| self.swbf2_throws.get(&slot).is_none_or(|(known, _)| life >= *known))
                            {
                                self.swbf2_throws.insert(slot, (life, throw));
                            }
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == bfe_sim::wire::turret_aim::SCHEMA {
                        if shared_snapshot {
                            self.fault = Some("a Battlefront II record this match does not carry");
                            return;
                        }
                        if bytes.is_empty() {
                            if self.own.turret_ask.is_some_and(|(_, cur_id, _)| cur_id == id) {
                                self.own.turret_ask = None;
                            }
                        } else if let Some(ask) = bfe_sim::wire::turret_aim::decode(bytes) {
                            self.own.turret_ask = Some((tick, id, ask));
                        }
                    }
                    // A hero's own combo state and a missile warning travel only in his own datagram: they are read whole
                    // from the session after this loop, never from the changes that reach here.
                    if kind == k::SUMMARY && [bfe_sim::wire::own_melee::SCHEMA, bfe_sim::wire::missile_warning::SCHEMA].contains(&row[r::SCHEMA]) && shared_snapshot {
                        self.fault = Some("a Battlefront II record this match does not carry");
                        return;
                    }
                    if kind == k::SUMMARY && super::mission::Mission::carries(row[r::SCHEMA] as u16) {
                        // Only a battle whose registry named a mission has one.
                        // An empty field is its removal.
                        let installed = self.mission.as_mut().ok_or("a mission record in a battle without a mission")
                            .and_then(|mission| if bytes.is_empty() { mission.remove(row[r::SCHEMA] as u16, id) } else { mission.install(row[r::SCHEMA] as u16, id, bytes) });
                        if let Err(error) = installed {
                            self.fault = Some(error);
                            return;
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == f64::from(bfe_sim::wire::world_anim::SCHEMA) {
                        use bfe_sim::wire::world_anim::asteroids;
                        // The battle's world animation clocks (a map without terrain's
                        // too) and its scripted rocks are independently removable.
                        if id == asteroids::ID {
                            if let Err(error) = install_asteroids(&mut self.asteroid_looks, bytes) {
                                self.fault = Some(error);
                                return;
                            }
                        } else if id != 0 {
                            self.fault = Some("invalid Battlefront II world animation field");
                            return;
                        } else if bytes.is_empty() {
                            self.world_anim_clocks = None;
                            if let Some(space) = self.space_online.as_mut() { space.set_anim_clocks(&[]); }
                        } else {
                            let clocks = self.world_anim_clocks.get_or_insert_with(|| Vec::with_capacity(bfe_sim::wire::world_anim::MAX_GROUPS));
                            let read = bfe_sim::wire::revisions::split_revision(bytes)
                                .and_then(|(revision, body)| if matches!(revision, bfe_sim::wire::world_anim::CLOCKS_ONLY | bfe_sim::wire::world_anim::REVISION) { Ok(body) } else { Err("invalid Battlefront II world animation field") })
                                .and_then(|body| bfe_sim::wire::world_anim::read_into(id, body, clocks));
                            if let Err(error) = read {
                                self.fault = Some(error);
                                return;
                            }
                            if let Some(space) = self.space_online.as_mut() { space.set_anim_clocks(clocks); }
                        }
                    }
                    if kind == k::SUMMARY && row[r::SCHEMA] == 7. {
                        if let Some(space) = self.space_online.as_mut() {
                            space.receive_building_summary(id, bytes);
                        } else {
                            note_building_look(&mut self.building_looks, id, bytes);
                        }
                    }
                    if kind == k::SUMMARY && super::space_receiver::OnlineSpace::carries(row[r::SCHEMA] as u16) {
                        let installed = self.space_online.as_mut().ok_or("a space record in a battle without space")
                            .and_then(|space| space.receive_field_at(tick as u32, row[r::SCHEMA] as u16, id, bytes));
                        match installed {
                            Ok(true) => {
                                if let Some(space) = &self.space_online {
                                    self.doors.publish(tick, &space.door_states);
                                }
                            }
                            Ok(false) => {}
                            Err(error) => {
                                self.fault = Some(error);
                                return;
                            }
                        }
                        // A server that does not name the world animation record sends
                        // a map without terrain's clocks only here.
                        if row[r::SCHEMA] == f64::from(bfe_sim::wire::space::FRIGATES_SCHEMA) && !self.names_world_anim() {
                            if let Some(space) = self.space_online.as_mut() {
                                let held = self.world_anim_clocks.get_or_insert_with(|| Vec::with_capacity(bfe_sim::wire::space::MAX_ANIM_GROUPS));
                                bfe_sim::space::world_anim::SpaceWorldAnims::clocks_from_space_record(space.frigate_clocks(), held);
                                space.set_anim_clocks(held);
                            }
                        }
                    }
                    self.publications.push(row, bytes);
                }
                continue;
            }
            if kind == k::MOUNT {
                self.publications.push(row, &[]);
                continue;
            }
            if kind == k::SEAT {
                if let Some(&index) = self.indices.get(&(k::SOLDIER, id)).or_else(|| self.indices.get(&(k::DROIDEKA, id))) {
                    if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                        self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&row[r::SEAT_PRESENT..=r::SEAT_INDEX]);
                    }
                }
                continue;
            }
            if kind == k::CORRECTION && (!self.spectator || row[r::ID] == self.own.id) {
                self.own.id = row[r::ID];
                let offset = row[r::PAYLOAD_OFFSET] as usize;
                let length = row[r::PAYLOAD_LENGTH] as usize;
                let Some(bytes) = owner.leases.payloads.get(offset..).and_then(|tail| tail.get(..length)) else {
                    continue;
                };
                let Ok(head) = decode_own_player_header(bytes) else {
                    self.fault = Some("invalid own correction");
                    return;
                };
                if self.control_family == bfe_family::GameFamily::Swbf1 && names_mark(bytes, &head) {
                    self.fault = Some("a marked target in a Battlefront battle");
                    return;
                }
                // A 2005 match commits a combat checkpoint only with the own
                // correction of its epoch, tick, unit and life.
                self.combat_parts.accept(bfe_sim::wire::checkpoint::Anchor { epoch: self.epoch as u16, tick: row[r::TICK] as u32,
                    subject: id, life: row[r::GENERATION] as u32 });
                let Some(checkpoint) = self.checkpoint.get_mut(..bytes.len()) else {
                    self.fault = Some("invalid own correction length");
                    return;
                };
                checkpoint.copy_from_slice(bytes);
                self.checkpoint_length = bytes.len();
                let mount = bfe_sim::prediction::corrections::own_mounted(bytes).ok().flatten();
                self.own.mount_kind = mount.as_ref().map_or(0, |mount| {
                    if mount.mode == 3 {
                        k::TURRET
                    } else {
                        k::VEHICLE
                    }
                });
                let seat_mark = mount.as_ref().and_then(|mount| mount.mark);
                self.own.mount = mount.map(|mount| (mount.id, mount.generation, mount.index as usize));
                self.own.turret_ask = None;
                self.own.remote = None;
                self.own.remote_weapons = [None, None];
                if let Ok(own_state) = bfe_sim::prediction::corrections::decode_own_player(Some(bytes), true) {
                    if let Some(rem) = own_state.remote {
                        if let Some(rem_bytes) = rem.payload.get(bytes) {
                            if let Ok(recon) = bfe_sim::prediction::corrections::decode_recon_header(Some(rem_bytes)) {
                                if recon.bits & 2 != 0 && recon.bits & 1 == 0 {
                                    self.own.remote = Some((rem.id, rem.generation, rem.definition_id as usize));
                                    self.own.remote_yaw = recon.numbers[0];
                                    self.own.remote_pitch = recon.numbers[1];
                                    self.own.remote_health = recon.numbers[2];
                                    self.own.remote_countdown = recon.numbers[3];
                                    self.own.remote_zoom_step = recon.zoom_step;
                                    self.own.remote_position = recon.position;
                                    self.own.remote_velocity = recon.velocity;
                                    let mut cursor = recon.cursor;
                                    for slot in 0..(recon.weapon_count as usize).min(2) {
                                        if let Ok(wp) =
                                            bfe_sim::prediction::corrections::decode_recon_payload(rem_bytes, cursor)
                                        {
                                            cursor = wp.cursor;
                                            if let Ok(w) = bfe_sim::prediction::corrections::decode_weapon(
                                                wp.payload.get(rem_bytes),
                                            ) {
                                                self.own.remote_weapons[slot] = Some((w.numbers, w.flags, w.level));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                self.own.health = head.health;
                self.own.vehicle = head.vehicle_id as f64;
                self.own.vehicle_generation = head.vehicle_generation as f64;
                self.own.body_schema = head.body_schema;
                self.own.walker = head.body_schema == 10 && head.vehicle_id == 0;
                self.own.flight = None;
                self.own.flight_warning = 0;
                self.own.flight_can_land = false;
                self.own.flight_power = 0.;
                if let Some(body) = head.body.get(bytes) {
                    if body.len() > self.body_bytes.len() {
                        self.fault = Some("own body exceeds prediction reservation");
                        return;
                    }
                    self.body_length = body.len();
                    self.body_bytes[..body.len()].copy_from_slice(body);
                }
                self.own.generation = row[r::GENERATION];
                self.own.class = head.class_id as usize;
                self.own.team = head.team;
                self.own.dead = head.dead != 0;
                self.own.removed = head.removed != 0;
                self.own.alive = head.dead == 0 && head.removed == 0;
                self.own.tick = tick;
                corrected = true;
                self.own.zoom = head.zoom;
                self.own.zoom_step = head.zoom_step;
                self.own.shield = None;
                self.own.shield_on = false;
                // A driver's record names his marked target beside his seat, any other's with his body.
                self.own.power_lock = seat_mark;
                use bfe_sim::movement::soldier::swbf2::body as swbf2_body;
                if head.body_schema == 6 || head.body_schema == swbf2_body::SCHEMA {
                    // A 2005 soldier's body holds the same compact body after its revision.
                    let body = head.body.get(bytes);
                    let compact = if head.body_schema == 6 { body } else {
                        body.and_then(|b| swbf2_body::revision_body(b).ok()).and_then(|b| b.get(..swbf2_body::compact_len(b)?))
                    };
                    self.own.apply_compact_soldier(compact);
                    // After the movement state: his busy flags and his power lock, while one holds.
                    let suffix = body.filter(|_| head.body_schema == swbf2_body::SCHEMA)
                        .and_then(|b| swbf2_body::revision_body(b).ok())
                        .and_then(|b| b.get(swbf2_body::compact_len(b)?..));
                    self.own.swbf2_busy = suffix.is_some_and(swbf2_body::busy);
                    self.own.power_lock = suffix
                        .and_then(|suffix| swbf2_body::split_lock(suffix).ok())
                        .and_then(|(_, lock)| lock);
                } else if head.body_schema == bfe_sim::wire::space::OWN_BODY_SCHEMA {
                    let ack_seq = owner.header[h::ACK_INPUT] as u32;
                    if let (Some(body_raw), Some(space)) = (head.body.get(bytes), self.space_online.as_mut()) {
                        match space.receive_own(body_raw, ack_seq, tick as u32) {
                            Ok(bfe_sim::wire::space::OwnSpaceBody::Pilot(p)) => {
                                self.own.position = p.position;
                                self.own.velocity = p.velocity;
                                self.own.grounded = false;
                                self.own.settled = false;
                                self.own.swbf2_busy = false;
                                self.own.flight = Some(p.state);
                                self.own.flight_can_land = p.can_land;
                                self.own.flight_warning = u8::from(p.oob_warning);
                                if let Some(history) = &mut self.space {
                                    space.apply_own_to_latest(self.own.team, self.mission.as_deref(), history);
                                }
                            }
                            Ok(bfe_sim::wire::space::OwnSpaceBody::Chair(c)) => {
                                self.own.position = c.feet;
                                self.own.velocity = [0.; 3];
                                self.own.grounded = false;
                                self.own.settled = false;
                                self.own.swbf2_busy = false;
                                if let Some(history) = &mut self.space {
                                    space.apply_own_to_latest(self.own.team, self.mission.as_deref(), history);
                                }
                            }
                            Err(error) => {
                                self.fault = Some(error);
                                return;
                            }
                        }
                    }
                } else if self.own.walker {
                    if let Ok(body) = decode_droideka(head.body.get(bytes)) {
                        self.own.position = body.vectors[0];
                        self.own.velocity = body.vectors[1];
                        self.own.yaw = body.numbers[0];
                        self.own.pitch = body.numbers[1];
                        self.own.walker_mode = body.mode;
                        self.own.walker_reverse = body.flags & 2 != 0;
                        self.own.walker_time = body.numbers[3];
                        self.own.walker_legs = body.numbers[4];
                        self.own.walker_roll = body.numbers[6];
                        self.own.walker_lean = body.numbers[7];
                        self.own.walker_gun = body.numbers[11];
                        self.own.shield = body.shield;
                        self.own.shield_on = body.flags & 16 != 0;
                        self.own.power_lock = body.lock;
                        self.own.posture = (body.mode >= 11) as usize;
                        self.own.air = 0;
                        self.own.dive = 0.;
                        self.own.lock = 0.;
                        self.own.grounded = body.flags & 1 != 0;
                        self.own.settled = true;
                        self.own.swbf2_busy = false;
                    }
                } else if head.body_schema == 7 {
                    if bfe_sim::prediction::corrections::decode_compact_flight_into(
                        head.body.get(bytes),
                        true,
                        [true; 9],
                        [true; 4],
                        &mut self.flight,
                    )
                    .is_ok()
                    {
                        self.own.position = self.flight.vectors[0];
                        self.own.velocity = self.flight.vectors[1];
                        self.own.yaw = self.flight.seat[0].value;
                        self.own.pitch = self.flight.seat[1].value;
                        self.own.grounded = false;
                        self.own.settled = false;
                        self.own.swbf2_busy = false;
                        use bfe_sim::gen::ClientFlightEnumField as field;
                        self.own.flight = Some(self.flight.enums[field::State as usize]);
                        self.own.flight_warning = self.flight.enums[field::Warning as usize];
                        self.own.flight_can_land = self.flight.enums[field::Reason as usize]
                            == bfe_sim::flight::Message::PressSpace as u8;
                        self.own.flight_power = self.flight.numbers.get(15).copied().filter(|v| v.is_finite()).unwrap_or(100.);
                    }
                } else if head.body_schema == 10 {
                    if let Ok(body) = bfe_sim::prediction::corrections::decode_ground(head.body.get(bytes), true, [true; 2]) {
                        self.own.position = body.position;
                        self.own.velocity = body.velocity;
                        self.own.yaw = body.seat[0].value;
                        self.own.pitch = body.seat[1].value;
                        self.own.grounded = false;
                        self.own.settled = false;
                        self.own.swbf2_busy = false;
                    }
                }
                self.own_fact.fill(0.);
                let fact = &mut self.own_fact;
                fact[r::KIND] = if self.own.walker { k::DROIDEKA } else { k::SOLDIER } as f64;
                fact[r::ID] = self.own.id;
                fact[r::GENERATION] = self.own.generation;
                fact[r::CLASS_ID] = self.own.class as f64;
                fact[r::TEAM] = self.own.team as f64;
                fact[r::POSITION..r::POSITION + 3].copy_from_slice(&self.own.position);
                fact[r::VELOCITY..r::VELOCITY + 3].copy_from_slice(&self.own.velocity);
                fact[r::YAW] = self.own.yaw;
                fact[r::PITCH] = self.own.pitch;
                fact[r::POSTURE] = self.own.posture as f64;
                fact[r::STATE] = self.own.air as f64;
                fact[r::HEALTH] = self.own.health;
                fact[r::DEAD] = (!self.own.alive) as u8 as f64;
                if self.own.walker {
                    fact[r::MODE] = self.own.walker_mode as f64;
                    fact[r::REVERSE] = self.own.walker_reverse as u8 as f64;
                    fact[r::TIME] = self.own.walker_time;
                    fact[r::LEGS] = self.own.walker_legs;
                    fact[r::ROLL] = self.own.walker_roll;
                    fact[r::LEAN] = self.own.walker_lean;
                    fact[r::SHIELD] = self.own.shield.unwrap_or(-1.);
                    fact[r::SHIELD_ON] = self.own.shield_on as u8 as f64;
                }
                fact[r::SEAT_PRESENT..=r::SEAT_INDEX].fill(0.);
                if let Some((id, generation, index)) = self.own.mount {
                    fact[r::SEAT_PRESENT] = 1.;
                    fact[r::SEAT_VEHICLE_ID] = id as f64;
                    fact[r::SEAT_VEHICLE_GENERATION] = generation as f64;
                    fact[r::SEAT_INDEX] = index as f64;
                }
                if let Ok((_, mut weapons)) = bfe_sim::prediction::corrections::own_weapons(bytes) {
                    if let Some(Ok(weapon)) = weapons.next() {
                        fact[r::WEAPON] = weapon.id as f64;
                    }
                }
                self.corrected_sequence = owner.header[h::ACK_INPUT];
                self.corrections = self.corrections.saturating_add(1);
                if head.body_schema != bfe_sim::wire::space::OWN_BODY_SCHEMA {
                    if let Some(space) = self.space_online.as_mut() {
                        space.clear_own();
                        if let Some(history) = &mut self.space {
                            space.apply_own_to_latest(self.own.team, self.mission.as_deref(), history);
                        }
                    }
                }
                continue;
            }
            if kind == k::TOMBSTONE {
                self.publications.push(row, &[]);
                for removed in UNIT_KINDS {
                    if let Some(&index) = self.indices.get(&(removed, id)) {
                        if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                            self.indices.remove(&(removed, id));
                            self.facts[index].fill(0.);
                            self.free.push(index);
                        }
                    }
                }
                continue;
            }
            if kind == k::TURRET {
                if let Some(space) = self.space_online.as_mut() {
                    space.receive_gun(row[r::BUILDING] as usize, row[r::STATE], row[r::TEAM], row[r::HEALTH]);
                }
            }
            if kind > k::REMOTE {
                continue;
            }
            let index = if let Some(&index) = self.indices.get(&(kind, id)) {
                index
            } else {
                let Some(index) = self.free.pop() else {
                    self.refused = self.refused.saturating_add(1);
                    continue;
                };
                self.indices.insert((kind, id), index);
                index
            };
            let seat = if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                Some([
                    self.facts[index][r::SEAT_PRESENT],
                    self.facts[index][r::SEAT_VEHICLE_ID],
                    self.facts[index][r::SEAT_VEHICLE_GENERATION],
                    self.facts[index][r::SEAT_INDEX],
                ])
            } else {
                None
            };
            self.facts[index].copy_from_slice(row);
            if let Some(seat) = seat {
                self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&seat);
            }
        }
        if shared_snapshot {
            use bfe_sim::wire::{melee, revisions::{COMBAT_DISPLAY, Use}};
            // World changes arrive part by part. If a packet showing a fall
            // arrives but another part is lost, the server can still be using
            // the standing pose as its baseline. Getting up can then take
            // zero bytes on the wire. A late last part can also complete a
            // baseline after a newer partial publication. Read that complete
            // world's retained values, preserving newer changes per soldier.
            let readable = self.swbf2_plan.as_ref().is_none_or(|plan| {
                plan.of(COMBAT_DISPLAY) == Use::Revision(melee::REVISION)
            });
            if let Some(world) = owner.recorded_snapshot().filter(|world| {
                self.combat_complete.is_none_or(|checked| world.tick() > checked)
            }) {
                let at = world.tick();
                self.swbf2_combat_displays.retain(|slot, _| self.combat_changed[*slot as usize] >= at);
                for (id, schema, life, bytes) in world.fields() {
                    if schema == 6 {
                        install_uniform(&mut self.uniforms, at, id, life, bytes);
                    }
                    if !readable || schema != melee::SCHEMA as u16 { continue; }
                    let Some(slot) = id.checked_sub(melee::ID_BASE as u32) else { continue };
                    if self.combat_changed.get(slot as usize).is_some_and(|&changed| changed < at) {
                        if let Some(display) = melee::Display::decode(bytes) {
                            self.swbf2_combat_displays.insert(slot, (life, display));
                        }
                    }
                }
                self.combat_complete = Some(at);
            }
        }
        // His own combo record belongs to the correction this datagram carried and to nothing else: the record as
        // the session rebuilt this datagram's summaries (its baseline's with this datagram's changes, sent only while
        // it changes), for his soldier, none when they hold none. A datagram without his correction (a late one
        // among them) leaves it with the correction it belongs to.
        if corrected && !shared_snapshot {
            let id = (self.own.id as u32).checked_add(bfe_sim::wire::melee::ID_BASE as u32);
            self.own.hero_combo = id.and_then(|id| {
                let (life, bytes) = owner.own_field(bfe_sim::wire::own_melee::SCHEMA as u16, id)?;
                bfe_sim::wire::own_melee::OwnMelee::decode(bytes).map(|record| (tick, id, life, record))
            });
            self.own.missile = owner.own_field(bfe_sim::wire::missile_warning::SCHEMA as u16, 0)
                .and_then(|(_, bytes)| bfe_sim::wire::missile_warning::decode(bytes));
        }
        for at in 0..(owner.header[h::SEATS] as usize).min(owner.leases.seats.len()) {
            let lease = owner.leases.seats[at] as usize;
            let Some(row) = lease.checked_mul(r::STRIDE).and_then(|at| owner.leases.records.get(at..))
                .and_then(|tail| tail.get(..r::STRIDE)) else {
                self.fault = Some("invalid snapshot record lease");
                return;
            };
            let id = row[r::ID] as u32;
            if let Some(&index) = self.indices.get(&(k::SOLDIER, id)).or_else(|| self.indices.get(&(k::DROIDEKA, id))) {
                if self.facts[index][r::GENERATION] == row[r::GENERATION] {
                    self.facts[index][r::SEAT_PRESENT..=r::SEAT_INDEX].copy_from_slice(&row[r::SEAT_PRESENT..=r::SEAT_INDEX]);
                }
            }
        }
        let complete = owner.header[h::COMPLETE] != 0.;
        drop(owner);
        self.reconcile_completed_facts();
        if complete {
            if let (Some(space), Some(history)) = (self.space_online.as_mut(), self.space.as_mut()) {
                space.publish_snapshot(tick as u32, self.own.team, self.mission.as_deref(), history);
            }
            if let Some(doors) = self.ground_doors.as_mut() {
                // The soldiers held here and the player's own, as `active` lists them.
                let own = (self.corrections != 0
                    && !self.own.removed
                    && self.indices.get(&(k::SOLDIER, self.own.id as u32)).is_none()
                    && self.indices.get(&(k::DROIDEKA, self.own.id as u32)).is_none())
                    .then_some(&self.own_fact);
                let rows = self.indices.values().map(|&index| &self.facts[index]).chain(own);
                if let Some(states) = doors.step(tick, rows) {
                    self.doors.publish(tick, states);
                }
            }
        }
    }
    // Reliable bootstrap is cold. Repeated input receipts instead borrow
    // strings and fixed arrays directly from their current transport message.
    fn text(&mut self, bytes: &[u8], now: f64) {
        if self.swbf2_plan.is_none() {
            self.released_text(bytes, now);
        } else {
            self.swbf2_text(bytes, now);
        }
    }
    fn chat_line(&mut self, bytes: &[u8], now: f64) {
        let waiting = waiting_line(bytes);
        // A held battle's count changes every second: it shows mid-screen, not as a line of chat each time.
        if !matches!(waiting, Some((Some(_), true))) {
            if let Err(error) = super::chat::receive(bytes, &mut self.chat, now) {
                self.fault = Some(error);
            }
        }
        if let Some((words, held)) = waiting {
            (self.waiting_for_players, self.waiting_held) = (words, held);
        }
    }
    fn released_text(&mut self, bytes: &[u8], now: f64) {
        let m = match read_server_message(bytes) {
            Ok(message) => message,
            Err(reason) => { self.fault = Some(reason); return; }
        };
        match m.kind {
            "chat" => {
                self.chat_line(bytes, now);
            }
            "entity-registry" => {
                if self.registry {
                    self.fault = Some("duplicate entity registry");
                    return;
                }
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
                    return;
                };
                let mut wanted = self.expected.clone();
                // Epoch is an authority lease, not authored content. All table
                // names and input profiles still have to match local content.
                let epoch = value["registry"]["contentEpoch"].as_u64().unwrap_or(0);
                if epoch == 0 || epoch > u32::MAX as u64 {
                    self.fault = Some("invalid content epoch");
                    return;
                }
                wanted["contentEpoch"] = epoch.into();
                self.deployed = deployed_paths(&value);
                if let Some(save)=&mut self.recording {save.registry(&wanted, self.deployed.as_deref().unwrap_or(&[])); }
                if value["registry"] != wanted {
                    self.fault = Some("entity content/input registry mismatch");
                    return;
                }
                self.registry = true;
            }
            // Registry ordering is a protocol prerequisite. An authenticated
            // connection is not yet subscribed until Client sends start.
            "welcome" => {
                if !self.registry || self.welcomed {
                    self.fault = Some("unexpected battle welcome");
                    return;
                }
                self.welcomed = true;
                self.show_names = welcome_shows_names(bytes);
                self.spawn_protection = welcome_spawn_protection(bytes);
                self.opening_spawn = welcome_opening_spawn(bytes);
                self.team_select = m.team_select;
                self.spectator = m.spectator;
                self.own.id = m.player_id.unwrap_or(-1.);
                self.epoch = m.epoch.unwrap_or(1.);
                if let Some(t) = m.tick {
                    self.latest = t;
                    self.estimator.arrive(t, now / 1000., 0.);
                }
            }
            "gameplay-events" => {
                if let Err(error) = super::events::receive(bytes, &mut self.publications) {
                    self.fault = Some(error);
                }
            }
            "input-ack" => {
                if m.epoch == Some(self.epoch) && m.generation == Some(self.own.generation) {
                    if m.ack.unwrap_or(0.) > self.ack {
                        self.ack_tick = m.ack_tick.unwrap_or(0.);
                        self.ack_server_tick = m.server_tick.unwrap_or(0.);
                    }
                    self.server_dropped = self.server_dropped.max(m.dropped.unwrap_or(0.));
                    self.ack = self.ack.max(m.ack.unwrap_or(0.));
                    if let Some(t) = m.server_tick {
                        self.latest = self.latest.max(t);
                        self.estimator.arrive(t, now / 1000., 0.);
                    }
                }
            }
            "entity-edge-results" => {
                if m.epoch == Some(self.epoch) && m.generation == Some(self.own.generation) {
                    m.results.record(&mut self.received, &mut self.outcomes, &mut self.expired);
                    for &id in &m.received.values[..m.received.count] {
                        self.received.add(id);
                    }
                }
            }
            "map-ballot" => self.voting.receive(bytes, now),
            "match" => {
                self.voting.announced(bytes);
                // A refused announcement also ends the one it replaces: nothing pending stays.
                self.announce_match(bytes, m.query.unwrap_or_default(), m.delay_ms, now);
            }
            "next-battle" => {
                if let Some(next) = &mut self.next_match { next.read_tally(bytes); }
            }
            "ping" => {
                // A paused receiver retains a bounded heartbeat batch. A full
                // bank replaces the oldest, just like replaceable receipts.
                if self.pong_count == self.pongs.len() {
                    self.pong_sent();
                }
                self.pongs[(self.pong_at + self.pong_count) % self.pongs.len()] = m.time;
                self.pong_count += 1;
            }
            "gameplay-error" | "version-error" => {
                self.fault_detail.clear();
                self.fault_detail.extend(m.message.as_ref().map_or("server rejected battle admission", Notice::text).chars().take(240));
                self.fault = Some("server rejected battle admission");
            }
            _ => {}
        }
    }
    fn announce_match(&mut self, bytes: &[u8], query: String, delay: Option<f64>, now: f64) {
        if let Err(error) = super::rotation::NextMatch::announce(&mut self.next_match, query, delay, now) {
            self.next_match = None;
            self.fault = Some(error);
        } else if let Some(next) = &mut self.next_match {
            next.read_scenario(bytes);
        }
    }

    fn swbf2_text(&mut self, bytes: &[u8], now: f64) {
        let m = match read_server_message(bytes) {
            Ok(message) => message,
            Err(reason) => { self.fault = Some(reason); return; }
        };
        match m.kind {
            "chat" => {
                self.chat_line(bytes, now);
            }
            "entity-registry" => {
                if self.registry {
                    self.fault = Some("duplicate entity registry");
                    return;
                }
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
                    return;
                };
                let mut wanted = self.expected.clone();
                let epoch = value["registry"]["contentEpoch"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
                if epoch == 0 {
                    self.fault = Some("invalid content epoch");
                    return;
                }
                wanted["contentEpoch"] = epoch.into();
                self.deployed = deployed_paths(&value);
                if let Some(save)=&mut self.recording {save.registry(&wanted, self.deployed.as_deref().unwrap_or(&[])); }
                if value["registry"] != wanted {
                    self.fault = Some("entity content/input registry mismatch");
                    return;
                }
                // A 2005 match's dictionaries travel as records beside the registry.
                if let (Some(plan), Some(records)) = (&self.swbf2_plan, value.get("records")) {
                    let Some(records) = records.as_array().filter(|r| r.len() <= bfe_sim::wire::revisions::MAX_KINDS) else {
                        self.fault = Some("invalid entity registry");
                        return;
                    };
                    for record in records {
                        use bfe_sim::wire::{mission, revisions};
                        match revisions::recorded(plan, record) {
                            Ok(None) => {}
                            // The mission's teams and their classes, by the ids of
                            // the registry just matched; one record names them.
                            Ok(Some((revisions::REGISTRY, body))) if self.mission.is_none() => {
                                match mission::Roster::read(body, |id| self.registered("classes", id).is_some()) {
                                    Ok(roster) => {
                                        if let Some(save)=&mut self.recording {save.roster(&roster);}
                                        self.mission = Some(Box::new(super::mission::Mission::new(&roster, |id| self.registered("classes", id))));
                                    }
                                    Err(error) => { self.fault = Some(error); return; }
                                }
                            }
                            Ok(Some(_)) => { self.fault = Some("a Battlefront II registry record this build does not read"); return; }
                            Err(error) => { self.fault = Some(error); return; }
                        }
                    }
                }
                self.registry = true;
            }
            "welcome" => {
                if !self.registry || self.welcomed {
                    self.fault = Some("unexpected battle welcome");
                    return;
                }
                // Prediction needs the mission's flight settings before its first tick.
                match welcome_flight(bytes) {
                    Some((ceiling, regions)) => {
                        self.flight_ceiling = Some(ceiling);
                        self.landing_regions = regions;
                    }
                    None => {
                        self.fault = Some("invalid flight settings in the Battlefront II welcome");
                        return;
                    }
                }
                self.welcomed = true;
                self.show_names = welcome_shows_names(bytes);
                self.spawn_protection = welcome_spawn_protection(bytes);
                self.opening_spawn = welcome_opening_spawn(bytes);
                self.team_select = m.team_select;
                self.spectator = m.spectator;
                self.own.id = m.player_id.unwrap_or(-1.);
                self.epoch = m.epoch.unwrap_or(1.);
                if let Some(t) = m.tick {
                    self.latest = t;
                    self.estimator.arrive(t, now / 1000., 0.);
                }
            }
            "gameplay-events" => {
                if let Err(error) = super::events::receive(bytes, &mut self.publications) {
                    self.fault = Some(error);
                }
            }
            "input-ack" => {
                if m.epoch == Some(self.epoch) && m.generation == Some(self.own.generation) {
                    let ack = m.ack.unwrap_or(0.);
                    if ack > self.ack_measured {
                        self.ack_measured = ack;
                        self.ack_tick = m.ack_tick.unwrap_or(0.);
                        self.ack_server_tick = m.server_tick.unwrap_or(0.);
                    }
                    self.server_dropped = self.server_dropped.max(m.dropped.unwrap_or(0.));
                    self.ack = self.ack.max(ack);
                    if let Some(t) = m.server_tick {
                        self.latest = self.latest.max(t);
                        self.estimator.arrive(t, now / 1000., 0.);
                    }
                }
            }
            "entity-edge-results" => {
                if m.epoch == Some(self.epoch) && m.generation == Some(self.own.generation) {
                    m.results.record(&mut self.received, &mut self.outcomes, &mut self.expired);
                    for &id in &m.received.values[..m.received.count] {
                        self.received.add(id);
                    }
                }
            }
            // A 2005 record on the reliable lane, read by the match's plan: an
            // optional one this build does not implement is skipped.
            "record" => {
                let Some(plan) = &self.swbf2_plan else { return };
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
                    self.fault = Some("invalid server message");
                    return;
                };
                match bfe_sim::wire::revisions::recorded(plan, &value) {
                    Ok(None) => {}
                    Ok(Some((bfe_sim::wire::revisions::NOTICE, body))) => {
                        let Some(mut mission) = self.mission.take() else {
                            self.fault = Some("a mission record in a battle without a mission");
                            return;
                        };
                        if let Err(error) = mission.notice(body, |id| self.registered("weapons", id)) { self.fault = Some(error); }
                        self.mission = Some(mission);
                    }
                    Ok(Some(_)) => self.fault = Some("a Battlefront II record a client in the battle does not read"),
                    Err(error) => self.fault = Some(error),
                }
            }
            "map-ballot" => self.voting.receive(bytes, now),
            "match" => {
                self.voting.announced(bytes);
                self.announce_match(bytes, m.query.unwrap_or_default(), m.delay_ms, now);
            }
            "next-battle" => {
                if let Some(next) = &mut self.next_match { next.read_tally(bytes); }
            }
            "ping" => {
                if self.pong_count == self.pongs.len() {
                    self.pong_sent();
                }
                self.pongs[(self.pong_at + self.pong_count) % self.pongs.len()] = m.time;
                self.pong_count += 1;
            }
            "gameplay-error" | "version-error" => {
                self.fault_detail.clear();
                self.fault_detail.extend(m.message.as_ref().map_or("server rejected battle admission", Notice::text).chars().take(240));
                self.fault = Some("server rejected battle admission");
            }
            _ => {}
        }
    }
    // The name a registry id has in one table of the matched registry.
    fn registered(&self, table: &str, id: u16) -> Option<String> {
        let rows = self.expected.get(table)?.as_array()?;
        rows.iter().find(|row| row[0].as_u64() == Some(id.into()))?.get(1)?.as_str().map(str::to_owned)
    }
    /// What a scripted 2005 battle's screens read of this moment; nothing in
    /// every other battle.
    pub fn observe_mission(&mut self, hud: &impl super::mission::Panel, replay: &super::replay::Replay) {
        let Some(mut mission) = self.mission.take() else { return };
        let mut view = self.mission_view.take();
        mission.observe(self, hud, replay, &mut view);
        self.mission_score = view.as_ref().map(|view| view.score);
        (self.mission, self.mission_view) = (Some(mission), view);
    }
    /// Whether a deployed id (one past the combat registry) names what this
    /// client's `local` deployed list does: always in a local battle; online
    /// only when the server named exactly these paths.
    pub fn deployed_agrees(&self, local: &[String]) -> bool {
        self.deployed_local || self.deployed.as_deref() == Some(local)
    }

    pub fn error(&self) -> Option<String> {
        self.fault.map(|error| if self.fault_detail.is_empty() { error.into() } else { self.fault_detail.clone() })
    }
    // NetworkSession echoes the application clock separately from UDP PING.
    // Serialize into the admitted buffer and keep it until reliable admission.
    pub fn pong(&mut self) -> Option<&[u8]> {
        if self.pong_count == 0 {
            return None;
        }
        use std::io::Write;
        let mut out = std::io::Cursor::new(&mut self.pong_bytes[..]);
        out.write_all(br#"{"type":"pong","time":"#).ok()?;
        serde_json::to_writer(&mut out, &self.pongs[self.pong_at]).ok()?;
        out.write_all(b"}").ok()?;
        let length = out.position() as usize;
        Some(&self.pong_bytes[..length])
    }
    pub fn pong_sent(&mut self) {
        if self.pong_count != 0 {
            self.pong_at = (self.pong_at + 1) % self.pongs.len();
            self.pong_count -= 1;
        }
    }
    pub fn active_slots(&self) -> impl Iterator<Item = (usize, &[f64; r::STRIDE])> {
        self.indices.values().map(|&index| (index, &self.facts[index]))
    }
    #[cfg(test)]
    pub(crate) fn set_test_row(&mut self, slot: usize, row: [f64; r::STRIDE]) {
        self.facts[slot] = row;
        self.indices.insert((row[r::KIND] as u32, row[r::ID] as u32), slot);
    }
    pub fn is_space_seated(&self, unit_slot: u32) -> bool {
        self.space_online.as_ref().is_some_and(|s| s.is_seated(unit_slot))
    }
    /// Whether this life rides out of sight in a craft. Its soldier record stays
    /// where it boarded: online the craft's seats say so, in a local battle its crew.
    pub(crate) fn aboard_craft(&self, id: (u32, u32)) -> bool {
        self.is_space_seated(id.0)
            || self.space.as_ref().and_then(|h| h.latest()).is_some_and(|f| f.hidden_crew.contains(&id))
    }
    pub fn space_mounted(&self) -> bool {
        self.space_online.as_ref().is_some_and(|s| s.own_body.is_some())
            || self.space.as_ref().and_then(|h| h.latest()).is_some_and(|f| f.mount.is_some() || f.chair.is_some())
    }
    pub fn in_space_chair(&self) -> bool {
        self.space_online.as_ref().is_some_and(|s| matches!(s.own_body, Some(bfe_sim::wire::space::OwnSpaceBody::Chair(_))))
            || self.space.as_ref().and_then(|h| h.latest()).is_some_and(|f| f.chair.is_some())
    }
    pub fn in_space_gunner(&self) -> bool {
        self.space_online.as_ref().is_some_and(|s| matches!(&s.own_body, Some(bfe_sim::wire::space::OwnSpaceBody::Pilot(p)) if p.seat != 0))
            || self.space.as_ref().and_then(|h| h.latest()).and_then(|f| f.cockpit).is_some_and(|c| c.seat != 0)
    }
    pub fn in_space_pilot(&self) -> bool {
        self.space_online.as_ref().is_some_and(|s| matches!(&s.own_body, Some(bfe_sim::wire::space::OwnSpaceBody::Pilot(p)) if p.seat == 0))
            || self.space.as_ref().and_then(|h| h.latest()).and_then(|f| f.cockpit).is_some_and(|c| c.seat == 0)
    }
    /// Aircraft bindings and saved perspective also apply in gunner seats.
    /// Only the pilot receives a flight body; passengers name their hull by lease.
    pub fn in_aircraft(&self) -> bool {
        if self.own.flight.is_some() || self.in_space_pilot() || self.in_space_gunner() {
            return true;
        }
        let Some((id, generation, _)) = self.own.mount.filter(|_| self.own.mount_kind == k::VEHICLE) else {
            return false;
        };
        let Some(&index) = self.indices.get(&(k::VEHICLE, id)) else { return false };
        let row = &self.facts[index];
        // Live aircraft publish Landed through Landing (0..3); ground hulls
        // publish 5. Destroyed and dying hulls no longer carry their crew.
        row[r::GENERATION] == generation as f64 && (0. ..4.).contains(&row[r::STATE])
    }
    pub(crate) fn in_gunner_seat(&self) -> bool {
        self.in_space_gunner()
            || self.in_space_chair()
            || self.own.mount.is_some_and(|(_, _, seat)| seat != 0 || self.own.mount_kind == k::TURRET)
    }
    /// Whether this seat drives flight input and uses the saved flight camera.
    pub fn uses_flight_controls(&self) -> bool {
        match self.control_family {
            bfe_family::GameFamily::Swbf1 => self.in_aircraft(),
            bfe_family::GameFamily::Swbf2 => self.space.as_ref().and_then(|s| s.latest()?.mount).is_some() || (!self.in_gunner_seat() && self.in_aircraft()),
        }
    }
    // One part of a multipart 2005 record, dispatched on the kind and
    // revision its own header names, read and checked first: refused when the
    // match carries that kind at another revision or does not name a kind this
    // build knows, ignored when this client skips an optional kind or the
    // match does not name a kind this build does not know, and taken only for a kind this
    // build reassembles (the combat checkpoint).
    fn checkpoint_part(&mut self, bytes: &[u8]) {
        use bfe_sim::wire::{checkpoint, revisions::COMBAT};
        let Some(plan) = &self.swbf2_plan else { return };
        // The part's header (kind, revision, index, count and extent) is
        // checked whole before anything is decided, then the kind and
        // revision against the match's plan, skipped parts included.
        let identity = match checkpoint::identity(bytes) { Ok(identity) => identity, Err(error) => { self.fault = Some(error); return } };
        match plan.skips(identity.kind, identity.revision) {
            Err(why) => self.fault = Some(why),
            Ok(true) => {}
            Ok(false) if identity.kind == COMBAT => {
                if let Err(error) = self.combat_parts.offer(bytes, COMBAT, identity.revision) { self.fault = Some(error); }
            }
            Ok(false) => self.fault = Some("a multipart Battlefront II record this build does not reassemble"),
        }
    }
    /// The combat checkpoint committed with the accepted own correction: its
    /// identity (that correction's epoch, tick, unit and life) and bytes.
    pub fn combat(&self) -> Option<(bfe_sim::wire::checkpoint::Identity, &[u8])> { self.combat_parts.complete() }
    /// The display of a 2005 soldier's life, if the latest one is of that life.
    pub fn swbf2_display(&self, slot: u32, life: u32) -> Option<&bfe_sim::movement::soldier::swbf2::body::Display> {
        self.swbf2_displays.get(&slot).filter(|(known, _)| *known == life).map(|(_, display)| display)
    }
    pub(crate) fn swbf2_max_health(&self, slot: u32, life: u32) -> Option<f64> {
        self.swbf2_display(slot, life)?.max_health.map(f64::from)
    }

    #[cfg(test)]
    pub(crate) fn insert_swbf2_max_health(&mut self, slot: u32, life: u32, maximum: u16) {
        let [lo, hi] = maximum.to_le_bytes();
        install_display(&mut self.swbf2_displays, None, bfe_family::GameFamily::Swbf2, 100_000 + slot,
            life, &[2, 0, 0, 0, 16, lo, hi]).unwrap();
    }

    /// None before any status field, zero for every life without a buff.
    pub(crate) fn swbf2_buff_mask(&self, (slot, life): (u32, u32)) -> Option<u8> {
        let &(known, mask) = self.swbf2_buffs.get(slot as usize)?;
        Some(if known == life { mask } else { 0 })
    }
    pub(crate) fn swbf2_buffed_lives(&self) -> impl Iterator<Item = ((u32, u32), u8)> + '_ {
        self.swbf2_buffs.iter().enumerate().filter_map(|(slot, &(life, mask))| {
            (mask != 0).then_some(((slot as u32, life), mask))
        })
    }

    #[cfg(test)]
    pub(crate) fn set_test_cloaks(&mut self, page: u32, rows: &[(u8, u32, u8, u8)]) {
        let mut payload = cloak::REVISION.to_le_bytes().to_vec();
        for &(offset, life, level, flags) in rows {
            payload.push(offset);
            payload.extend_from_slice(&life.to_le_bytes());
            payload.push(level);
            payload.push(flags);
        }
        let journal = &mut self.publications;
        install_cloak(&mut self.swbf2_cloak, page, &payload, |id| journal.push_stealth_on(id)).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn set_test_disguise(&mut self, slot: usize, life: u32, class: u16) {
        let mut roster = bfe_sim::wire::mission::Roster::default();
        roster.teams[0].classes.push(class);
        self.mission = Some(Box::new(super::mission::Mission::new(&roster, |id| Some(id.to_string()))));
        self.uniforms[slot] = (1, Some(life));
    }

    /// Everyone sees the same uniform, including the wearer and spectators.
    pub(crate) fn uniform(&self, row: &[f64; r::STRIDE]) -> Option<usize> {
        if self.control_family != bfe_family::GameFamily::Swbf2 || row[r::KIND] != f64::from(k::SOLDIER)
            || !super::mission::snapshot_body_alive(row) || row[r::HEALTH] <= 0. || row[r::SEAT_PRESENT] != 0.
            || self.uniforms.get(row[r::ID] as usize)?.1 != Some(row[r::GENERATION] as u32)
        {
            return None;
        }
        let other = match row[r::TEAM] { 1. => 1, 2. => 0, _ => return None };
        if let Some(mission) = &self.mission {
            return mission.uniforms[other].map(usize::from);
        }
        // Instant Action supplies the same script roster by name, without
        // the online registry packet.
        let name = self.mission_view.as_ref()?.admission.teams[other].classes.first()?;
        let ids = self.expected.get("classes")?.as_array()?;
        let class = ids.iter().find(|entry| entry[1].as_str() == Some(name.as_ref()))?;
        usize::try_from(class[0].as_u64()?).ok()
    }

    /// Allies still recognize their own soldier. Enemies see one of their
    /// own army, including the class and affiliation used by the HUD.
    pub(crate) fn apparent(&self, row: &[f64; r::STRIDE]) -> (u8, usize) {
        let team = row[r::TEAM] as u8;
        if matches!(team, 1 | 2) && self.own.team == 3 - team {
            if let Some(class) = self.uniform(row) { return (self.own.team, class); }
        }
        (team, row[r::CLASS_ID] as usize)
    }

    /// Replicated stealth-field state for `(slot, life)`: `(level 0..=1, stealthed, active)`.
    pub fn swbf2_cloak(&self, (slot, life): (u32, u32)) -> Option<(f64, bool, bool)> {
        let &(known, level, flags) = self.swbf2_cloak.get(slot as usize)?;
        (known == life && (level > 0 || flags != 0))
            .then_some((f64::from(level) / 255.0, flags & 1 != 0, flags & 2 != 0))
    }

    /// Whether `(slot, life)` is stealthed: any invisibility above zero.
    pub fn swbf2_stealthed(&self, id: (u32, u32)) -> bool {
        self.swbf2_cloak(id).is_some_and(|(_, stealthed, _)| stealthed)
    }

    /// Visual fade (`0.0` opaque .. `1.0` completely hidden) for `(slot, life)`.
    /// Self and allies see a translucent cloak shimmer; opponents fade out completely.
    pub fn swbf2_cloak_fade(&self, id: (u32, u32), friendly_or_self: bool) -> f64 {
        let Some((level, _, _)) = self.swbf2_cloak(id) else {
            return 0.0;
        };
        if friendly_or_self {
            (level * 0.72).clamp(0.0, 0.72)
        } else if level >= 0.95 {
            1.0
        } else {
            level.clamp(0.0, 1.0)
        }
    }
    /// Latest `0x0205` hero combat display for `(slot, life)`, if present.
    pub fn swbf2_combat_display(&self, slot: u32, life: u32) -> Option<bfe_sim::wire::melee::Display> {
        self.swbf2_combat_displays.get(&slot).filter(|(known, _)| *known == life).map(|(_, display)| *display)
    }
    /// His own combo state (record kind 38) with the tick it stands at, when the own datagram of his newest
    /// correction carried it (or kept it from its baseline) for the soldier, life and tick of that correction and
    /// he is alive: none otherwise, so a record never outlives its correction, his life or his slot.
    /// How far away the nearest missile after this player's own craft or vehicle is, in metres, while
    /// the 2005 game shows its warning: none on foot, for a rider without a gun, and in the 2004 game.
    pub fn missile_warning(&self) -> Option<f32> {
        self.own.missile.filter(|_| self.own.alive && !self.spectator)
    }
    pub fn swbf2_own_melee(&self) -> Option<(f64, bfe_sim::wire::own_melee::OwnMelee)> {
        let (tick, id, life, record) = self.own.hero_combo?;
        let slot = id.checked_sub(bfe_sim::wire::melee::ID_BASE as u32)?;
        (self.own.alive && tick == self.own.tick && f64::from(slot) == self.own.id && f64::from(life) == self.own.generation)
            .then_some((tick, record))
    }
    /// Whether the player's own living body is standing steady, grounded, deployed and free of incapacitations
    /// to change unit at a command post (mirrors `bfe_sim::battle::rules::post_change::steady`).
    pub fn own_steady_for_change(&self, held_by_creature: bool) -> bool {
        let own = &self.own;
        if !own.alive
            || own.mount.is_some()
            || own.remote.is_some()
            || own.vehicle != 0.
            || own.flight.is_some()
            || held_by_creature
        {
            return false;
        }
        if self
            .swbf2_combat_display(own.id as u32, own.generation as u32)
            .is_some_and(|d| d.choked.is_some() || d.tumble.is_some())
        {
            return false;
        }
        if own.walker {
            own.grounded && own.walker_mode < 11 && own.walker_mode != 3 && own.walker_mode != 4
        } else {
            own.grounded
                && own.settled
                && own.air == 0
                && own.dive == 0.
                && own.lock.is_finite()
                && own.lock <= 0.
                && !own.swbf2_busy
        }
    }
    /// Latest `0x0206` thrown lightsaber field for `(slot, life)`, if present.
    pub fn swbf2_throw(&self, slot: u32, life: u32) -> Option<bfe_sim::wire::thrown::Throw> {
        self.swbf2_throws.get(&slot).filter(|(known, _)| *known == life).map(|(_, throw)| *throw)
    }
    #[cfg(test)]
    pub(crate) fn set_test_swbf2_throw(&mut self, slot: u32, life: u32, throw: bfe_sim::wire::thrown::Throw) {
        self.swbf2_throws.insert(slot, (life, throw));
    }
    /// Newest shared snapshot (`BNS1`) tick received in this epoch.
    pub fn swbf2_summary_tick(&self) -> f64 {
        self.swbf2_summary_tick
    }
    /// The live record of one kind with this identity and generation. Ids are
    /// unique only within a kind: a dropped power-up's slot number and life can
    /// equal a hull's id and generation in the same snapshot.
    pub fn record(&self, kind: u32, id: f64, generation: f64) -> Option<&[f64; r::STRIDE]> {
        let &index = self.indices.get(&(kind, id as u32))?;
        let row = &self.facts[index];
        (row[r::GENERATION] == generation).then_some(row)
    }
    /// Ticks since the last word from the server came in, whatever it was. Measured from its arrival and not by the
    /// estimate of the server's clock: a server that stalls gives up ticks, and the estimate is then ahead for seconds.
    pub(super) fn silent_ticks(&self, now: f64) -> f64 {
        let clock = &self.estimator;
        if clock.count == 0. { return 0.; }
        let newest = (clock.at + clock.window - 1.) % clock.window;
        clock.offsets[newest as usize] + now / 1000. * clock.hz - self.latest
    }
    /// Remote slots advance monotonically within an epoch. A missing or
    /// older snapshot cannot confirm whether a newly announced life exists.
    pub(super) fn remote_active(&self, id: u32, generation: u32) -> Option<bool> {
        let own = self.own.remote.filter(|&(slot, _, _)| u32::from(slot) == id).map(|(_, life, _)| life);
        if own.is_some_and(|life| life > generation) {
            return Some(false);
        }
        if let Some(&index) = self.indices.get(&(k::REMOTE, id)) {
            let row = &self.facts[index];
            let life = row[r::GENERATION] as u32;
            if life >= generation {
                return Some(life == generation && row[r::ACTIVE] != 0.);
            }
        }
        // The pilot's own correction may precede the shared snapshot.
        (own == Some(generation)).then_some(true)
    }
    #[cfg(test)]
    pub(crate) fn insert_fact(&mut self, kind: u32, row: [f64; r::STRIDE]) {
        let index = self.free.pop().unwrap();
        self.indices.insert((kind, row[r::ID] as u32), index);
        self.facts[index] = row;
    }
    pub fn vehicle_seats(&self, id: u32, generation: u32) -> u16 {
        let mut seats = 0;
        for row in self.active().filter(|row| row[r::ID] != self.own.id && matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA)) {
            if row[r::SEAT_PRESENT] != 0.
                && row[r::SEAT_VEHICLE_ID] == id as f64
                && row[r::SEAT_VEHICLE_GENERATION] == generation as f64
            {
                seats |= 1u16.checked_shl(row[r::SEAT_INDEX] as u32).unwrap_or(0);
            }
        }
        // The own correction supersedes its delayed public seat lease.
        if let Some((_, _, index)) = self.own.mount.filter(|lease| {
            self.own.mount_kind == k::VEHICLE && lease.0 == id && lease.1 == generation
        }) {
            seats |= 1u16.checked_shl(index as u32).unwrap_or(0);
        }
        seats
    }
    /// Who sits where in a 2004 battle's vehicles, his team and the tick that says so, by the newest record of each man:
    /// the live one if it is newer than the last snapshot that came whole, or else that snapshot's.
    /// A part that comes after one of a later tick is not published, and once its tick is
    /// acknowledged the server does not send it again. The last argument is the slot of his live
    /// record, for another man than the player.
    pub fn leases(&self, mut seat: impl FnMut((u32, u32, usize), u8, f64, Option<usize>)) {
        let network = self.network.borrow();
        let whole = network.completed().next();
        let tick = whole.map_or(f64::NEG_INFINITY, |whole| whole.tick());
        let live = |id: f64| [k::SOLDIER, k::DROIDEKA].iter().find_map(|&kind| self.indices.get(&(kind, id as u32)));
        for rider in whole.iter().flat_map(|whole| whole.riders()).filter(|rider| rider.id != self.own.id) {
            // Without a live record he has been removed since, or came in such a part.
            let slot = live(rider.id).copied();
            if slot.map_or(rider.here, |slot| self.facts[slot][r::TICK] <= tick) {
                seat(rider.lease, rider.team, tick, slot);
            }
        }
        for (slot, row) in self.active_slots() {
            if row[r::TICK] > tick && row[r::ID] != self.own.id && matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) {
                if let Some(lease) = seat_lease(row) {
                    seat(lease, row[r::TEAM] as u8, row[r::TICK], Some(slot));
                }
            }
        }
        // The own correction supersedes the player's delayed public lease.
        if let Some(lease) = self.own.mount.filter(|_| self.own.mount_kind == k::VEHICLE) {
            seat(lease, self.own.team, self.own.tick, None);
        }
    }
    pub fn active(&self) -> impl Iterator<Item = &[f64; r::STRIDE]> {
        self.indices.values().map(|&index| &self.facts[index]).chain(std::iter::once(&self.own_fact).filter(|_| {
            self.corrections != 0
                && !self.own.removed
                && self.indices.get(&(k::SOLDIER, self.own.id as u32)).is_none()
                && self.indices.get(&(k::DROIDEKA, self.own.id as u32)).is_none()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_sim::movement::soldier::swbf2::body::REVISION as SOLDIER_REVISION;
    #[test]
    fn server_messages_are_bounded_in_both_games() {
        use bfe_sim::wire::revisions::Plan;
        let mut bytes = vec![0; l::PAYLOAD + 1];
        for (i, byte) in bytes.iter_mut().enumerate() { *byte = (i % 251) as u8; }
        for second in [false, true] {
            let mut receiver = Receiver::new(serde_json::json!({"contentEpoch":1}));
            if second { receiver.swbf2_plan = Some(Plan { kinds: Vec::new() }); }
            receiver.message(true, br#"{"type":"entity-registry","registry":{"contentEpoch":1}}"#, 0.);
            receiver.message(true, br#"{"type":"welcome","playerId":1,"tick":1,"epoch":1,"flightCeiling":100}"#, 0.);
            assert!(receiver.welcomed);
            for length in 0..=bytes.len() {
                receiver.message(false, &bytes[..length], 1.);
                assert!(receiver.fault.take().is_some(), "extent {length}");
            }
            for invalid in [
                br#"{"type":"input-ack","ack":4294967296}"#.as_slice(),
                br#"{"type":"entity-edge-results","generation":-2}"#,
                br#"{"type":"welcome","tick":0.5}"#,
            ] {
                receiver.message(true, invalid, 2.);
                assert_eq!(receiver.fault.take(), Some("invalid server message counter"));
            }
            assert_eq!(usize::try_from(receiver.refused).unwrap(), bytes.len() + 4);
            let own = own_datagram(3.);
            for end in 0..own.len() {
                receiver.message(false, &own[..end], 3.);
                receiver.fault.take();
                assert_eq!(receiver.corrections, 0, "incomplete own correction at {end}");
            }
            for text in [
                b"[".repeat(512),
                vec![b' '; 262145],
                br#"{"type":"welcome","playerId":1e999}"#.to_vec(),
                br#"{"type":"match","query":"match=bad"}"#.to_vec(),
            ] {
                receiver.message(true, &text, 3.);
                assert!(receiver.fault.take().is_some());
            }
            receiver.message(true, br#"{"type":"ping","time":3}"#, 3.);
            assert!(receiver.pong().is_some());
            assert!(receiver.fault.is_none());
        }
    }


    // A buggy or mismatched server's stream, seeded: valid server texts, own
    // corrections and 2005 checkpoint parts, out of order, repeated, truncated,
    // with flipped bytes, extreme numbers or random bytes. Every message is
    // read or refused; a refusal leaves a message for the disconnect notice
    // and the receiver ignores the rest of that connection.
    #[test]
    fn a_seeded_server_stream_is_read_or_refused_in_both_games() {
        use bfe_sim::wire::checkpoint::{split, Anchor, Identity};
        use bfe_sim::wire::revisions::{Plan, Use, COMBAT, INPUT, SIT_OUT, SOLDIER};
        struct Rng(u32);
        impl Rng {
            fn next(&mut self) -> u32 { let mut x = self.0; x ^= x << 13; x ^= x >> 17; x ^= x << 5; self.0 = x; x }
            fn below(&mut self, n: u32) -> u32 { self.next() % n }
        }
        let texts: Vec<Vec<u8>> = [
            r#"{"type":"entity-registry","registry":{"contentEpoch":1}}"#,
            r#"{"type":"welcome","playerId":7,"tick":1,"epoch":1,"flightCeiling":100}"#,
            r#"{"type":"ping","time":3}"#,
            r#"{"type":"chat","sender":"Server","text":"hello there","team":false}"#,
            r#"{"type":"input-ack","epoch":1,"generation":1,"ack":5,"ackTick":4,"serverTick":6,"dropped":0}"#,
            r#"{"type":"entity-edge-results","epoch":1,"generation":1,"received":[1,2,3],"results":[]}"#,
            r#"{"type":"gameplay-events","records":[{"kind":"combat","id":7,"generation":1,"tick":5,"schema":3,"payload":"AAAAAAAA"}]}"#,
            r#"{"type":"match","query":"map=nab2&side=rep&match=0123456789abcdef0123456789abcdef","delayMs":5000}"#,
            r#"{"type":"gameplay-error","message":"the battle is full"}"#,
            r#"{"type":"record","kind":31,"revision":1,"body":{}}"#,
        ].iter().map(|t| t.as_bytes().to_vec()).collect();
        let numbers = ["1e999", "-1", "0.5", "4294967296", "-0", "1e308", "\"7\"", "null", "[]", "{}", "18446744073709551616"];
        let mut parts = Vec::new();
        for (tick, length) in [(6, 1500), (9, 40), (3, 3000)] {
            let mut more = Vec::new();
            split(Identity { anchor: Anchor { epoch: 1, tick, subject: 7, life: 1 }, kind: COMBAT, revision: 1 }, &vec![5; length], &mut more).unwrap();
            parts.extend(more);
        }
        let owns: Vec<Vec<u8>> = [6., 3., 9., 9., 12.].into_iter().map(own_datagram).collect();
        let plan = || Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (SIT_OUT, Use::Revision(1)), (COMBAT, Use::Revision(1))] };
        for second in [false, true] {
            let mut r = Rng(if second { 0x2005_5eed } else { 0x2004_5eed });
            let (mut read, mut refused, mut streams) = (0, 0, 0);
            let mut slowest = std::time::Duration::ZERO;
            let mut reasons = std::collections::BTreeMap::<String, u32>::new();
            while read + refused < 6000 {
                streams += 1;
                let mut receiver = Receiver::new(serde_json::json!({"contentEpoch":1}));
                if second { receiver.swbf2_plan = Some(plan()); }
                if r.below(10) < 7 {
                    receiver.message(true, &texts[0], 0.);
                    receiver.message(true, &texts[1], 0.);
                    assert!(receiver.welcomed && receiver.fault.is_none());
                }
                let mut now = 1.;
                for _ in 0..64 {
                    now += f64::from(r.below(40));
                    // Mostly what a server sends, so a stream reaches deep state; some of it
                    // damaged; rarely out-of-order protocol messages and random bytes.
                    let pick = r.below(100);
                    let (text, mut bytes) = match pick {
                        // A 2004 battle's server never sends checkpoint parts: they stay rare there.
                        0..=87 => match r.below(if second { 3 } else { 2 }) {
                            0 => (true, texts[2 + r.below(5) as usize].clone()),
                            1 => (false, owns[r.below(owns.len() as u32) as usize].clone()),
                            _ => (false, parts[r.below(parts.len() as u32) as usize].clone()),
                        },
                        88..=93 => (true, texts[[0, 1, 7, 8, 9][r.below(5) as usize]].clone()),
                        94 => (false, parts[r.below(parts.len() as u32) as usize].clone()),
                        95 | 96 => (false, [b"BNS1".as_slice(), b"BNO1", b"BNC1", b"BNA1"][r.below(4) as usize].iter().copied()
                            .chain((0..r.below(1300)).map(|_| r.next() as u8)).collect()),
                        _ => (r.below(2) == 0, (0..r.below(600)).map(|_| r.next() as u8).collect()),
                    };
                    if (80..88).contains(&pick) {
                        match r.below(4) {
                            0 => { let keep = r.below(bytes.len() as u32 + 1) as usize; bytes.truncate(keep); }
                            1 if !bytes.is_empty() => {
                                for _ in 0..1 + r.below(6) { let at = r.below(bytes.len() as u32) as usize; bytes[at] ^= 1 << r.below(8); }
                            }
                            2 if text => {
                                // A counter or field holding what no server writes.
                                let text = String::from_utf8_lossy(&bytes).into_owned();
                                let digits: Vec<_> = text.match_indices(|c: char| c.is_ascii_digit()).map(|(at, _)| at).collect();
                                if let Some(&at) = digits.get(r.below(digits.len().max(1) as u32) as usize) {
                                    let end = text[at..].find(|c: char| !c.is_ascii_digit() && c != '.').map_or(text.len(), |n| at + n);
                                    bytes = format!("{}{}{}", &text[..at], numbers[r.below(numbers.len() as u32) as usize], &text[end..]).into_bytes();
                                }
                            }
                            _ if text => bytes = format!(r#"{{"type":"welcome","x":{}}}"#, "[".repeat(r.below(300) as usize)).into_bytes(),
                            _ => {}
                        }
                    }
                    let started = std::time::Instant::now();
                    receiver.message(text, &bytes, now);
                    slowest = slowest.max(started.elapsed());
                    if let Some(message) = receiver.error() {
                        assert!(!message.is_empty());
                        refused += 1;
                        *reasons.entry(message).or_default() += 1;
                        // The connection is over: later messages change nothing.
                        let before = receiver.refused;
                        receiver.message(true, &texts[2], now);
                        receiver.message(false, &owns[0], now);
                        assert_eq!(receiver.refused, before);
                        break;
                    }
                    read += 1;
                }
            }
            eprintln!("server stream ({}): {streams} connections, {read} read, {refused} refused, slowest message {slowest:?}",
                if second { "2005" } else { "2004" });
            let mut reasons: Vec<_> = reasons.into_iter().collect();
            reasons.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            eprintln!("  most common refusals: {:?}", &reasons[..reasons.len().min(8)]);
            assert!(read > 4000 && refused > 200, "read {read}, refused {refused}");
        }
    }

    // Show Player Names comes in the welcome only when the host turned it off; every other
    // welcome, a released server's among them, leaves the names on.
    // The server's waiting line is kept until world state arrives; an ordinary
    // server line or a player's is not one.
    #[test]
    fn the_servers_waiting_line_shows_until_the_battle_starts() {
        assert_eq!(waiting_line(br#"{"type":"chat","sender":"Server","text":"Waiting for players ...","team":false,"admin":true,"waiting":true}"#), Some((Some("Waiting for players ...".into()), false)));
        assert_eq!(waiting_line(br#"{"type":"chat","sender":"Server","text":"Welcome","team":false,"admin":true}"#), None);
        assert_eq!(waiting_line(br#"{"type":"chat","sender":"Ann","text":"Waiting for players ...","team":false,"waiting":true}"#), None);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.waiting_for_players = Some("Waiting for players ...".into());
        receiver.message(false, &[0; 24], 0.);
        assert_eq!(receiver.waiting_for_players, None, "world state ends the wait");
        // A held battle sends world state while it waits: its line stays, each count replacing the
        // last and none of them a line of chat, until the server says it began.
        for words in ["Battle starts in 2 seconds ...", "Battle starts in 1 second ..."] {
            receiver.chat_line(format!(r#"{{"type":"chat","sender":"Server","text":"{words}","team":false,"admin":true,"waiting":true,"held":true}}"#).as_bytes(), 0.);
            receiver.message(false, &[0; 24], 0.);
            assert_eq!(receiver.waiting_for_players.as_deref(), Some(words));
        }
        receiver.chat_line(br#"{"type":"chat","sender":"Server","text":"The battle has started.","team":false,"admin":true,"waiting":false}"#, 0.);
        assert_eq!(receiver.waiting_for_players, None);
    }

    #[test]
    fn a_welcome_turns_the_names_off_only_when_it_says_so() {
        assert!(welcome_shows_names(br#"{"type":"welcome","team":1}"#));
        assert!(welcome_shows_names(br#"{"type":"welcome","showNames":true}"#));
        assert!(!welcome_shows_names(br#"{"type":"welcome","showNames":false}"#));
        assert!(welcome_shows_names(br#"{"type":"welcome","showNames":"no"}"#));
    }

    #[test]
    fn a_welcome_carries_spawn_protection_and_opening_auto_spawn() {
        assert_eq!(welcome_spawn_protection(br#"{"type":"welcome"}"#), 0);
        assert_eq!(welcome_spawn_protection(br#"{"type":"welcome","spawnProtection":5}"#), 5);
        assert_eq!(welcome_spawn_protection(br#"{"type":"welcome","spawnProtection":99}"#), 10);
        assert_eq!(
            welcome_opening_spawn(br#"{"type":"welcome","playerId":3,"generation":1,"tick":240}"#),
            None,
        );
        assert_eq!(
            welcome_opening_spawn(br#"{"type":"welcome","autoSpawn":true,"playerId":3,"generation":1,"tick":240}"#),
            Some(((3., 1.), 240.)),
        );
        assert_eq!(
            welcome_opening_spawn(br#"{"type":"welcome","autoSpawn":true,"spectator":true,"playerId":3,"generation":1,"tick":240}"#),
            None,
        );
    }

    #[test]
    fn vehicle_seat_occupancy_follows_qualified_leases() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.id = 1.;
        receiver.own.mount_kind = k::VEHICLE;
        receiver.own.mount = Some((9, 3, 0));
        receiver.indices.insert((k::SOLDIER, 2), 0);
        let row = &mut receiver.facts[0];
        row[r::KIND] = k::SOLDIER as f64;
        row[r::ID] = 2.;
        row[r::SEAT_PRESENT] = 1.;
        row[r::SEAT_VEHICLE_ID] = 9.;
        row[r::SEAT_VEHICLE_GENERATION] = 3.;
        row[r::SEAT_INDEX] = 2.;
        assert_eq!(receiver.vehicle_seats(9, 3), 0b101);
        assert_eq!(receiver.vehicle_seats(9, 4), 0);
        receiver.own.mount = Some((9, 3, 1));
        assert_eq!(receiver.vehicle_seats(9, 3), 0b110);
        receiver.own.mount_kind = k::TURRET;
        assert_eq!(receiver.vehicle_seats(9, 3), 0b100);
        receiver.facts[0][r::SEAT_PRESENT] = 0.;
        assert_eq!(receiver.vehicle_seats(9, 3), 0);
    }

    #[test]
    fn aircraft_controls_follow_passenger_leases() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.mount_kind = k::VEHICLE;
        receiver.own.mount = Some((12, 3, 1));
        receiver.indices.insert((k::VEHICLE, 12), 0);
        receiver.facts[0][r::GENERATION] = 3.;
        for state in 0..4 {
            receiver.facts[0][r::STATE] = state as f64;
            assert!(receiver.in_aircraft());
        }
        receiver.facts[0][r::STATE] = 5.;
        assert!(!receiver.in_aircraft());
        receiver.facts[0][r::STATE] = 0.;
        receiver.facts[0][r::GENERATION] = 4.;
        assert!(!receiver.in_aircraft());
        receiver.facts[0][r::GENERATION] = 3.;
        receiver.own.mount_kind = k::TURRET;
        assert!(!receiver.in_aircraft());
        receiver.own.mount_kind = k::VEHICLE;
        receiver.own.mount = None;
        assert!(!receiver.in_aircraft());
        receiver.own.flight = Some(0);
        assert!(receiver.in_aircraft());
    }

    #[test]
    fn changing_aircraft_seats_selects_the_2005_gunner_controls() {
        use bfe_family::GameFamily;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.mount_kind = k::VEHICLE;
        receiver.indices.insert((k::VEHICLE, 12), 0);
        receiver.facts[0][r::GENERATION] = 3.;
        receiver.facts[0][r::STATE] = 1.;
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            receiver.control_family = family;
            for (seat, pilot_body) in [(0, None), (2, Some(0)), (2, None), (0, Some(0))] {
                receiver.own.mount = Some((12, 3, seat));
                receiver.own.flight = pilot_body;
                assert_eq!(receiver.uses_flight_controls(), seat == 0 || family == GameFamily::Swbf1);
            }
        }
        receiver.own.mount_kind = k::TURRET;
        assert!(!receiver.uses_flight_controls());
        receiver.own.mount = None;
        assert!(receiver.uses_flight_controls());
    }

    #[test]
    fn recon_charge_keeps_the_inactive_remote_when_a_soldier_with_the_same_id_leaves() {
        use bfe_sim::gen::{WireClass, WireEntry, WireSlot, WireSnapshot};
        use bfe_sim::wire::{buffered::Encoder, codec::{own_datagram_into, OwnParts, Writer}, revisions as rev};

        // All three pools can issue id 2, generation 1. In the second snapshot
        // the remote switches off before the soldier's removal is delivered.
        let slot = |slot, cls, active| WireSlot { slot, entry: WireEntry {
            cls, entity_id: 2., generation: 1., team: 1., class_id: 3., active,
            definition_id: 1., seat_slot: -1., ..Default::default()
        }};
        let first = WireSnapshot { tick: 3., epoch: 1., world: vec![], slots: vec![
            slot(0., WireClass::Soldier, false), slot(1., WireClass::Item, true), slot(2., WireClass::Remote, true),
        ] };
        let next = WireSnapshot { tick: 6., epoch: 1., world: vec![], slots: vec![
            slot(1., WireClass::Item, true), slot(2., WireClass::Remote, false),
        ] };
        for writes in [None, Some(rev::WRITES)] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            (receiver.registry, receiver.welcomed) = (true, true);
            if let Some(writes) = writes {
                receiver.control_family = bfe_family::GameFamily::Swbf2;
                receiver.network.borrow_mut().admit_swbf2();
                receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(writes), &rev::Supports::of(rev::SUPPORTS)).unwrap());
            }
            let mut encoder = Encoder::new(8);
            for (snapshot, base) in [(&first, None), (&next, Some(&first))] {
                for part in encoder.encode(snapshot, base, 3., PositionBounds::LEGACY.width()).unwrap() {
                    receiver.message(false, part, snapshot.tick * 50.);
                }
                if base.is_none() {
                    // The paired own packet commits the baseline for the delta.
                    let mut own = Writer::default();
                    own_datagram_into(&mut own, OwnParts {
                        epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
                        correction: None, summaries: None, cosmetics: None,
                    }).unwrap();
                    receiver.message(false, &own.0, 150.);
                }
                assert_eq!(receiver.fault, None);
                assert_eq!(receiver.record(k::SOLDIER, 2., 1.).is_some(), base.is_none());
                assert_eq!(receiver.remote_active(2, 1), Some(base.is_none()));
                assert!(receiver.record(k::ITEM, 2., 1.).is_some());
            }
        }
    }

    #[test]
    fn a_power_up_with_the_hull_id_and_generation_is_not_the_hull() {
        // A dropped power-up's slot 2, life 1 beside hull 2, generation 1: the
        // item's bucket comes first, so a lookup by id and generation alone
        // took the item for the hull the player drives.
        let mut receiver = Receiver::new(serde_json::Value::Null);
        for (kind, class) in [(k::VEHICLE, 12.), (k::ITEM, 0.)] {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = kind as f64;
            row[r::ID] = 2.;
            row[r::GENERATION] = 1.;
            row[r::CLASS_ID] = class;
            receiver.insert_fact(kind, row);
        }
        let first = receiver.active().find(|row| row[r::ID] == 2. && row[r::GENERATION] == 1.).unwrap();
        assert_eq!(first[r::KIND], k::ITEM as f64);
        let hull = receiver.record(k::VEHICLE, 2., 1.).unwrap();
        assert_eq!((hull[r::KIND], hull[r::CLASS_ID]), (k::VEHICLE as f64, 12.));
        assert!(receiver.record(k::VEHICLE, 2., 2.).is_none());
    }

    #[test]
    fn compact_soldier_body_decodes_fuel_from_slot_zero_not_state_time() {
        let mut bytes = Vec::with_capacity(124);
        bytes.extend_from_slice(&[0u8, 0, 4, 0]);
        for n in [0.875f64, 1.25, -0.25, 0.0, 4.5, 0.5] {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        for v in [[1.0f64, 2.0, 3.0], [4.0, 5.0, 6.0], [0.0, 1.0, 0.0]] {
            for c in v {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut own = Own::default();
        own.apply_compact_soldier(Some(&bytes));
        assert_eq!(own.fuel, 0.875);
        assert_eq!(own.yaw, 1.25);
        assert_eq!(own.pitch, -0.25);
        assert_eq!(own.dive, 0.0);
        assert_eq!(own.lock, 0.5);
        assert_eq!(own.air, 4);
        assert_eq!(own.position, [1.0, 2.0, 3.0]);
        assert_eq!(own.velocity, [4.0, 5.0, 6.0]);
    }
    // A complete own correction of unit 7, life 1 (a standing soldier, an
    // empty arsenal), in one own datagram of epoch 1 at `tick`.
    fn own_datagram(tick: f64) -> Vec<u8> {
        soldier_datagram(tick, false, false)
    }

    fn soldier_datagram(tick: f64, dead: bool, removed: bool) -> Vec<u8> {
        use bfe_sim::wire::codec::{own_correction_into, own_datagram_into, OwnParts, Writer};
        let mut compact = vec![0, 0, 0, 1];
        for n in [0f64; 6].into_iter().chain([1., 2., 3., 0., 0., 0., 0., 1., 0.]) { compact.extend(n.to_le_bytes()); }
        let mut b = Vec::new();
        b.extend(1u32.to_le_bytes()); b.extend(1u32.to_le_bytes()); b.extend(1u16.to_le_bytes()); b.push(1); b.push(6);
        b.extend(0u32.to_le_bytes()); b.extend(0u32.to_le_bytes());
        b.extend((compact.len() as u16).to_le_bytes()); b.extend_from_slice(&compact);
        b.extend(100f64.to_le_bytes()); b.push(u8::from(dead)); b.extend(0f64.to_le_bytes()); b.extend(0f64.to_le_bytes()); b.push(u8::from(removed));
        for _ in 0..3 { b.extend(0f64.to_le_bytes()); }
        b.push(0); b.extend(1f64.to_le_bytes()); b.push(0); b.extend([255, 255]);
        b.push(0);
        b.extend([0; 16]); b.extend(0u16.to_le_bytes()); b.extend(0u16.to_le_bytes()); b.extend(0u32.to_le_bytes()); b.push(0);
        let mut section = Writer::default();
        own_correction_into(&mut section, 7., 1., 11., &b, None).unwrap();
        let mut own = Writer::default();
        own_datagram_into(&mut own, OwnParts { epoch: 1., tick, interval: 3., baseline: 0., ack: 0., second: false, count: 1.,
            correction: Some(section.0.as_slice()), summaries: None, cosmetics: None }).unwrap();
        own.0
    }

    #[test]
    fn deployment_keeps_the_player_connection_without_showing_a_removed_body() {
        use bfe_family::GameFamily;
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.control_family = family;
            receiver.registry = true;
            receiver.welcomed = true;
            for (tick, dead, removed) in [(1, true, true), (2, false, false), (3, true, false), (4, true, true)] {
                receiver.message(false, &soldier_datagram(f64::from(tick), dead, removed), f64::from(tick) * 17.);
                assert_eq!(receiver.fault, None);
                assert_eq!((receiver.own.id, receiver.own.dead, receiver.own.removed), (7., dead, removed));
                assert_eq!(receiver.active().any(|row| row[r::KIND] == f64::from(k::SOLDIER) && row[r::ID] == 7.), !removed);
            }
        }
    }

    // A 2005 match's checkpoint parts commit only with the own correction the
    // receiver accepted for their epoch, tick, unit and life, whichever arrives
    // last; a delayed older checkpoint never replaces it; a match that does not
    // carry checkpoints refuses them; and a 2004 battle's receiver reads such a
    // datagram as released.
    #[test]
    fn checkpoint_parts_commit_with_the_accepted_correction() {
        use bfe_sim::wire::{checkpoint::{split, Anchor, Identity}, revisions::{Plan, Use, COMBAT, INPUT, SOLDIER}};
        let carried = Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (COMBAT, Use::Revision(1))] };
        let mut receiver = Receiver::new(serde_json::Value::Null);
        (receiver.registry, receiver.welcomed, receiver.swbf2_plan) = (true, true, Some(carried));
        let identity = |tick: u32| Identity { anchor: Anchor { epoch: 1, tick, subject: 7, life: 1 }, kind: COMBAT, revision: 1 };
        let mut parts = Vec::new();
        split(identity(6), &[5; 1500], &mut parts).unwrap();
        for part in &parts { receiver.message(false, part, 0.); }
        assert!(receiver.fault.is_none() && receiver.combat().is_none());
        receiver.message(false, &own_datagram(6.), 100.);
        assert_eq!(receiver.fault, None);
        assert_eq!(receiver.combat(), Some((identity(6), &[5u8; 1500][..])));
        // The next tick's correction comes first, then its part.
        receiver.message(false, &own_datagram(9.), 150.);
        assert!(receiver.combat().is_none());
        split(identity(9), &[6; 40], &mut parts).unwrap();
        receiver.message(false, &parts[0], 0.);
        assert_eq!(receiver.combat(), Some((identity(9), &[6u8; 40][..])));
        // A delayed checkpoint of tick 6 changes nothing.
        split(identity(6), &[5; 20], &mut parts).unwrap();
        receiver.message(false, &parts[0], 0.);
        assert_eq!((receiver.fault, receiver.combat()), (None, Some((identity(9), &[6u8; 40][..]))));
        // A match whose table does not name checkpoints, a kind this build
        // knows, refuses a part: the server's table is wrong.
        let mut receiver = Receiver::new(serde_json::Value::Null);
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.swbf2_plan = Some(Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION))] });
        receiver.message(false, &parts[0], 0.);
        assert_eq!(receiver.fault, Some("a Battlefront II record this match does not carry"));
        // A 2004 battle's receiver hands it to the released decoder.
        let mut released = Receiver::new(serde_json::Value::Null);
        (released.registry, released.welcomed) = (true, true);
        released.message(false, &parts[0], 0.);
        let mut session = Session::new();
        session.reserve_receive();
        assert_eq!(released.fault, session.receive_with_bounds(&parts[0], &PositionBounds::LEGACY).err());
    }

    // A multipart record of an optional kind this build does not implement,
    // split by the real writer, is dispatched on the kind its own header names
    // and skipped at the revision the match advertises for it, as is one of a
    // kind the match does not name and this build does not know; one at
    // another revision than the advertised one, one of a kind this build knows
    // that the match does not name, or a carried kind at another revision than
    // the match's, is refused.
    #[test]
    fn multipart_records_are_dispatched_on_their_own_kind() {
        use bfe_sim::wire::{checkpoint::{split, Anchor, Identity}, revisions::{Plan, Use, COMBAT, INPUT, SIT_OUT, SOLDIER}};
        let part = |kind: u8, revision: u16| {
            let mut parts = Vec::new();
            split(Identity { anchor: Anchor { epoch: 1, tick: 6, subject: 7, life: 1 }, kind, revision }, &[3; 50], &mut parts).unwrap();
            parts.remove(0)
        };
        let receiver = |plan: Plan| {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            (receiver.registry, receiver.welcomed, receiver.swbf2_plan) = (true, true, Some(plan));
            receiver
        };
        let base = vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (SIT_OUT, Use::Revision(1))];
        let advertised = Plan { kinds: [base.clone(), vec![(91, Use::Skip(2))]].concat() };
        let mut skipped = receiver(advertised.clone());
        skipped.message(false, &part(91, 2), 0.);
        assert_eq!((skipped.fault, skipped.combat()), (None, None));
        let mut later = receiver(advertised);
        later.message(false, &part(91, 3), 0.);
        assert_eq!(later.fault, Some("a Battlefront II record of another revision than the match's"));
        let mut unnamed = receiver(Plan { kinds: base.clone() });
        unnamed.message(false, &part(91, 2), 0.);
        unnamed.message(false, &part(91, 5), 0.);
        assert_eq!((unnamed.fault, unnamed.combat()), (None, None));
        let mut known = receiver(Plan { kinds: base.clone() });
        known.message(false, &part(COMBAT, 1), 0.);
        assert_eq!(known.fault, Some("a Battlefront II record this match does not carry"));
        let mut other = receiver(Plan { kinds: [base, vec![(COMBAT, Use::Revision(1))]].concat() });
        other.message(false, &part(COMBAT, 2), 0.);
        assert_eq!(other.fault, Some("a Battlefront II record of another revision than the match's"));
    }

    // A 2005 match's welcome names the epoch's flight ceiling, a finite
    // binary32 widened exactly; one without a usable ceiling is refused. A
    // 2004 welcome is read as released, whatever such a key holds.
    #[test]
    fn space_welcome_carries_the_registered_map_boxes_in_script_order() {
        let flight = |regions: &str| welcome_flight(
            format!(r#"{{"flightCeiling":1800,"landingRegions":{regions}}}"#).as_bytes()
        );
        assert_eq!(flight("[7,2]"), Some((1800., vec![7, 2])));
        for malformed in ["null", "[1.5]", "[-1]", r#"["bay"]"#] {
            assert_eq!(flight(malformed), None);
        }
        let over = vec![0; bfe_content::regions::MAX_REGIONS + 1];
        assert_eq!(flight(&serde_json::to_string(&over).unwrap()), None);
    }

    #[test]
    fn a_2005_welcome_names_its_flight_ceiling() {
        use bfe_sim::wire::revisions::{Plan, Use, INPUT, SIT_OUT, SOLDIER};
        let welcome = |plan: Option<Plan>, extra: &str| {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            (receiver.registry, receiver.swbf2_plan) = (true, plan);
            receiver.message(true, format!(r#"{{"type":"welcome","playerId":4,"tick":30{extra}}}"#).as_bytes(), 0.);
            (receiver.welcomed, receiver.fault, receiver.flight_ceiling)
        };
        let plan = || Some(Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (SIT_OUT, Use::Revision(1))] });
        for ceiling in [40., 1800., 200., -12.5, 3.4028234663852886e38] {
            assert_eq!(welcome(plan(), &format!(r#","flightCeiling":{ceiling:?}"#)), (true, None, Some(ceiling)), "{ceiling}");
        }
        let refused = (false, Some("invalid flight settings in the Battlefront II welcome"), None);
        for extra in ["", r#","flightCeiling":null"#, r#","flightCeiling":"40""#, r#","flightCeiling":200.1"#,
            r#","flightCeiling":3.5e38"#, r#","flightCeiling":1e400"#, r#","flightCeiling":40,"flightCeiling":40"#] {
            assert_eq!(welcome(plan(), extra), refused, "{extra}");
        }
        for extra in ["", r#","flightCeiling":"forty""#, r#","flightCeiling":40"#] {
            assert_eq!(welcome(None, extra), (true, None, None), "{extra}");
        }
    }

    // A 2005 soldier's shared display reaches the life it belongs to, never
    // an older life's in place of a newer one.
    #[test]
    fn a_scripted_maximum_is_kept_only_for_its_negotiated_life() {
        use bfe_sim::wire::revisions::{Plan, Use, SOLDIER_DISPLAY};
        use bfe_family::GameFamily::Swbf2;
        let mut r = Receiver::new(serde_json::Value::Null);
        let plan = Plan { kinds: vec![(SOLDIER_DISPLAY, Use::Revision(2))] };
        let health = [2, 0, 0, 128, 16, 160, 15];
        install_display(&mut r.swbf2_displays, Some(&plan), Swbf2, 100_007, 9, &health).unwrap();
        assert_eq!(r.swbf2_max_health(7, 9), Some(4000.));
        assert_eq!(r.swbf2_max_health(7, 10), None);
        assert!(install_display(&mut r.swbf2_displays, Some(&plan), Swbf2, 100_007, 9, &[1, 0, 0, 128, 0]).is_err());
        install_display(&mut r.swbf2_displays, Some(&plan), Swbf2, 100_007, 10, &[2, 0, 0, 128, 0]).unwrap();
        install_display(&mut r.swbf2_displays, Some(&plan), Swbf2, 100_007, 9, &health).unwrap();
        assert!(r.swbf2_display(7, 10).is_some());
        assert_eq!(r.swbf2_max_health(7, 10), None);
        assert_eq!(r.swbf2_max_health(7, 9), None);
    }

    #[test]
    fn a_soldier_display_is_kept_for_its_life() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::movement::soldier::swbf2::body::DISPLAY_SCHEMA;
        use bfe_sim::wire::revisions::{Plan, Use, INPUT, SOLDIER, SOLDIER_DISPLAY};
        let mut receiver = Receiver::new(serde_json::Value::Null);
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.swbf2_plan = Some(Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (SOLDIER_DISPLAY, Use::Revision(1))] });
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        let mut send = |receiver: &mut Receiver, tick: f64, life: f64, flags: u8| {
            let field = WireField { id: 100_005., schema: f64::from(DISPLAY_SCHEMA), generation: life, payload: vec![1, 0, 0, 128, flags] };
            let snapshot = WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![field] };
            for part in encoder.encode(&snapshot, None, tick, PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, &part, tick * 50.); }
        };
        send(&mut receiver, 3., 2., 1);
        assert_eq!(receiver.fault, None);
        let shown = receiver.swbf2_display(5, 2).copied().unwrap();
        assert!(shown.sprint && !shown.exhausted && receiver.swbf2_display(5, 1).is_none());
        // A late field of the previous life does not replace it.
        send(&mut receiver, 6., 1., 8);
        assert!(receiver.swbf2_display(5, 2).is_some_and(|d| d.sprint) && receiver.swbf2_display(5, 1).is_none());
    }

    #[test]
    fn buffs_replace_whole_pages_without_disturbing_another_page_or_life() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let last = (buffs::PAGES - 1) as u32;
        let slot = (buffs::PAGES * buffs::PAGE - 1) as u32;
        let mut page = buffs::REVISION.to_le_bytes().to_vec();
        for i in 0..buffs::PAGE {
            page.extend([i as u8, 2, 0, 1, 0, 7]);
        }
        install_buffs(&mut receiver.swbf2_buffs, 0, &page).unwrap();
        install_buffs(&mut receiver.swbf2_buffs, last, &page).unwrap();
        assert_eq!(receiver.swbf2_buff_mask((slot, 65538)), Some(7));
        assert_eq!(receiver.swbf2_buff_mask((slot, 2)), Some(0));
        page.pop();
        assert!(install_buffs(&mut receiver.swbf2_buffs, last, &page).is_err());
        assert!(install_buffs(&mut receiver.swbf2_buffs, last + 1, &[]).is_err());
        assert_eq!(receiver.swbf2_buff_mask((slot, 65538)), Some(7));
        install_buffs(&mut receiver.swbf2_buffs, last, &[]).unwrap();
        assert_eq!(receiver.swbf2_buff_mask((slot, 65538)), Some(0));
        assert_eq!(receiver.swbf2_buff_mask((0, 65538)), Some(7));
        install_buffs(&mut receiver.swbf2_buffs, 0, &buffs::REVISION.to_le_bytes()).unwrap();
        assert_eq!(receiver.swbf2_buffed_lives().count(), 0);
    }

    #[test]
    fn disguise_snapshots_keep_the_real_class_and_team_but_show_the_opposing_uniform() {
        use crate::local::mission_view::{Admission, Observation};
        use bfe_sim::battle::script::MissionScore;
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::{buffered::Encoder, mission::Roster, presentation, revisions as rev};
        for (online, spectator) in [(false, false), (true, false), (true, true)] {
            let mut receiver = Receiver::new(serde_json::json!({"classes": [[11,"a"], [12,"b"], [21,"c"], [22,"d"]]}));
            receiver.control_family = bfe_family::GameFamily::Swbf2;
            (receiver.registry, receiver.welcomed, receiver.spectator) = (true, true, spectator);
            if online {
                receiver.network.borrow_mut().admit_swbf2();
                receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(rev::WRITES), &rev::Supports::of(rev::SUPPORTS)).unwrap());
                let mut roster = Roster::default();
                roster.teams[0].classes = vec![11, 12];
                roster.teams[1].classes = vec![21, 22];
                receiver.mission = Some(Box::new(crate::online::mission::Mission::new(&roster, |id| Some(id.to_string()))));
            } else {
                let mut admission = Admission { teams: Default::default() };
                admission.teams[1].classes = vec!["c".into(), "d".into()];
                let score = MissionScore { script_tick: 0, teams: [0; 2], target: None, outcome: None,
                    over: false, game_over: false, finished: false, faulted: false };
                receiver.mission_view = Some(Box::new(Observation::new(std::sync::Arc::new(admission), score, 4)));
            }
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = f64::from(k::SOLDIER);
            row[r::ID] = 7.;
            row[r::TEAM] = 1.;
            row[r::CLASS_ID] = 12.;
            row[r::HEALTH] = 100.;
            for (tick, epoch, on, expected) in [(3., 1., true, true), (9., 1., false, false), (6., 1., true, false),
                (12., 1., true, true), (3., 2., false, false)]
            {
                let mut words = [0.; presentation::UNIT_HEADER];
                words[0] = 7.;
                words[1] = if on { 16. } else { 0. };
                let mut strings = bfe_sim::store::Strings::default();
                strings.intern(&[]);
                let payload = presentation::unit_payload(&words, &strings).unwrap();
                let field = WireField { id: 100007., schema: 6., generation: 2., payload };
                let world = if epoch == 1. { vec![field] } else { vec![] };
                let snapshot = WireSnapshot { tick, epoch, slots: vec![], world };
                for part in Encoder::new(8).encode(&snapshot, None, 3., PositionBounds::LEGACY.width()).unwrap() {
                    receiver.message(false, part, receiver.packets as f64 * 50.);
                }
                assert_eq!(receiver.fault, None);
                row[r::GENERATION] = 2.;
                for viewer in [0, 1, 2] {
                    receiver.own.team = viewer;
                    assert_eq!(receiver.uniform(&row), expected.then_some(21));
                    assert_eq!(receiver.apparent(&row), if expected && viewer == 2 { (2, 21) } else { (1, 12) });
                }
                row[r::DEAD] = 1.;
                assert_eq!(receiver.uniform(&row), None);
                row[r::DEAD] = 0.;
                row[r::GENERATION] = 3.;
                assert_eq!(receiver.uniform(&row), None);
            }
        }
    }

    #[test]
    fn cloak_snapshots_reveal_the_right_life_locally_and_online() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::{buffered::Encoder, revisions as rev};

        for online in [false, true] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.control_family = bfe_family::GameFamily::Swbf2;
            (receiver.registry, receiver.welcomed) = (true, true);
            if online {
                receiver.network.borrow_mut().admit_swbf2();
                receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(rev::WRITES), &rev::Supports::of(rev::SUPPORTS)).unwrap());
            }
            let slot = (cloak::PAGE + 7) as u32;
            // Reveal, then receive an older packet for the concealed life.
            // A new battle can reuse both the slot and life number.
            for (tick, epoch, active, expected) in [
                (3., 1., true, true),
                (9., 1., false, false),
                (6., 1., true, false),
                (12., 1., true, true),
                (3., 2., false, false),
            ] {
                let mut payload = cloak::REVISION.to_le_bytes().to_vec();
                if active { payload.extend([7, 2, 0, 1, 0, 255, 3]); }
                let field = WireField { id: 1., schema: f64::from(cloak::SCHEMA), generation: epoch, payload };
                let world = if epoch == 1. { vec![field] } else { vec![] };
                let snapshot = WireSnapshot { tick, epoch, slots: vec![], world };
                for part in Encoder::new(8).encode(&snapshot, None, 3., PositionBounds::LEGACY.width()).unwrap() {
                    receiver.message(false, part, receiver.packets as f64 * 50.);
                }
                assert_eq!(receiver.fault, None);
                assert_eq!(receiver.swbf2_stealthed((slot, 65538)), expected, "online={online} tick={tick} epoch={epoch}");
                assert!(!receiver.swbf2_stealthed((slot, 2)));
            }
        }
    }

    // A press is heard once. A hit and a fade change the level of a field
    // that stays on; a new battle's first snapshot shows one that already was.
    #[test]
    fn a_stealth_field_is_heard_as_it_is_switched_on_and_at_no_other_change() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::buffered::Encoder;

        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.spectator = true;
        const ON: u8 = 2;
        const HIDDEN: u8 = 1;
        let id = ((cloak::PAGE + 7) as u32, 2);
        for (tick, epoch, state, heard, what) in [
            (3., 1., Some((2, 9, ON | HIDDEN)), false, "already on at the join"),
            (6., 1., None, false, "off just after joining"),
            (9., 1., Some((2, 0, ON)), true, "a spectator hears a press in the first second"),
            (63., 1., None, false, "off"),
            (72., 1., Some((2, 0, ON)), true, "the press, before anything fades"),
            (69., 1., None, false, "an older packet"),
            (75., 1., Some((2, 200, ON | HIDDEN)), false, "it takes hold"),
            (78., 1., Some((2, 0, ON)), false, "a hit"),
            (81., 1., Some((2, 90, HIDDEN)), false, "off, still fading"),
            (84., 1., Some((2, 60, ON | HIDDEN)), true, "on again from the fade"),
            (87., 1., Some((3, 0, ON)), true, "his next life"),
            (3., 2., Some((3, 0, ON)), false, "on as the next battle is joined"),
        ] {
            let mut payload = cloak::REVISION.to_le_bytes().to_vec();
            if let Some((life, level, flags)) = state { payload.extend([7, life, 0, 0, 0, level, flags]); }
            let field = WireField { id: 1., schema: f64::from(cloak::SCHEMA), generation: epoch, payload };
            let snapshot = WireSnapshot { tick, epoch, slots: vec![], world: vec![field] };
            for part in Encoder::new(8).encode(&snapshot, None, 3., PositionBounds::LEGACY.width()).unwrap() {
                receiver.message(false, part, receiver.packets as f64 * 50.);
            }
            assert_eq!(receiver.fault, None);
            let life = state.map_or(id.1, |(life, ..)| u32::from(life));
            let expected = if heard { vec![(id.0, life)] } else { vec![] };
            assert_eq!(receiver.publications.stealth_on(), expected, "{what}");
            receiver.publications.clear();
        }
    }

    #[test]
    fn cloak_pages_update_and_distinguish_friendly_from_opponent_fade() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let slot = 7u32;
        receiver.set_test_cloaks(0, &[(slot as u8, 3, 255, 3)]);
        assert!(receiver.swbf2_stealthed((slot, 3)));
        assert!(!receiver.swbf2_stealthed((slot, 2)), "stale life ignored");
        assert_eq!(receiver.swbf2_cloak_fade((slot, 3), false), 1.0, "opponent sees full invisibility");
        assert!((receiver.swbf2_cloak_fade((slot, 3), true) - 0.72).abs() < 1e-9, "friendly/self sees translucent shimmer");
        // Partial fade below 0.95 fades smoothly for opponent.
        receiver.set_test_cloaks(0, &[(slot as u8, 3, 128, 2)]);
        assert!(!receiver.swbf2_stealthed((slot, 3)));
        let opp_partial = receiver.swbf2_cloak_fade((slot, 3), false);
        assert!(opp_partial > 0.45 && opp_partial < 0.55);
        // Empty page clears cloak cleanly.
        install_cloak(&mut receiver.swbf2_cloak, 0, &cloak::REVISION.to_le_bytes(), |_| ()).unwrap();
        assert_eq!(receiver.swbf2_cloak((slot, 3)), None);
        assert_eq!(receiver.swbf2_cloak_fade((slot, 3), false), 0.0);
    }

    // A departed soldier's display field is removed by the authority: the
    // removal reaches the kept displays, and an id no battle can hold is
    // refused instead of stored.
    #[test]
    fn a_removed_soldier_display_is_forgotten() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::movement::soldier::swbf2::body::DISPLAY_SCHEMA;
        use bfe_sim::wire::revisions::{Plan, Use, INPUT, SOLDIER, SOLDIER_DISPLAY};
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.network.borrow_mut().admit_swbf2();
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.swbf2_plan = Some(Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (SOLDIER_DISPLAY, Use::Revision(1))] });
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        let field = |id: f64| WireField { id, schema: f64::from(DISPLAY_SCHEMA), generation: 1., payload: vec![1, 0, 0, 128, 1] };
        let at = |tick: f64, world: Vec<WireField>| WireSnapshot { tick, epoch: 1., slots: vec![], world };
        let first = at(3., vec![field(100_005.)]);
        for part in encoder.encode(&first, None, 3., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, &part, 150.); }
        // The own datagram holds tick 3 as the baseline a delta is read against.
        let mut own = bfe_sim::wire::codec::Writer::default();
        bfe_sim::wire::codec::own_datagram_into(&mut own, bfe_sim::wire::codec::OwnParts { epoch: 1., tick: 3., interval: 3., baseline: 0., ack: 0., second: false, count: 1., correction: None, summaries: None, cosmetics: None }).unwrap();
        receiver.message(false, &own.0, 150.);
        assert_eq!(receiver.fault, None);
        assert!(receiver.swbf2_display(5, 1).is_some());
        // The soldier departs: the next snapshot no longer carries his field.
        for part in encoder.encode(&at(6., vec![]), Some(&first), 3., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, &part, 300.); }
        assert_eq!(receiver.fault, None);
        assert!(receiver.swbf2_display(5, 1).is_none(), "a removed display is still kept");
        assert!(receiver.swbf2_displays.is_empty());
        // An id past every body a battle holds is not a soldier of it.
        let mut displays = Displays::default();
        let plan = Plan { kinds: vec![(SOLDIER_DISPLAY, Use::Revision(1))] };
        assert!(install_display(&mut displays, Some(&plan), bfe_family::GameFamily::Swbf2, 100_000 + 512, 1, &[1, 0, 0, 128, 1]).is_err());
        assert!(displays.is_empty());
    }

    #[test]
    fn a_corrupt_asteroid_update_keeps_the_last_valid_field() {
        use bfe_sim::wire::world_anim::asteroids::Looks;
        let image = Looks::capture(42..44, |id| Some(u8::from(id == 42))).unwrap();
        let mut kept = None;
        let mut bytes = Vec::new();
        image.write(&mut bytes);
        install_asteroids(&mut kept, &bytes).unwrap();
        bytes[0] = 0;
        assert!(install_asteroids(&mut kept, &bytes).is_err());
        Looks::capture(41..43, |_| Some(0)).unwrap().write(&mut bytes);
        assert!(install_asteroids(&mut kept, &bytes).is_err());
        assert!(install_asteroids(&mut kept, &bytes[..3]).is_err());
        assert_eq!(kept, Some(image));
    }

    #[test]
    fn asteroid_looks_survive_delta_and_late_join_without_any_world_animation_groups() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::{revisions as rev, world_anim::{self, asteroids}};

        let peer = |writes: Option<&[rev::Entry]>| {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.control_family = bfe_family::GameFamily::Swbf2;
            (receiver.registry, receiver.welcomed) = (true, true);
            if let Some(writes) = writes {
                receiver.network.borrow_mut().admit_swbf2();
                let plan = rev::plan(&rev::Table::of(writes), &rev::Supports::of(rev::SUPPORTS)).unwrap();
                assert_eq!(plan.revision(rev::WORLD_ANIM).unwrap(), world_anim::REVISION);
                receiver.swbf2_plan = Some(plan);
            }
            receiver
        };
        let ids = 37..237;
        let snapshot = |tick: f64, destroyed: &[usize]| {
            let mut payload = Vec::new();
            asteroids::Looks::capture(ids.clone(), |id| Some(u8::from(destroyed.contains(&id))))
                .unwrap().write(&mut payload);
            let field = WireField { id: f64::from(asteroids::ID), schema: f64::from(world_anim::SCHEMA),
                generation: 1., payload };
            WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![field] }
        };
        let deliver = |receiver: &mut Receiver, current: &WireSnapshot, base: Option<&WireSnapshot>| {
            let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
            for part in encoder.encode(current, base, 3., PositionBounds::LEGACY.width()).unwrap() {
                receiver.message(false, part, current.tick * 50.);
            }
            // A receiver retains the shared baseline only after receiving
            // the matching own datagram, just as in the live publisher.
            use bfe_sim::wire::codec::{own_datagram_into, OwnParts, Writer};
            let mut own = Writer::default();
            own_datagram_into(&mut own, OwnParts {
                epoch: current.epoch, tick: current.tick, interval: 3., baseline: base.map_or(0., |b| b.tick),
                ack: 0., second: false, count: 1., correction: None, summaries: None, cosmetics: None,
            }).unwrap();
            receiver.message(false, &own.0, current.tick * 50.);
            assert_eq!(receiver.fault, None);
            assert_eq!(receiver.world_anim_clocks, None);
        };
        let first = snapshot(3., &[37, 236]);
        let changed = snapshot(6., &[37, 136, 236]);
        let held = snapshot(9., &[37, 136, 236]);
        for writes in [None, Some(rev::WRITES), Some(rev::WRITES_SPACE)] {
            let mut client = peer(writes);
            deliver(&mut client, &first, None);
            assert_eq!(client.asteroid_look(&ids, 37), Some(1), "a loss before the first publication");
            assert_eq!(client.asteroid_look(&ids, 136), Some(0));
            deliver(&mut client, &changed, Some(&first));
            deliver(&mut client, &held, Some(&changed));
            let mut join = peer(writes);
            deliver(&mut join, &held, None);
            for receiver in [&client, &join] {
                for id in ids.clone() {
                    assert_eq!(receiver.asteroid_look(&ids, id), Some(u8::from(matches!(id, 37 | 136 | 236))));
                }
                assert_eq!(receiver.asteroid_look(&ids, 36), None);
                assert_eq!(receiver.asteroid_look(&(36..236), 37), None, "a foreign range cannot change a building");
            }
            let removed = WireSnapshot { tick: 12., epoch: 1., slots: vec![], world: vec![] };
            deliver(&mut join, &removed, Some(&held));
            assert_eq!(join.asteroid_look(&ids, 37), Some(0), "removal restores placement");
            let next = WireSnapshot { tick: 3., epoch: 2., slots: vec![], world: vec![] };
            deliver(&mut client, &next, None);
            assert_eq!(client.asteroid_look(&ids, 37), Some(0), "the new battle starts intact");
        }
    }

    #[test]
    fn script_prop_visibility_survives_local_and_online_receive_and_ignores_late_snapshots() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::revisions as rev;
        let hidden = br#"[5,"built",100,1,"hidden",0,0,0,0,false,false]"# as &[u8];
        let shown = br#"[5,"built",100,1,null,0,0,0,0,false,false]"# as &[u8];
        for online in [false, true] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.control_family = bfe_family::GameFamily::Swbf2;
            (receiver.registry, receiver.welcomed) = (true, true);
            if online {
                receiver.network.borrow_mut().admit_swbf2();
                receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(rev::WRITES_SPACE), &rev::Supports::of(rev::SUPPORTS)).unwrap());
            }
            for (tick, now, payload, expected) in [
                (3., 150., hidden, Some(hidden)),
                (9., 450., shown, Some(shown)),
                (6., 500., hidden, None),
            ] {
                receiver.publications.clear();
                let field = WireField { id: 200_005., schema: 7., generation: 1., payload: payload.to_vec() };
                let snapshot = WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![field] };
                let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
                for part in encoder.encode(&snapshot, None, 3., PositionBounds::LEGACY.width()).unwrap() {
                    receiver.message(false, part, now);
                }
                assert_eq!(receiver.fault, None);
                let row = receiver.publications.iter().find(|f| f.row[r::SCHEMA] == 7. && f.row[r::ID] == 200_005.);
                assert_eq!(row.map(|f| &f.bytes[..f.length]), expected);
                assert_eq!(receiver.building_looks[5], Some(0), "visibility must leave the built collision look in place");
            }
        }
    }

    // A gun's death comes only in its own record: the server's building
    // summaries leave guns out. Before, the Space frame kept such a gun alive,
    // and it stayed on the screen where its destroyed frigate had been.
    #[test]
    fn a_space_gun_stands_and_falls_with_its_own_record() {
        use bfe_sim::gen::{WireClass, WireEntry, WireSlot, WireSnapshot};
        use bfe_sim::wire::{codec::{own_datagram_into, OwnParts, Writer}, revisions as rev};
        let (meta, _) = crate::online::space_receiver::tests::test_meta();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.network.borrow_mut().admit_swbf2();
        receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(rev::WRITES_SPACE), &rev::Supports::of(rev::SUPPORTS)).unwrap());
        receiver.space = Some(crate::local::space::History::new(meta.counts));
        receiver.space_online = Some(Box::new(crate::online::space_receiver::OnlineSpace::new(meta, PositionBounds::default())));
        let mut base: Option<WireSnapshot> = None;
        // Its state (1 built, 2 destroyed), its health and what the frame shows.
        for (tick, state, health) in [(3., 1., 2500.), (6., 2., 0.), (9., 2., 0.), (12., 1., 2500.)] {
            let entry = WireEntry { cls: WireClass::Turret, entity_id: 40., generation: 1., class_id: 7., team: 1., seat_slot: -1.,
                health, state, ..Default::default() };
            let now = WireSnapshot { tick, epoch: 1., slots: vec![WireSlot { slot: 4., entry }], world: vec![] };
            let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
            for part in encoder.encode(&now, base.as_ref(), 3., PositionBounds::LEGACY.width()).unwrap() {
                receiver.message(false, part, tick * 50.);
            }
            let mut own = Writer::default();
            own_datagram_into(&mut own, OwnParts { epoch: 1., tick, interval: 3., baseline: base.as_ref().map_or(0., |b| b.tick),
                ack: 0., second: false, count: 1., correction: None, summaries: None, cosmetics: None }).unwrap();
            receiver.message(false, &own.0, tick * 50.);
            assert_eq!(receiver.fault, None);
            let gun = receiver.space.as_ref().unwrap().latest().unwrap().turrets[0];
            assert_eq!((gun.building, gun.alive, gun.health), (7, state == 1., Some(health as f32)), "tick {tick}");
            base = Some(now);
        }
    }

    // A 2005 battle's next epoch (the next battle on the server) forgets the
    // world animation clocks of the last one; its own arrive with its first
    // snapshot that has any.
    #[test]
    fn a_new_epoch_forgets_the_world_animation_clocks() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::wire::revisions::{Plan, Use, INPUT, SOLDIER, WORLD_ANIM};
        use bfe_sim::wire::world_anim;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.network.borrow_mut().admit_swbf2();
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.swbf2_plan = Some(Plan { kinds: vec![(INPUT, Use::Revision(1)), (SOLDIER, Use::Revision(SOLDIER_REVISION)), (WORLD_ANIM, Use::Revision(world_anim::CLOCKS_ONLY))] });
        let mut payload = world_anim::CLOCKS_ONLY.to_le_bytes().to_vec();
        world_anim::write(&[(0, 1, 40)], &mut payload).unwrap();
        let field = WireField { id: 0., schema: f64::from(world_anim::SCHEMA), generation: 1., payload };
        let first = WireSnapshot { tick: 3., epoch: 1., slots: vec![], world: vec![field] };
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        for part in encoder.encode(&first, None, 3., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, part, 150.); }
        assert_eq!(receiver.fault, None);
        assert_eq!(receiver.world_anim_clocks.as_deref(), Some(&[(0, 1, 40)][..]));
        let next = WireSnapshot { tick: 2., epoch: 2., slots: vec![], world: vec![] };
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        for part in encoder.encode(&next, None, 2., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, part, 300.); }
        assert_eq!(receiver.fault, None);
        assert_eq!(receiver.epoch, 2.);
        assert_eq!(receiver.world_anim_clocks, None, "the last battle's clocks are kept");
    }

    // A 2004 server sends its ground buildings' state summaries as a 2005 one does: a
    // joined 2004 client notes the look each says stands (a destroyed shield generator
    // stops nobody, as on the server) and forgets them with the battle.
    #[test]
    fn a_2004_client_follows_its_ground_buildings_state_summaries() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        let mut receiver = Receiver::new(serde_json::Value::Null);
        (receiver.registry, receiver.welcomed) = (true, true);
        let payload = b"[5,\"destroyed\",0,1,null,0,0,0,0,false,false]".to_vec();
        let field = WireField { id: 200_005., schema: 7., generation: 1., payload };
        let first = WireSnapshot { tick: 3., epoch: 1., slots: vec![], world: vec![field] };
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        for part in encoder.encode(&first, None, 3., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, part, 150.); }
        assert_eq!(receiver.fault, None);
        assert_eq!(receiver.building_looks, [None, None, None, None, None, Some(1)], "the destroyed look stands");
        let next = WireSnapshot { tick: 2., epoch: 2., slots: vec![], world: vec![] };
        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        for part in encoder.encode(&next, None, 2., PositionBounds::LEGACY.width()).unwrap() { receiver.message(false, part, 300.); }
        assert_eq!((receiver.fault, receiver.epoch), (None, 2.));
        assert!(receiver.building_looks.is_empty(), "the last battle's buildings are kept");
    }

    #[test]
    fn a_partial_fall_and_a_late_recovery_cannot_leave_an_old_combat_pose() {
        use bfe_sim::{
            gen::{WireField, WireOwn, WireSnapshot},
            wire::{buffered::Encoder, codec::own_datagram, melee::{self, Display, TumblePose}},
        };
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        let mut encoder = Encoder::new(180);
        let pose = |slot: u32, display: Display| {
            let mut payload = Vec::new();
            display.encode_into(&mut payload);
            WireField { id: melee::ID_BASE + f64::from(slot), generation: 2., schema: melee::SCHEMA, payload }
        };
        let down = Display {
            tumble: Some(TumblePose {
                phase: 3, flags: 0, origin: 5., angle_origin: 0., spin_rate: 0., heading: 0.5,
            }),
            ..Default::default()
        };
        let snapshot = |tick, world| WireSnapshot { tick, epoch: 1., slots: vec![], world };
        let own = |tick, baseline_tick| own_datagram(&WireOwn {
            tick, epoch: 1., interval: 3., own_parts: 1., baseline_tick, ..Default::default()
        }).unwrap();
        let mut parts = |s: &WireSnapshot, b: Option<&WireSnapshot>| {
            encoder.encode(s, b, 3., PositionBounds::LEGACY.width()).unwrap().to_vec()
        };
        let padding = || (30..145).map(|id| pose(id, Display { choked: Some(id), ..Default::default() }));
        let idle = Display::default();
        let a = snapshot(3., vec![pose(7, idle)]);
        for part in parts(&a, None) { receiver.message(false, &part, 50.); }
        receiver.message(false, &own(3., 0.), 50.);
        assert_eq!(receiver.swbf2_combat_display(7, 2), Some(idle));

        // Lose the tail of the snapshot showing the knockdown. Its first part
        // is already visible, but the server is still sending deltas from A.
        let b = snapshot(6., std::iter::once(pose(7, down)).chain(padding()).collect());
        let partial = parts(&b, Some(&a));
        assert!(partial.len() > 1);
        receiver.message(false, &partial[0], 100.);
        assert_eq!(receiver.swbf2_combat_display(7, 2), Some(down));
        let recovered = snapshot(9., vec![pose(7, idle)]);
        for part in parts(&recovered, Some(&a)) { receiver.message(false, &part, 150.); }
        assert_eq!(receiver.swbf2_combat_display(7, 2), Some(idle));
        assert_eq!(receiver.swbf2_combat_display(30, 2), None);

        // A late last part withdraws the tumble, after another soldier was
        // already knocked down in a newer, incomplete tick.
        let fallen = snapshot(12., vec![pose(7, down)]);
        for part in parts(&fallen, Some(&a)) { receiver.message(false, &part, 200.); }
        receiver.message(false, &own(12., 3.), 200.);
        let removal = snapshot(15., padding().collect());
        let delayed = parts(&removal, Some(&fallen));
        assert!(delayed.len() > 1);
        for part in &delayed[..delayed.len() - 1] { receiver.message(false, part, 250.); }
        let after = snapshot(18., std::iter::once(pose(8, down)).chain(padding()).collect());
        let newer = parts(&after, Some(&fallen));
        assert!(newer.len() > 1);
        receiver.message(false, &newer[0], 300.);
        assert_eq!(receiver.swbf2_combat_display(7, 2), Some(down));
        assert_eq!(receiver.swbf2_combat_display(8, 2), Some(down));
        receiver.message(false, delayed.last().unwrap(), 301.);
        receiver.message(false, &own(15., 12.), 302.);
        assert_eq!(receiver.fault, None);
        assert_eq!(receiver.swbf2_combat_display(7, 2), None);
        assert_eq!(receiver.swbf2_combat_display(8, 2), Some(down));
    }

    #[test]
    fn a_new_battle_clears_the_old_poses_when_its_first_packet_has_no_baseline() {
        use bfe_sim::{
            gen::{WireField, WireSnapshot},
            wire::{buffered::Encoder, melee::{self, Display, TumblePose}},
        };
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        let mut encoder = Encoder::new(8);
        let down = Display {
            tumble: Some(TumblePose {
                phase: 3, flags: 0, origin: 5., angle_origin: 0., spin_rate: 0., heading: 0.5,
            }),
            ..Default::default()
        };
        let snapshot = |tick, epoch, slot: Option<f64>| WireSnapshot {
            tick, epoch, slots: vec![],
            world: slot.map(|slot| {
                let mut payload = Vec::new();
                down.encode_into(&mut payload);
                WireField { id: melee::ID_BASE + slot, generation: 2., schema: melee::SCHEMA, payload }
            }).into_iter().collect(),
        };
        let mut send = |receiver: &mut Receiver, s: &WireSnapshot, base: Option<&WireSnapshot>| {
            for part in encoder.encode(s, base, 3., PositionBounds::LEGACY.width()).unwrap().to_vec() {
                receiver.message(false, &part, s.tick * 50.);
            }
        };
        send(&mut receiver, &snapshot(300., 1., Some(7.)), None);
        assert_eq!(receiver.swbf2_combat_display(7, 2), Some(down));
        assert_eq!(receiver.combat_complete, Some(300));

        // The next battle's keyframe is late, and a change to it arrives first.
        let first = snapshot(3., 2., Some(8.));
        send(&mut receiver, &snapshot(6., 2., None), Some(&first));
        assert_eq!((receiver.epoch, receiver.fault), (2., None));
        assert_eq!(receiver.swbf2_combat_display(7, 2), None);
        assert_eq!(receiver.combat_complete, None);
        send(&mut receiver, &first, None);
        assert_eq!(receiver.combat_complete, Some(3));
        assert_eq!(receiver.swbf2_combat_display(8, 2), Some(down));
        assert_eq!(receiver.swbf2_combat_display(7, 2), None);
    }

    #[test]
    fn packet_loss_keyframe_and_late_baseline_clear_dead_and_removed_soldiers_in_both_games() {
        use bfe_sim::gen::{WireClass, WireEntry, WireSlot, WireSnapshot};
        use bfe_sim::wire::{buffered::Encoder, codec::{own_datagram_into, OwnParts, Writer}, revisions as rev};

        let soldier = |slot: f64, entity_id: f64, generation: f64, team: f64, state: f64, x: f64| WireSlot {
            slot,
            entry: WireEntry {
                cls: WireClass::Soldier,
                entity_id,
                generation,
                team,
                class_id: 1.,
                pos: PositionBounds::LEGACY.encode([x, 0., 0.]),
                state,
                health: if state == 7. { 0. } else { 100. },
                seat_slot: -1.,
                ..Default::default()
            },
        };
        let own = |tick: f64, baseline: f64, epoch: f64| {
            let mut out = Writer::default();
            own_datagram_into(&mut out, OwnParts {
                epoch, tick, interval: 3., baseline, ack: 0., second: false, count: 1.,
                correction: None, summaries: None, cosmetics: None,
            }).unwrap();
            out.0
        };
        // Padding soldiers push multi-part splits so high-numbered slots land in the last part.
        let padding = |x: f64| (1..75).map(move |i| soldier(i as f64, 100. + i as f64, 1., 1., 0., x + i as f64));

        for swbf2 in [false, true] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            (receiver.registry, receiver.welcomed) = (true, true);
            if swbf2 {
                receiver.control_family = bfe_family::GameFamily::Swbf2;
                receiver.network.borrow_mut().admit_swbf2();
                receiver.swbf2_plan = Some(rev::plan(&rev::Table::of(rev::WRITES), &rev::Supports::of(rev::SUPPORTS)).unwrap());
            }
            let mut encoder = Encoder::new(8);
            let mut send = |s: &WireSnapshot, base: Option<&WireSnapshot>| -> Vec<Vec<u8>> {
                encoder.encode(s, base, 3., PositionBounds::LEGACY.width()).unwrap().to_vec()
            };

            // 1. Keyframe after packet loss omits a teammate (id 7) and enemy (id 8) who died
            // and vanished: both must disappear from receiver.indices without tombstones.
            let initial = WireSnapshot {
                tick: 3., epoch: 1., world: vec![],
                slots: vec![soldier(0., 7., 1., 1., 0., 10.), soldier(1., 8., 1., 2., 0., 20.)],
            };
            for part in send(&initial, None) {
                receiver.message(false, &part, 50.);
            }
            receiver.message(false, &own(3., 0., 1.), 50.);
            assert!(receiver.record(k::SOLDIER, 7., 1.).is_some());
            assert!(receiver.record(k::SOLDIER, 8., 1.).is_some());

            let keyframe = WireSnapshot {
                tick: 12., epoch: 1., world: vec![],
                slots: vec![soldier(80., 9., 1., 1., 0., 30.)],
            };
            for part in send(&keyframe, None) {
                receiver.message(false, &part, 200.);
            }
            receiver.message(false, &own(12., 0., 1.), 200.);
            assert_eq!(receiver.fault, None, "swbf2={swbf2}");
            assert_eq!(receiver.record(k::SOLDIER, 7., 1.), None, "vanished ally cleared by keyframe swbf2={swbf2}");
            assert_eq!(receiver.record(k::SOLDIER, 8., 1.), None, "vanished enemy cleared by keyframe swbf2={swbf2}");
            assert!(receiver.record(k::SOLDIER, 9., 1.).is_some());

            // 2. Late last part completes tick 18 where ally 9 (slot 80) dies (state=7) and
            // enemy 10 (slot 81) vanishes, after partial tick 21 already updated soldier 11 (slot 0).
            let base = WireSnapshot {
                tick: 15., epoch: 1., world: vec![],
                slots: vec![
                    soldier(0., 11., 1., 1., 0., 50.),
                    soldier(80., 9., 1., 1., 0., 30.),
                    soldier(81., 10., 1., 2., 0., 40.),
                ],
            };
            for part in send(&base, Some(&keyframe)) {
                receiver.message(false, &part, 250.);
            }
            receiver.message(false, &own(15., 12., 1.), 250.);

            let mut delayed_slots = vec![soldier(0., 11., 1., 1., 0., 50.)];
            delayed_slots.extend(padding(100.));
            delayed_slots.push(soldier(80., 9., 1., 1., 7., 30.));
            let delayed_snap = WireSnapshot { tick: 18., epoch: 1., world: vec![], slots: delayed_slots };
            let delayed_parts = send(&delayed_snap, Some(&base));
            assert!(delayed_parts.len() > 1);
            for part in &delayed_parts[..delayed_parts.len() - 1] {
                receiver.message(false, part, 300.);
            }
            // Before the late last part arrives, ally 9 is still seen alive and enemy 10 still present.
            assert_eq!(receiver.record(k::SOLDIER, 9., 1.).unwrap()[r::STATE], 0., "slot 80 must be in last part");
            assert!(receiver.record(k::SOLDIER, 10., 1.).is_some(), "slot 81 removal must be in last part");

            let mut newer_slots = vec![soldier(0., 11., 1., 1., 0., 80.)];
            newer_slots.extend(padding(200.));
            newer_slots.push(soldier(80., 9., 1., 1., 0., 30.));
            newer_slots.push(soldier(81., 10., 1., 2., 0., 40.));
            let newer_snap = WireSnapshot { tick: 21., epoch: 1., world: vec![], slots: newer_slots };
            let newer_parts = send(&newer_snap, Some(&base));
            assert!(newer_parts.len() > 1);
            receiver.message(false, &newer_parts[0], 350.);

            // Deliver the late last part of tick 18: gameplay emission is skipped,
            // so reconciliation must mark ally 9 dead, remove enemy 10, and preserve
            // soldier 11's newer tick-21 position.
            receiver.message(false, delayed_parts.last().unwrap(), 351.);
            receiver.message(false, &own(18., 15., 1.), 352.);
            assert_eq!(receiver.fault, None, "swbf2={swbf2}");
            let ally = receiver.record(k::SOLDIER, 9., 1.).expect("dying corpse row retained");
            assert_eq!(ally[r::STATE], 7., "late part death reconciled swbf2={swbf2}");
            assert!(!crate::online::mission::snapshot_body_alive(ally), "dead ally cannot hold a tag swbf2={swbf2}");
            assert_eq!(receiver.record(k::SOLDIER, 10., 1.), None, "late part removal reconciled swbf2={swbf2}");
            let untouched = receiver.record(k::SOLDIER, 11., 1.).expect("newer partial soldier kept");
            assert!(untouched[r::POSITION] > 70., "newer partial tick preserved swbf2={swbf2}");

            // 3. The late last part of the tick soldier 11 died in arrives after he is back in
            // a new life: the old death must not touch the new life.
            let mut died = vec![soldier(0., 11., 1., 1., 7., 80.)];
            died.extend(padding(300.));
            died.push(soldier(80., 9., 1., 1., 7., 31.));
            let died = send(&WireSnapshot { tick: 27., epoch: 1., world: vec![], slots: died }, Some(&base));
            let mut back = vec![soldier(0., 11., 2., 1., 0., 120.)];
            back.extend(padding(400.));
            let back = send(&WireSnapshot { tick: 30., epoch: 1., world: vec![], slots: back }, Some(&base));
            assert!(died.len() > 1 && back.len() > 1);
            for part in &died[..died.len() - 1] {
                receiver.message(false, part, 400.);
            }
            assert_eq!(receiver.record(k::SOLDIER, 11., 1.).unwrap()[r::STATE], 7.);
            receiver.message(false, &back[0], 450.);
            receiver.message(false, died.last().unwrap(), 451.);
            receiver.message(false, &own(27., 15., 1.), 452.);
            assert_eq!(receiver.fault, None, "swbf2={swbf2}");
            assert_eq!(receiver.facts_complete, Some(27), "swbf2={swbf2}");
            let reborn = receiver.record(k::SOLDIER, 11., 2.).expect("the new life stays");
            assert!(crate::online::mission::snapshot_body_alive(reborn), "swbf2={swbf2}");
        }
    }

    #[test]
    fn local_swbf2_receiver_decodes_swbf2_soldier_display_without_network_plan() {
        use bfe_sim::gen::{WireField, WireSnapshot};
        use bfe_sim::movement::soldier::swbf2::{
            body::DISPLAY_SCHEMA,
            RollDirection,
        };
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);

        // Revision 1 + 9-byte rolling-forward display (energy 0x8000, Forward<<1, start tick 37, heading 0).
        let mut payload = Vec::with_capacity(11);
        payload.extend_from_slice(&1u16.to_le_bytes());
        payload.extend_from_slice(&[0, 128, (RollDirection::Forward as u8) << 1]);
        payload.extend_from_slice(&37u32.to_le_bytes());
        payload.extend_from_slice(&0u16.to_le_bytes());

        let mut encoder = bfe_sim::wire::buffered::Encoder::new(8);
        let first = WireSnapshot {
            tick: 42.,
            epoch: 1.,
            slots: vec![],
            world: vec![WireField {
                id: 100_007.,
                schema: f64::from(DISPLAY_SCHEMA),
                generation: 3.,
                payload,
            }],
        };
        for part in encoder.encode(&first, None, 42., PositionBounds::LEGACY.width()).unwrap() {
            receiver.message(false, &part, 700.);
        }
        assert_eq!(receiver.fault, None);
        let shown = receiver
            .swbf2_display(7, 3)
            .copied()
            .expect("local 2005 receiver decodes soldier display without a network plan");
        assert!(!shown.sprint);
        assert_eq!(shown.roll, Some((RollDirection::Forward, 37, 0)));

        // Once the soldier departs, the local 2005 receiver forgets its display field.
        let mut own = bfe_sim::wire::codec::Writer::default();
        bfe_sim::wire::codec::own_datagram_into(
            &mut own,
            bfe_sim::wire::codec::OwnParts {
                epoch: 1.,
                tick: 42.,
                interval: 3.,
                baseline: 0.,
                ack: 0.,
                second: false,
                count: 1.,
                correction: None,
                summaries: None,
                cosmetics: None,
            },
        )
        .unwrap();
        receiver.message(false, &own.0, 700.);
        let cleared = WireSnapshot { tick: 45., epoch: 1., slots: vec![], world: vec![] };
        for part in encoder.encode(&cleared, Some(&first), 42., PositionBounds::LEGACY.width()).unwrap() {
            receiver.message(false, &part, 750.);
        }
        assert_eq!(receiver.fault, None);
        assert!(receiver.swbf2_display(7, 3).is_none());
    }

    #[test]
    fn local_swbf2_receiver_decodes_swbf2_own_soldier_body_without_network_plan() {
        use bfe_sim::movement::soldier::swbf2::body as swbf2_body;
        use bfe_sim::wire::codec::{own_correction_into, own_datagram_into, OwnParts, Writer};

        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        (receiver.registry, receiver.welcomed) = (true, true);
        receiver.own.id = 91.0;

        // Compact soldier body (124 bytes: 4 flag/enum bytes + 6 f64 numbers + 3 f64 vectors).
        let mut compact = Vec::with_capacity(124);
        compact.extend_from_slice(&[0u8, 0, 0, 0]); // flags=0, posture=stand, air=0, reserved=0
        for v in [100.0f64, 0.75, -0.1, 0.0, 0.0, 0.0] {
            compact.extend_from_slice(&v.to_le_bytes());
        }
        for v in [-482.5f64, -1.92, -1250.25, 1.5, 0.0, 2.25, 0.0, 1.0, 0.0] {
            compact.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(compact.len(), 124);
        let mut swbf2_payload = Vec::new();
        swbf2_payload.extend_from_slice(&swbf2_body::REVISION.to_le_bytes());
        swbf2_payload.extend_from_slice(&compact);
        swbf2_payload.extend_from_slice(&100.0f64.to_le_bytes()); // energy
        swbf2_payload.push(0); // moves = idle

        // Own-player envelope header (schema 11).
        let mut envelope = Vec::new();
        envelope.extend_from_slice(&1u32.to_le_bytes()); // epoch
        envelope.extend_from_slice(&1u32.to_le_bytes()); // content_epoch
        envelope.extend_from_slice(&1u16.to_le_bytes()); // class_id
        envelope.push(1); // team
        envelope.push(swbf2_body::SCHEMA);
        envelope.extend_from_slice(&0u32.to_le_bytes()); // vehicle_id
        envelope.extend_from_slice(&0u32.to_le_bytes()); // vehicle_generation
        envelope.extend_from_slice(&(swbf2_payload.len() as u16).to_le_bytes());
        envelope.extend_from_slice(&swbf2_payload);
        envelope.extend_from_slice(&100.0f64.to_le_bytes()); // health
        envelope.push(0); // dead
        envelope.extend_from_slice(&0.0f64.to_le_bytes()); // death_time
        envelope.extend_from_slice(&0.0f64.to_le_bytes()); // unit_dead_time
        envelope.push(0); // removed
        for _ in 0..3 {
            envelope.extend_from_slice(&0.0f64.to_le_bytes()); // kick
        }
        envelope.push(0); // zoom_step
        envelope.extend_from_slice(&1.0f64.to_le_bytes()); // zoom
        envelope.push(0); // first
        envelope.extend_from_slice(&[0u8, 0]); // selected

        let mut corr = Writer::default();
        own_correction_into(&mut corr, 91., 2., 11., &envelope, None).unwrap();
        let mut own = Writer::default();
        own_datagram_into(
            &mut own,
            OwnParts {
                epoch: 1.,
                tick: 60.,
                interval: 1.,
                baseline: 0.,
                ack: 1.,
                second: false,
                count: 1.,
                correction: Some(&corr.0),
                summaries: None,
                cosmetics: None,
            },
        )
        .unwrap();
        receiver.message(false, &own.0, 1000.);
        assert_eq!(receiver.fault, None);
        assert!(receiver.own.alive);
        assert!(
            (receiver.own.position[0] - (-482.5)).abs() < 0.01
                && (receiver.own.position[2] - (-1250.25)).abs() < 0.01,
            "local 2005 receiver must decode swbf2 soldier position without a network plan; got {:?}",
            receiver.own.position
        );
    }

    // Only a 2005 player marks a target: a 2004 battle's own correction that names one, with his seat
    // or with his droideka, is refused whole.
    #[test]
    fn a_marked_target_is_refused_in_a_2004_battle() {
        use bfe_family::GameFamily;
        use bfe_sim::{
            combat::defs::WeaponDefs,
            gen::{Droideka, Soldier, Unit, UnitBody, WireField, WireOwn, WireStoreName, WireStoreSetup},
            store::Strings,
            wire::{codec::own_datagram, store_capture::Capture as Maps, store_own::{Capture, Facts}},
        };
        let mut strings = Strings::new();
        let class = strings.intern_str("synthetic_driver");
        let setup = WireStoreSetup {
            item_capacity: 1, remote_capacity: 1, entity_capacity: 4, record_capacity: 4, seat_capacity: 1,
            classes: vec![WireStoreName { name: class, id: 1 }], ..Default::default()
        };
        let maps = Maps::new(&setup, &strings).unwrap();
        let defs = WeaponDefs::default();
        let packet = |droideka: bool, mark: Option<(u16, u32)>| -> Vec<u8> {
            let mut cap = Capture::new(&defs);
            let body = if droideka { UnitBody::Droideka(Droideka::default()) } else { UnitBody::Soldier(Soldier { normal: [0., 1., 0.], ..Default::default() }) };
            let schema = if droideka { cap.walker_swbf2(&body, mark).unwrap() } else {
                cap.mount(2, 5., 2., 1., &[0.; 2], 0, &[], &defs).unwrap();
                cap.mounted_mark(mark).unwrap();
                cap.foot(&body).unwrap()
            };
            let mut unit = Unit { class_name: class, team: 1., alive: true, generation: 1., soldier: body, ..Default::default() };
            unit.combat.health = 100.;
            cap.envelope(&unit, schema, (0., 0.), 1., 1., &maps, &defs, &Facts::default(), None).unwrap();
            own_datagram(&WireOwn {
                epoch: 1., tick: 1., interval: 1., baseline_tick: 0., ack_input: 1., own_parts: 1.,
                correction: Some(WireField { id: 7., generation: 1., schema: 11., payload: cap.payload.value.clone() }),
                ..Default::default()
            })
            .unwrap()
        };
        for (family, droideka, mark) in [GameFamily::Swbf1, GameFamily::Swbf2].into_iter()
            .flat_map(|f| [(f, false, None), (f, true, None), (f, false, Some((0x8029, 7))), (f, true, Some((12, 3)))]) {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            (receiver.registry, receiver.welcomed, receiver.control_family) = (true, true, family);
            receiver.message(false, &packet(droideka, mark), 16.);
            let refused = family == GameFamily::Swbf1 && mark.is_some();
            assert_eq!(receiver.fault.is_some(), refused, "{family:?} {droideka} {mark:?}: {:?}", receiver.fault);
            if droideka { assert_eq!(receiver.own.power_lock, mark.filter(|_| !refused)); }
        }
    }

    // The own correction's compact soldier prefix is the released one in both games: a flag byte above the
    // two released bits is refused whole, and the receiver keeps the pose it had.
    #[test]
    fn an_own_correction_with_a_flag_bit_above_the_released_two_is_refused_in_both_games() {
        use bfe_family::GameFamily;
        use bfe_sim::{
            combat::defs::WeaponDefs,
            gen::{Posture, Soldier, Unit, UnitBody, WireField, WireOwn, WireStoreName, WireStoreSetup},
            store::Strings,
            wire::{codec::own_datagram, store_capture::Capture as Maps, store_own::{Capture, Facts}},
        };
        let mut strings = Strings::new();
        let class = strings.intern_str("synthetic_hero");
        let setup = WireStoreSetup {
            item_capacity: 1, remote_capacity: 1, entity_capacity: 4, record_capacity: 4, seat_capacity: 1,
            classes: vec![WireStoreName { name: class, id: 1 }], ..Default::default()
        };
        let maps = Maps::new(&setup, &strings).unwrap();
        let defs = WeaponDefs::default();
        let mut cap = Capture::new(&defs);
        let facts = Facts::default();
        let mut packet = |tick: f64, position: [f64; 3], bit: u8| -> Vec<u8> {
            let body = UnitBody::Soldier(Soldier {
                position, settled: position, normal: [0., 1., 0.], posture: Posture::Stand, grounded: true, ..Default::default()
            });
            let schema = cap.foot(&body).unwrap();
            cap.body.value[0] |= bit;
            let mut unit = Unit { class_name: class, team: 1., alive: true, generation: 1., soldier: body, ..Default::default() };
            unit.combat.health = 100.;
            cap.envelope(&unit, schema, (0., 0.), 1., 1., &maps, &defs, &facts, None).unwrap();
            own_datagram(&WireOwn {
                epoch: 1., tick, interval: 1., baseline_tick: 0., ack_input: tick, own_parts: 1.,
                correction: Some(WireField { id: 7., generation: 1., schema: 11., payload: cap.payload.value.clone() }),
                ..Default::default()
            })
            .unwrap()
        };
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.registry = true;
            receiver.welcomed = true;
            receiver.control_family = family;
            receiver.message(false, &packet(1., [1., 2., 3.], 0), 16.0);
            assert_eq!(receiver.own.position, [1., 2., 3.], "{family:?}: the plain body is taken");
            for bit in [4u8, 8, 0x80] {
                receiver.message(false, &packet(2., [9., 8., 7.], bit), 32.0);
                assert_eq!(receiver.own.position, [1., 2., 3.], "{family:?}: flag bit {bit:#x} is refused");
            }
        }
    }

    /// A server's `deployed` list is judged whole.
    /// A stray entry (which would shift every id after it into agreement) or an
    /// overlong list makes no deployed id usable; a well formed list agrees
    /// only when it names this client's paths, and a stream's playback is no
    /// local battle.
    #[test]
    fn a_malformed_deployed_list_agrees_with_nothing() {
        let local = ["a".to_string(), "b".to_string()];
        let registry = |deployed: &str| format!(r#"{{"type":"entity-registry","registry":{{"contentEpoch":1}},"deployed":{deployed}}}"#);
        let agrees = |deployed: &str| {
            let mut receiver = Receiver::new(serde_json::json!({"contentEpoch":1}));
            receiver.message(true, registry(deployed).as_bytes(), 0.);
            assert!(receiver.registry && receiver.fault.is_none(), "{deployed}");
            receiver.deployed_agrees(&local)
        };
        assert!(agrees(r#"["a","b"]"#));
        assert!(!agrees(r#"["a",123,"b"]"#), "a stray entry");
        assert!(!agrees(r#""a""#), "not a list");
        assert!(!agrees(r#"["b","a"]"#), "another order");
        let long = serde_json::to_string(&vec!["a"; DEPLOYED_PATHS_MAX + 1]).unwrap();
        assert!(deployed_paths(&serde_json::from_str(&registry(&long)).unwrap()).is_none(), "overlong");
        // A server naming nothing agrees with a client that has nothing deployed.
        let mut receiver = Receiver::new(serde_json::json!({"contentEpoch":1}));
        receiver.message(true, br#"{"type":"entity-registry","registry":{"contentEpoch":1}}"#, 0.);
        assert!(receiver.deployed_agrees(&[]) && !receiver.deployed_agrees(&local));
    }

    #[test]
    fn own_steady_for_change_checks_body_and_incapacitations() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own = Own {
            id: 7.,
            generation: 2.,
            alive: true,
            grounded: true,
            settled: true,
            ..Default::default()
        };
        assert!(receiver.own_steady_for_change(false), "steady soldier");
        assert!(!receiver.own_steady_for_change(true), "held by a creature");

        receiver.own.grounded = false;
        assert!(!receiver.own_steady_for_change(false), "ungrounded soldier");
        receiver.own.grounded = true;

        receiver.own.settled = false;
        assert!(!receiver.own_steady_for_change(false), "unsettled soldier");
        receiver.own.settled = true;

        receiver.own.air = 1;
        assert!(!receiver.own_steady_for_change(false), "airborne soldier");
        receiver.own.air = 0;

        receiver.own.dive = 0.25;
        assert!(!receiver.own_steady_for_change(false), "diving soldier");
        receiver.own.dive = 0.;

        receiver.own.lock = 0.2;
        assert!(!receiver.own_steady_for_change(false), "movement-locked soldier");
        receiver.own.lock = 0.;

        receiver.own.swbf2_busy = true;
        assert!(!receiver.own_steady_for_change(false), "rolling/tumbling/recovering 2005 soldier");
        receiver.own.swbf2_busy = false;

        receiver.own.mount = Some((1, 1, 0));
        assert!(!receiver.own_steady_for_change(false), "seated");
        receiver.own.mount = None;

        receiver.own.remote = Some((1, 1, 0));
        assert!(!receiver.own_steady_for_change(false), "piloting recon droid");
        receiver.own.remote = None;

        receiver.swbf2_combat_displays.insert(
            7,
            (2, bfe_sim::wire::melee::Display { choked: Some(0), ..Default::default() }),
        );
        assert!(!receiver.own_steady_for_change(false), "Force choked");
        receiver.swbf2_combat_displays.insert(
            7,
            (
                2,
                bfe_sim::wire::melee::Display {
                    tumble: Some(bfe_sim::wire::melee::TumblePose {
                        phase: 2,
                        flags: 0,
                        origin: 10.,
                        angle_origin: 0.,
                        spin_rate: 0.,
                        heading: 0.,
                    }),
                    ..Default::default()
                },
            ),
        );
        assert!(!receiver.own_steady_for_change(false), "tumbling");
        receiver.swbf2_combat_displays.clear();

        receiver.own.walker = true;
        receiver.own.walker_mode = 0;
        assert!(receiver.own_steady_for_change(false), "deployed grounded droideka");
        for blocked_mode in [3u8, 4, 11, 12, 13] {
            receiver.own.walker_mode = blocked_mode;
            assert!(!receiver.own_steady_for_change(false), "droideka mode {blocked_mode}");
        }
        receiver.own.walker_mode = 0;
        receiver.own.grounded = false;
        assert!(!receiver.own_steady_for_change(false), "airborne droideka");
    }

    // An old client (without TURRET_AIM) on a new server skips the optional TURRET_AIM field
    // inside BNO1 and keeps working in a manned turret through its ordinary own-player correction
    // with no fault; a new client ties it to the BNO1 tick, ignores late reordered BNO1 datagrams,
    // clears it on vacate and epoch change, and refuses TURRET_AIM if ever sent in shared BNS1.
    #[test]
    fn turret_aim_field_works_in_own_datagram_and_is_skipped_by_older_clients() {
        use bfe_sim::{
            combat::defs::WeaponDefs,
            gen::{Posture, Soldier, Unit, UnitBody, WireField, WireOwn, WireSnapshot, WireStoreName, WireStoreSetup},
            movement::soldier::swbf2::{ControlSpeed, State as Swbf2State, Tuning},
            store::Strings,
            wire::{
                buffered::Encoder,
                codec::own_datagram,
                revisions::{plan, Checks, Support, Supports, Table, SUPPORTS, TURRET_AIM, WRITES},
                store_capture::Capture as Maps,
                store_own::{Capture, Facts},
                turret_aim,
            },
        };
        let mut strings = Strings::new();
        let class = strings.intern_str("synthetic_gunner");
        let setup = WireStoreSetup {
            item_capacity: 1, remote_capacity: 1, entity_capacity: 4, record_capacity: 4, seat_capacity: 1,
            classes: vec![WireStoreName { name: class, id: 1 }], ..Default::default()
        };
        let maps = Maps::new(&setup, &strings).unwrap();
        let defs = WeaponDefs::default();
        let mut cap = Capture::new(&defs);
        let facts = Facts::default();
        let row = ControlSpeed { forward: 1.0, strafe: 1.0, turn: 1.0 };
        let tuning = Tuning {
            stand: row, crouch: row, sprint: row, jump: row, jet: row, jetpack: None, roll: row, tumble: row,
            sprint_accelerate_time: 0.4, energy_capacity: 70.0, energy_floor: 0.0, energy_restore: 4.0,
            energy_restore_idle: 6.0, energy_drain_sprint: 9.0, energy_min_sprint: 12.0, energy_cost_jump: 3.0,
            energy_cost_jump_sprint: None, energy_cost_roll: 11.0, jump_height: 1.2, jump_forward_speed_factor: 1.1,
            jump_strafe_speed_factor: 0.9, roll_speed_factor: 1.7, roll_frames: 25, recover_from_tumble: false,
            getup_front_seconds: 1.0, getup_back_seconds: 1.0,
        };
        let body = UnitBody::Soldier(Soldier {
            position: [0., 0., 0.], settled: [0., 0., 0.], normal: [0., 1., 0.], posture: Posture::Stand, grounded: true, ..Default::default()
        });
        let schema = cap.foot_swbf2(&body, &Swbf2State::new(&tuning), [false; 2], None).unwrap();
        cap.mount(3, 5., 1., 0., &[0.4, -0.1, 0.2, 0., 0., 0.], 0, &[], &defs).unwrap();
        let mut unit = Unit { class_name: class, team: 1., alive: true, generation: 1., soldier: body, ..Default::default() };
        unit.combat.health = 100.;
        cap.envelope(&unit, schema, (0., 0.), 1., 1., &maps, &defs, &facts, None).unwrap();
        let corr_bytes = cap.payload.value.clone();
        let make_ask = |tick: f64, ask: [f64; 2]| {
            let mut payload = Vec::new();
            turret_aim::encode_into(ask, &mut payload);
            WireField { id: 5., schema: turret_aim::SCHEMA, generation: tick, payload }
        };
        let own_pkt = |epoch: f64, tick: f64, summaries: Vec<WireField>, base_summaries: Vec<WireField>| {
            own_datagram(&WireOwn {
                epoch, tick, interval: 3., baseline_tick: if base_summaries.is_empty() { 0. } else { 3. },
                ack_input: tick, own_parts: 1.,
                correction: Some(WireField { id: 7., generation: 1., schema: 11., payload: corr_bytes.clone() }),
                baseline_payload: (!base_summaries.is_empty()).then(|| corr_bytes.clone()),
                summaries: Some(summaries),
                baseline_summaries: (!base_summaries.is_empty()).then_some(base_summaries),
                ..Default::default()
            })
            .unwrap()
        };
        let classes = vec![None, Some(tuning)];
        let mut encoder = Encoder::new(8);
        let empty_snap = |epoch: f64, tick: f64| WireSnapshot { tick, epoch, slots: vec![], world: vec![] };

        // Old client (supports everything except TURRET_AIM) on new server (WRITES includes TURRET_AIM).
        let older_supports: Vec<Support> = SUPPORTS.iter().copied().filter(|s| s.kind != TURRET_AIM).collect();
        let older_plan = plan(&Table::of(WRITES), &Supports::of(&older_supports)).unwrap();
        let mut old_client = Receiver::new(serde_json::Value::Null);
        old_client.network.borrow_mut().check_records(Box::new(Checks::new(older_plan.clone(), classes.clone())));
        (old_client.registry, old_client.welcomed, old_client.swbf2_plan) = (true, true, Some(older_plan));
        let ask3 = make_ask(3., [0.5, -0.1]);
        for part in encoder.encode(&empty_snap(1., 3.), None, 3., PositionBounds::LEGACY.width()).unwrap() {
            old_client.message(false, part, 150.);
        }
        old_client.message(false, &own_pkt(1., 3., vec![ask3.clone()], vec![]), 150.);
        assert_eq!(old_client.fault, None);
        assert_eq!(old_client.own.turret_ask, None);
        assert_eq!(old_client.own.mount, Some((5, 1, 0)));
        assert_eq!(old_client.own.mount_kind, k::TURRET);
        // Delta update and removal inside BNO1 also skip cleanly on the older client.
        old_client.message(false, &own_pkt(1., 6., vec![make_ask(6., [0.2, 0.0])], vec![ask3.clone()]), 300.);
        assert_eq!(old_client.fault, None);
        old_client.message(false, &own_pkt(1., 9., vec![], vec![ask3.clone()]), 450.);
        assert_eq!(old_client.fault, None);

        // New client on new server: receives asked aim inside BNO1, ignores late reordered BNO1,
        // clears on vacate and epoch change, and refuses TURRET_AIM in shared BNS1.
        let new_plan = plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap();
        let mut new_client = Receiver::new(serde_json::Value::Null);
        new_client.network.borrow_mut().check_records(Box::new(Checks::new(new_plan.clone(), classes.clone())));
        (new_client.registry, new_client.welcomed, new_client.swbf2_plan) = (true, true, Some(new_plan.clone()));
        for part in encoder.encode(&empty_snap(1., 3.), None, 3., PositionBounds::LEGACY.width()).unwrap() {
            new_client.message(false, part, 150.);
        }
        new_client.message(false, &own_pkt(1., 3., vec![ask3.clone()], vec![]), 150.);
        assert_eq!(new_client.fault, None);
        assert_eq!(new_client.own.turret_ask, Some((3., 5, [0.5, -0.1])));
        // Out-of-order: tick 9 arrives before tick 6; late tick 6 must NOT overwrite tick 9's ask.
        new_client.message(false, &own_pkt(1., 9., vec![make_ask(9., [0.1, 0.0])], vec![ask3.clone()]), 300.);
        assert_eq!(new_client.own.turret_ask, Some((9., 5, [0.1, 0.0])));
        new_client.message(false, &own_pkt(1., 6., vec![make_ask(6., [-0.9, 0.2])], vec![ask3.clone()]), 350.);
        assert_eq!(new_client.fault, None);
        assert_eq!(new_client.own.turret_ask, Some((9., 5, [0.1, 0.0])));
        // Vacate (no TURRET_AIM in tick 12) clears own.turret_ask immediately.
        new_client.message(false, &own_pkt(1., 12., vec![], vec![ask3.clone()]), 450.);
        assert_eq!(new_client.fault, None);
        assert_eq!(new_client.own.turret_ask, None);
        // Re-install and verify epoch change clears it.
        new_client.message(false, &own_pkt(1., 15., vec![make_ask(15., [0.4, 0.0])], vec![ask3.clone()]), 550.);
        assert_eq!(new_client.own.turret_ask, Some((15., 5, [0.4, 0.0])));
        for part in encoder.encode(&empty_snap(2., 1.), None, 3., PositionBounds::LEGACY.width()).unwrap() {
            new_client.message(false, part, 650.);
        }
        assert_eq!(new_client.fault, None);
        assert_eq!(new_client.own.turret_ask, None);

        // A missile warning comes, moves with the missile and ends with its field; an unchanged
        // datagram's comes from its baseline.
        let warn = |tick: f64, metres: f32| {
            let mut payload = Vec::new();
            bfe_sim::wire::missile_warning::encode_into(metres, &mut payload);
            WireField { id: 0., schema: bfe_sim::wire::missile_warning::SCHEMA, generation: tick, payload }
        };
        let mut warned = Receiver::new(serde_json::Value::Null);
        warned.network.borrow_mut().check_records(Box::new(Checks::new(new_plan.clone(), classes.clone())));
        (warned.registry, warned.welcomed, warned.swbf2_plan) = (true, true, Some(new_plan.clone()));
        for part in encoder.encode(&empty_snap(1., 3.), None, 3., PositionBounds::LEGACY.width()).unwrap() {
            warned.message(false, part, 150.);
        }
        let first = warn(3., 240.);
        warned.message(false, &own_pkt(1., 3., vec![first.clone()], vec![]), 150.);
        assert_eq!((warned.fault, warned.own.alive, warned.missile_warning()), (None, true, Some(240.)));
        warned.message(false, &own_pkt(1., 6., vec![warn(6., 180.)], vec![first.clone()]), 300.);
        assert_eq!(warned.missile_warning(), Some(180.));
        warned.message(false, &own_pkt(1., 9., vec![first.clone()], vec![first.clone()]), 450.);
        assert_eq!(warned.missile_warning(), Some(240.));
        warned.message(false, &own_pkt(1., 12., vec![], vec![first.clone()]), 600.);
        assert_eq!((warned.fault, warned.missile_warning()), (None, None));
        // It is his alone: the shared snapshot never carries one.
        for part in encoder.encode(&WireSnapshot { tick: 15., epoch: 1., slots: vec![], world: vec![first] }, None, 3., PositionBounds::LEGACY.width()).unwrap() {
            warned.message(false, part, 750.);
        }
        assert!(warned.fault.is_some());

        // A shared BNS1 snapshot carrying TURRET_AIM is refused.
        let mut shared_check = Receiver::new(serde_json::Value::Null);
        shared_check.network.borrow_mut().check_records(Box::new(Checks::new(new_plan.clone(), classes)));
        (shared_check.registry, shared_check.welcomed, shared_check.swbf2_plan) = (true, true, Some(new_plan));
        let bad_snap = WireSnapshot { tick: 3., epoch: 1., slots: vec![], world: vec![ask3] };
        for part in encoder.encode(&bad_snap, None, 3., PositionBounds::LEGACY.width()).unwrap() {
            shared_check.message(false, part, 150.);
        }
        assert!(shared_check.fault.is_some(), "TURRET_AIM in shared BNS1 must fault");
    }

    // A saber hero's own combo record (kind 38): an older client skips it inside BNO1 with no fault;
    // a client of this build reads it with each correction, from that datagram or (unchanged, so
    // not on the wire) from its baseline, and only for that correction's tick, soldier and life:
    // none on a keyframe without it, on its removal, on a new epoch, for a datagram without his
    // correction, after a death, a team or slot change; a late datagram's is not taken; and it is
    // refused in shared BNS1. On an older server (no kind 38 in its table, none sent) the client
    // has none and reconciles from the shared display, as before; one arriving there is refused.
    #[test]
    fn a_hero_combo_record_is_kept_from_his_own_datagrams_and_skipped_by_older_clients() {
        use bfe_sim::{
            gen::{Posture, Soldier, Unit, UnitBody, WireField, WireOwn, WireSnapshot, WireStoreName, WireStoreSetup},
            movement::soldier::swbf2::{ControlSpeed, State as Swbf2State, Tuning},
            store::Strings,
            wire::{
                buffered::Encoder,
                codec::own_datagram,
                own_melee::{OwnMelee, SCHEMA},
                revisions::{plan, Checks, Entry, Support, Supports, Table, OWN_MELEE, SUPPORTS, WRITES},
                store_capture::Capture as Maps,
                store_own::{Capture, Facts},
            },
        };
        let mut strings = Strings::new();
        let class = strings.intern_str("synthetic_hero");
        let setup = WireStoreSetup {
            item_capacity: 1, remote_capacity: 1, entity_capacity: 4, record_capacity: 4, seat_capacity: 1,
            classes: vec![WireStoreName { name: class, id: 1 }], ..Default::default()
        };
        let maps = Maps::new(&setup, &strings).unwrap();
        let defs = bfe_sim::combat::defs::WeaponDefs::default();
        let mut cap = Capture::new(&defs);
        let row = ControlSpeed { forward: 1.0, strafe: 1.0, turn: 1.0 };
        let tuning = Tuning {
            stand: row, crouch: row, sprint: row, jump: row, jet: row, jetpack: None, roll: row, tumble: row,
            sprint_accelerate_time: 0.4, energy_capacity: 70.0, energy_floor: 0.0, energy_restore: 4.0,
            energy_restore_idle: 6.0, energy_drain_sprint: 9.0, energy_min_sprint: 12.0, energy_cost_jump: 3.0,
            energy_cost_jump_sprint: None, energy_cost_roll: 11.0, jump_height: 1.2, jump_forward_speed_factor: 1.1,
            jump_strafe_speed_factor: 0.9, roll_speed_factor: 1.7, roll_frames: 25, recover_from_tumble: false,
            getup_front_seconds: 1.0, getup_back_seconds: 1.0,
        };
        let body = UnitBody::Soldier(Soldier {
            position: [0., 0., 0.], settled: [0., 0., 0.], normal: [0., 1., 0.], posture: Posture::Stand, grounded: true, ..Default::default()
        });
        let schema = cap.foot_swbf2(&body, &Swbf2State::new(&tuning), [false; 2], None).unwrap();
        let mut unit = Unit { class_name: class, team: 1., alive: true, generation: 1., soldier: body, ..Default::default() };
        unit.combat.health = 100.;
        cap.envelope(&unit, schema, (0., 0.), 1., 1., &maps, &defs, &Facts::default(), None).unwrap();
        let corr_bytes = cap.payload.value.clone();
        // His correction in another life (and team), as the server writes it.
        let mut envelope = |team: f64, life: f64| {
            let soldier = Unit { team, generation: life, ..unit.clone() };
            cap.envelope(&soldier, schema, (0., 0.), 1., 1., &maps, &defs, &Facts::default(), None).unwrap();
            cap.payload.value.clone()
        };
        let (corr_two, corr_wide) = (envelope(2., 2.), envelope(1., 4_000_000_000.));
        // A record of `life` for soldier `id`: `state`, begun on step `entered` of a clock based on tick 0.
        let record = |id: f64, state: u16, entered: f64, life: f64| {
            let mut payload = Vec::new();
            OwnMelee::plain(state, 0, entered as u32).encode_into(&mut payload);
            WireField { id, schema: SCHEMA, generation: life, payload }
        };
        let combo = |state: u16, origin: f64, life: f64| record(100_007., state, origin, life);
        // His own datagram: `correction` (soldier id, life, bytes) or none, on `baseline` with its correction bytes.
        let pkt = |tick: f64, baseline: f64, correction: Option<(f64, f64, &Vec<u8>)>, base_correction: &Vec<u8>, summaries: Vec<WireField>,
            base_summaries: Vec<WireField>| {
            own_datagram(&WireOwn {
                epoch: 1., tick, interval: 3., baseline_tick: baseline, ack_input: tick, own_parts: 1.,
                correction: correction.map(|(id, life, bytes)| WireField { id, generation: life, schema: 11., payload: bytes.clone() }),
                baseline_payload: (baseline > 0.).then(|| base_correction.clone()),
                summaries: Some(summaries),
                baseline_summaries: (baseline > 0.).then_some(base_summaries),
                ..Default::default()
            })
            .unwrap()
        };
        let own_pkt = |tick: f64, baseline: f64, summaries: Vec<WireField>, base_summaries: Vec<WireField>| {
            pkt(tick, baseline, Some((7., 1., &corr_bytes)), &corr_bytes, summaries, base_summaries)
        };
        let classes = vec![None, Some(tuning)];
        let mut encoder = Encoder::new(8);
        let joined = |plan: bfe_sim::wire::revisions::Plan| {
            let mut client = Receiver::new(serde_json::Value::Null);
            client.network.borrow_mut().check_records(Box::new(Checks::new(plan.clone(), classes.clone())));
            (client.registry, client.welcomed, client.swbf2_plan) = (true, true, Some(plan));
            client
        };
        // A tick's shared snapshot on the baseline `base` (0: none), then (when given) his own datagram on the same
        // baseline: a tick serves as a baseline only once both are complete.
        let mut send = |client: &mut Receiver, epoch: f64, tick: f64, base: f64, world: Vec<WireField>, own: Option<Vec<u8>>, at: f64| {
            let baseline = WireSnapshot { tick: base, epoch, slots: vec![], world: vec![] };
            let current = WireSnapshot { tick, epoch, slots: vec![], world };
            for part in encoder.encode(&current, (base > 0.).then_some(&baseline), 3., PositionBounds::LEGACY.width()).unwrap() {
                client.message(false, part, at);
            }
            if let Some(own) = own {
                client.message(false, &own, at);
            }
        };
        let guard = combo(4, 2., 1.);
        let swing = combo(6, 9., 1.);
        let pose = |field: &WireField| OwnMelee::decode(&field.payload).unwrap();

        // An older client on this server: skips every one, faults on none, takes every correction.
        let older: Vec<Support> = SUPPORTS.iter().copied().filter(|s| s.kind != OWN_MELEE).collect();
        let mut old = joined(plan(&Table::of(WRITES), &Supports::of(&older)).unwrap());
        for (tick, base, packet) in [(3., 0., own_pkt(3., 0., vec![guard.clone()], vec![])), (6., 3., own_pkt(6., 3., vec![guard.clone()], vec![guard.clone()])),
            (9., 3., own_pkt(9., 3., vec![swing.clone()], vec![guard.clone()])), (12., 9., own_pkt(12., 9., vec![], vec![swing.clone()]))] {
            send(&mut old, 1., tick, base, vec![], Some(packet), tick * 10.);
            assert_eq!((old.fault, old.own.tick, old.own.hero_combo), (None, tick, None));
        }

        // A client of this build.
        let fresh = || joined(plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap());
        let mut new = fresh();
        send(&mut new, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        assert_eq!((new.fault, new.swbf2_own_melee()), (None, Some((3., pose(&guard)))));
        // Unchanged since the baseline: not on the wire, his state at the new correction's tick from the baseline's.
        send(&mut new, 1., 6., 3., vec![], Some(own_pkt(6., 3., vec![guard.clone()], vec![guard.clone()])), 60.);
        assert_eq!((new.fault, new.swbf2_own_melee()), (None, Some((6., pose(&guard)))));
        send(&mut new, 1., 12., 3., vec![], Some(own_pkt(12., 3., vec![swing.clone()], vec![guard.clone()])), 120.);
        assert_eq!((new.fault, new.swbf2_own_melee()), (None, Some((12., pose(&swing)))));
        // A late datagram's state is not taken over a newer one's.
        new.message(false, &own_pkt(9., 3., vec![combo(5, 8., 1.)], vec![guard.clone()]), 125.);
        assert_eq!((new.fault, new.swbf2_own_melee()), (None, Some((12., pose(&swing)))));
        // Removed (he died): none.
        send(&mut new, 1., 15., 12., vec![], Some(own_pkt(15., 12., vec![], vec![swing.clone()])), 150.);
        assert_eq!((new.fault, new.own.tick, new.swbf2_own_melee()), (None, 15., None));
        // A record of another life than his correction's is not his: none.
        send(&mut new, 1., 18., 0., vec![], Some(own_pkt(18., 0., vec![combo(0, 17., 2.)], vec![])), 180.);
        assert_eq!((new.fault, new.own.tick, new.swbf2_own_melee()), (None, 18., None));
        // A new epoch drops it.
        send(&mut new, 1., 21., 0., vec![], Some(own_pkt(21., 0., vec![guard.clone()], vec![])), 210.);
        assert!(new.own.hero_combo.is_some());
        send(&mut new, 2., 1., 0., vec![], None, 220.);
        assert_eq!((new.fault, new.own.hero_combo), (None, None));

        // A keyframe without the record after one with it: none.
        let mut keyframe = fresh();
        send(&mut keyframe, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        send(&mut keyframe, 1., 6., 0., vec![], Some(own_pkt(6., 0., vec![], vec![])), 60.);
        assert_eq!((keyframe.fault, keyframe.own.tick, keyframe.swbf2_own_melee()), (None, 6., None));
        // None, then a record he never acknowledged, then none again on the same baseline (nothing on the wire): none.
        let mut flicker = fresh();
        send(&mut flicker, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![], vec![])), 30.);
        send(&mut flicker, 1., 6., 3., vec![], Some(own_pkt(6., 3., vec![guard.clone()], vec![])), 60.);
        assert_eq!(flicker.swbf2_own_melee(), Some((6., pose(&guard))));
        send(&mut flicker, 1., 9., 3., vec![], Some(own_pkt(9., 3., vec![], vec![])), 90.);
        assert_eq!((flicker.fault, flicker.own.tick, flicker.swbf2_own_melee()), (None, 9., None));
        // A record without his correction stays out: the record of his newest correction stands, with its tick.
        let mut uncorrected = fresh();
        send(&mut uncorrected, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        send(&mut uncorrected, 1., 6., 3., vec![], Some(pkt(6., 3., None, &corr_bytes, vec![swing.clone()], vec![guard.clone()])), 60.);
        assert_eq!((uncorrected.fault, uncorrected.own.tick, uncorrected.swbf2_own_melee()), (None, 3., Some((3., pose(&guard)))));
        // A hostile server. A record of the largest soldier id, one a byte short and one a byte long
        // are each refused with their datagram, nothing of it taken and nothing broken; a record of a state past any
        // machine's is a record, his prediction's to ignore.
        let mut hostile = fresh();
        send(&mut hostile, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        let resized = |by: i32| {
            let mut field = combo(4, 5., 1.);
            if by < 0 { field.payload.pop(); } else { field.payload.push(0); }
            field
        };
        for (n, packet) in [
            own_pkt(6., 3., vec![record(f64::from(u32::MAX), 4, 5., 1.)], vec![guard.clone()]),
            own_pkt(6., 3., vec![resized(-1)], vec![guard.clone()]),
            own_pkt(6., 3., vec![resized(1)], vec![guard.clone()]),
        ].into_iter().enumerate() {
            hostile.message(false, &packet, 60. + n as f64);
            assert_eq!((hostile.fault, hostile.own.tick, hostile.swbf2_own_melee()), (None, 3., Some((3., pose(&guard)))), "hostile datagram {n}");
        }
        send(&mut hostile, 1., 6., 3., vec![], Some(own_pkt(6., 3., vec![combo(u16::MAX, 5., 1.)], vec![guard.clone()])), 70.);
        assert_eq!((hostile.fault, hostile.swbf2_own_melee().map(|(tick, c)| (tick, c.state))), (None, Some((6., u16::MAX))));
        // A correction of the largest soldier id: refused (the match ends with the plain refusal), nothing taken, no
        // arithmetic on it reached.
        let mut huge = fresh();
        send(&mut huge, 1., 3., 0., vec![], Some(pkt(3., 0., Some((f64::from(u32::MAX), 1., &corr_bytes)), &corr_bytes, vec![guard.clone()], vec![])), 30.);
        assert_eq!((huge.fault, huge.own.tick, huge.swbf2_own_melee()), (Some("a Battlefront II correction for a soldier outside the battle"), 0., None));

        // The brief's list. Another hero's record beside his own in his datagram: his own is the one he keeps.
        let mut second = fresh();
        let other = record(100_008., 6, 3., 1.);
        send(&mut second, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone(), other.clone()], vec![])), 30.);
        assert_eq!(second.swbf2_own_melee(), Some((3., pose(&guard))));
        send(&mut second, 1., 6., 0., vec![], Some(own_pkt(6., 0., vec![other], vec![])), 60.);
        assert_eq!((second.fault, second.swbf2_own_melee()), (None, None), "another hero's record alone is not his");
        // Becoming a hero mid-life, or a record first seen mid-life: his from its own correction on, not before.
        let mut midlife = fresh();
        send(&mut midlife, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![], vec![])), 30.);
        assert_eq!(midlife.swbf2_own_melee(), None);
        send(&mut midlife, 1., 6., 3., vec![], Some(own_pkt(6., 3., vec![guard.clone()], vec![])), 60.);
        assert_eq!(midlife.swbf2_own_melee(), Some((6., pose(&guard))));
        // Death and respawn as no hero, on another team (a new life): the old life's record is not carried over.
        send(&mut midlife, 1., 9., 6., vec![], Some(pkt(9., 6., Some((7., 2., &corr_two)), &corr_bytes, vec![], vec![guard.clone()])), 90.);
        assert_eq!((midlife.fault, midlife.own.tick, midlife.own.team, midlife.swbf2_own_melee()), (None, 9., 2, None));
        // A record in the new life is his from its correction on.
        send(&mut midlife, 1., 12., 9., vec![], Some(pkt(12., 9., Some((7., 2., &corr_two)), &corr_two, vec![combo(4, 11., 2.)], vec![])), 120.);
        assert_eq!(midlife.swbf2_own_melee().map(|(tick, c)| (tick, c.state)), Some((12., 4)));
        // A slot change (another soldier id for his correction): the record of the old slot is not his.
        send(&mut midlife, 1., 15., 12., vec![], Some(pkt(15., 12., Some((9., 2., &corr_two)), &corr_two, vec![combo(4, 11., 2.)], vec![combo(4, 11., 2.)])), 150.);
        assert_eq!((midlife.fault, midlife.swbf2_own_melee()), (None, None));
        // The same record twice in a row (unchanged, so on the wire once): his at both corrections.
        let mut twice = fresh();
        send(&mut twice, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        send(&mut twice, 1., 6., 0., vec![], Some(own_pkt(6., 0., vec![guard.clone()], vec![])), 60.);
        assert_eq!(twice.swbf2_own_melee(), Some((6., pose(&guard))));
        // A life above 2^31: matched by equality, with no order on lives, so nothing wraps.
        let mut wide = fresh();
        let wide_guard = combo(4, 2., 4_000_000_000.);
        send(&mut wide, 1., 3., 0., vec![], Some(pkt(3., 0., Some((7., 4_000_000_000., &corr_wide)), &corr_wide, vec![wide_guard.clone()], vec![])), 30.);
        assert_eq!((wide.fault, wide.swbf2_own_melee().map(|(tick, c)| (tick, c.state))), (None, Some((3., 4))));
        send(&mut wide, 1., 6., 3., vec![], Some(pkt(6., 3., Some((7., 4_000_000_000., &corr_wide)), &corr_wide, vec![combo(4, 2., 3.)], vec![wide_guard])), 60.);
        assert_eq!(wide.swbf2_own_melee(), None, "a record of another life");

        // A late own datagram (an older one after a newer one, ordinary jitter) is not taken, yet completes its tick
        // as a baseline: the later datagrams on it that leave the unchanged record out still read it, every one.
        let mut reordered = fresh();
        send(&mut reordered, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![guard.clone()], vec![])), 30.);
        send(&mut reordered, 1., 6., 3., vec![], None, 60.);
        reordered.message(false, &own_pkt(9., 3., vec![guard.clone()], vec![guard.clone()]), 90.);
        assert_eq!(reordered.swbf2_own_melee(), Some((9., pose(&guard))));
        reordered.message(false, &own_pkt(6., 3., vec![swing.clone()], vec![guard.clone()]), 95.);
        assert_eq!(reordered.swbf2_own_melee(), Some((9., pose(&guard))), "the late datagram's record is not taken");
        assert_eq!(reordered.network.borrow().header[h::ACK_TICK], 6., "the late datagram completed its tick");
        for (tick, base, record) in [(12., 6., &swing), (15., 12., &swing), (18., 15., &swing)] {
            send(&mut reordered, 1., tick, base, vec![], Some(own_pkt(tick, base, vec![record.clone()], vec![record.clone()])), tick * 10.);
            assert_eq!((reordered.fault, reordered.swbf2_own_melee()), (None, Some((tick, pose(record)))), "tick {tick} on {base}");
        }
        // A baseline as old as the session keeps (127 ticks) at every publication interval, the record unchanged
        // since it: read at every tick on it.
        let mut every_encoder = Encoder::new(8);
        for interval in [1., 2., 3.] {
            let mut aged = fresh();
            let own_every = |tick: f64, baseline: f64| own_datagram(&WireOwn {
                epoch: 1., tick, interval, baseline_tick: baseline, ack_input: tick, own_parts: 1.,
                correction: Some(WireField { id: 7., generation: 1., schema: 11., payload: corr_bytes.clone() }),
                baseline_payload: (baseline > 0.).then(|| corr_bytes.clone()),
                summaries: Some(vec![guard.clone()]),
                baseline_summaries: (baseline > 0.).then(|| vec![guard.clone()]),
                ..Default::default()
            }).unwrap();
            let mut tick = interval;
            while tick - interval < 128. {
                let base = if tick == interval { 0. } else { interval };
                let (baseline, current) = (WireSnapshot { tick: base, epoch: 1., slots: vec![], world: vec![] }, WireSnapshot { tick, epoch: 1., slots: vec![], world: vec![] });
                for part in every_encoder.encode(&current, (base > 0.).then_some(&baseline), interval, PositionBounds::LEGACY.width()).unwrap() {
                    aged.message(false, part, tick * 10.);
                }
                aged.message(false, &own_every(tick, base), tick * 10.);
                assert_eq!((aged.fault, aged.swbf2_own_melee()), (None, Some((tick, pose(&guard)))), "every {interval} ticks, tick {tick} on {base}");
                tick += interval;
            }
        }

        // Never in shared BNS1.
        let mut shared = joined(plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap());
        send(&mut shared, 1., 3., 0., vec![guard.clone()], None, 30.);
        assert!(shared.fault.is_some(), "the hero combo record in shared BNS1 must fault");

        // An older server: its table has no kind 38 and it sends none. This client keeps none (its
        // prediction reconciles from the shared display); one arriving anyway is refused.
        let without: Vec<Entry> = WRITES.iter().copied().filter(|e| e.kind != OWN_MELEE).collect();
        let mut on_old = joined(plan(&Table::of(&without), &Supports::of(SUPPORTS)).unwrap());
        send(&mut on_old, 1., 3., 0., vec![], Some(own_pkt(3., 0., vec![], vec![])), 30.);
        send(&mut on_old, 1., 6., 3., vec![], Some(own_pkt(6., 3., vec![], vec![])), 60.);
        assert_eq!((on_old.fault, on_old.own.tick, on_old.swbf2_own_melee()), (None, 6., None));
        send(&mut on_old, 1., 9., 6., vec![], Some(own_pkt(9., 6., vec![guard], vec![])), 90.);
        assert_eq!(on_old.own.hero_combo, None);
        assert_eq!(on_old.own.tick, 6., "a datagram with a record the match does not name is not taken");
    }
}
