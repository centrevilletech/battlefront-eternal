//! Vehicle constructor records prepare the same rig and batches as the client.
//! Live frames bind qualified snapshot identities to those retained resources;
//! Vehicles owns placement, animation, seats and all published node matrices.
use super::{index::Index, receiver::Receiver, replay::Collision};
use crate::render_bridge::Bridge;
use bfe_content_native::{
    loader::authored_json,
    placed::{Part, Placements, PosedBounds},
    BattleContent,
};
use bfe_presentation::{
    layout::{
        cast_ray as ray, vehicle_entry as e, vehicle_entry_output as o, vehicle_frame as f, vehicle_header as h, vehicle_mode as mode,
        vehicle_node as n, vehicle_seat_input as seat, VERSION,
    },
    network_layout::{net_kind as k, net_mount_output as mo, net_record as r},
    vehicles::Vehicles,
};
use bfe_render::instances as draw;
use serde_json::{json, Value};
use bfe_sim::units::shapes::{arr, v3};
use three::{Matrix4, Quaternion, Vector3};
mod tethers;
mod treads;
const POOL: usize = 64;

fn touches_triangles(positions: &[f32], indices: &[u32], point: [f64; 3], reach: f64) -> bool {
    let vertex = |i: u32| -> Option<[f64; 3]> {
        let at = (i as usize).checked_mul(3)?;
        let xyz = positions.get(at..)?.get(..3)?;
        Some([xyz[0] as f64, xyz[1] as f64, xyz[2] as f64])
    };
    indices.chunks_exact(3).any(|tri| {
        let (Some(a), Some(b), Some(c)) = (vertex(tri[0]), vertex(tri[1]), vertex(tri[2])) else { return false };
        let nearest = bfe_sim::collision::spheres::closest_point_to_point(a, b, c, point);
        (0..3).map(|axis| (nearest[axis] - point[axis]).powi(2)).sum::<f64>() <= reach * reach
    })
}

fn camera_angles(quaternion: &three::Quaternion, flying: bool) -> three::Euler {
    let mut angles = three::Euler::default();
    // Camera seat pivots follow the displayed root's Euler order.
    let order = if flying { three::EulerOrder::XYZ } else { three::EulerOrder::YXZ };
    angles.set_from_quaternion(quaternion, Some(order));
    angles
}
pub(crate) fn hull_heading(row: &[f64]) -> f64 {
    // Vehicle records carry a quaternion, not the soldier yaw field.
    let q = &row[r::QUATERNION..r::QUATERNION + 4];
    let mut angles = three::Euler::default();
    angles.set_from_quaternion(&three::Quaternion::new(q[0], q[1], q[2], q[3]), Some(three::EulerOrder::YXZ));
    angles.y
}
/// Decode a signed mount angle in radians (32767 is a half turn).
pub(super) fn lean_angle(code: f64) -> f64 {
    code * std::f64::consts::PI / 32767.
}

/// The wire starts with Landed. The gear animator reserves zero for Other.
fn gear_state(state: f64) -> f64 {
    use bfe_presentation::layout::vehicle_flight_state as pose;
    use bfe_sim::gen::FlightState;
    f64::from(match FlightState::from_u8(state as u8) {
        Some(FlightState::Landed) => pose::LANDED,
        Some(FlightState::TakingOff) => pose::TAKING_OFF,
        Some(FlightState::Flying) => pose::FLYING,
        Some(FlightState::Landing) => pose::LANDING,
        Some(FlightState::Destroyed) | None => pose::OTHER,
    })
}

/// Default to the public flight state. Only the pilot can replace it with
/// a predicted gear position, including a genuine zero when fully stowed.
fn follow_gear(x: &mut [f64], row: &[f64], bodies: &super::collision::Bodies) {
    x[e::GEAR] = f64::NAN;
    x[e::GEAR_FOLLOW] = 1.;
    x[e::GEAR_GENERATION] = row[r::GENERATION];
    x[e::FLIGHT_STATE] = gear_state(row[r::STATE]);
    if x[e::FLIGHT_STATE] == f64::from(bfe_presentation::layout::vehicle_flight_state::TAKING_OFF) {
        let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
        x[e::BODY] = bodies.hull(key).map_or(-1., |(kernel, _)| f64::from(kernel));
        x[e::GROUND_FROM..e::GROUND_FROM + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
    }
}

fn seat_aim(row: &[f64], mount: &[f64], seat_no: usize) -> [f64; 2] {
    // Sampled mount history uses radians. Before the first sample for a
    // seat, the vehicle row still carries the signed snapshot codes.
    if mount[mo::VALID] != 0. && seat_no < (mount[mo::SEAT_COUNT] as usize).min(16) {
        let at = mo::SEAT_ANGLES + seat_no * 2;
        [mount[at], mount[at + 1]]
    } else if seat_no < (row[r::SEAT_COUNT] as usize).min(16) {
        let at = r::SEAT_ANGLES + seat_no * 2;
        [lean_angle(row[at]), lean_angle(row[at + 1])]
    } else {
        [0.; 2]
    }
}
/// An empty gun's recorded aim on the hull as it is drawn. Its record is older than the
/// hull the player drives ahead of the server: left there, the gun would swing on every turn.
/// Both poses are yaw, tilt and roll.
fn empty_aim(aim: [f64; 2], recorded: [f64; 3], drawn: [f64; 3]) -> [f64; 2] {
    let frame = |[yaw, tilt, roll]: [f64; 3]| {
        let mut q = Quaternion::default();
        q.set_from_euler(&three::Euler::new(-tilt, yaw, roll, three::EulerOrder::YXZ));
        q
    };
    let mut turn = frame(drawn);
    turn.multiply(frame(recorded).invert());
    bfe_sim::vehicles::hull::turned_aim(aim, &turn)
}

/// Every clip keeps its own frame count: the samples lie one track after another.
fn load_clip(owner: &mut Vehicles, c: &bfe_content::clips::Clip, root_motion: bool) -> u32 {
    owner.load_clip(c.frames_f64() as usize, c.fps, root_motion, c.tracks.iter().map(|n| *n as i32).collect(), c.data().to_vec())
}

fn array<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

const WALKER_CAMERA_KEYS: &[&str] = &[
    "EyePointOffset",
    "TrackCenter",
    "TrackOffset",
    "TiltValue",
    "FirstPersonFOV",
    "ThirdPersonFOV",
    "ForceMode",
    "AimTension",
    "MoveTension",
    "MoveTensionX",
    "MoveTensionY",
    "MoveTensionZ",
];

fn walker_camera_key(key: &str) -> Option<&'static str> {
    WALKER_CAMERA_KEYS
        .iter()
        .copied()
        .find(|name| key.eq_ignore_ascii_case(name) || key.eq_ignore_ascii_case(&bfe_content::odf::fnv(name)))
}

/// Overlay 2005 walker `WALKERSECTION` camera keys onto the client's camera-construction JSON
/// without changing the shared simulation seat records.
fn overlay_swbf2_walker_cameras(pairs: &[(String, String)], class_json: &mut Value) {
    let Some(seats) = class_json.get_mut("seats").and_then(Value::as_array_mut) else { return };
    if seats.len() < 2 {
        return;
    }
    let mut section: usize = 0;
    let mut turrets: usize = 0;
    let mut seen_walker = false;
    let mut per_seat: Vec<Vec<(&'static str, String)>> = vec![Vec::new(); seats.len()];
    for (key, value) in pairs {
        if key.eq_ignore_ascii_case("WalkerSection") {
            seen_walker = true;
            if value.eq_ignore_ascii_case("BODY") {
                section = 0;
            } else {
                turrets += 1;
                section = turrets;
            }
            continue;
        }
        if section >= per_seat.len() {
            continue;
        }
        if let Some(canonical) = walker_camera_key(key) {
            per_seat[section].push((canonical, value.clone()));
        }
    }
    if !seen_walker || turrets == 0 {
        return;
    }
    for (idx, keys) in per_seat.into_iter().enumerate() {
        let Some(settings) = seats[idx].get_mut("settings").and_then(Value::as_object_mut) else { continue };
        settings.retain(|k, _| walker_camera_key(k).is_none());
        for (name, val) in keys {
            settings.insert(name.to_string(), Value::String(val));
        }
    }
}

fn swbf2_unit_pairs(content: &BattleContent, class_name: &str) -> Option<Vec<(String, String)>> {
    if content.family != bfe_family::GameFamily::Swbf2 {
        return None;
    }
    let unit = content.content.battle.sides.iter().find_map(|side| {
        side.units
            .as_object()?
            .entries()
            .find(|(name, _)| name.eq_ignore_ascii_case(class_name))
            .map(|(_, def)| def)
    })?;
    Some(bfe_content::map::read_property_pairs(unit.get("properties")))
}
/// The rig bones a vehicle's clips move.
fn animated_bones(clips: Option<&bfe_content::clips::Clips>) -> Vec<usize> {
    clips.map_or(vec![], |c| {
        c.list.iter().flat_map(|c| c.tracks.iter().copied()).filter(|i| *i >= 0.).map(|i| i as usize).collect()
    })
}
/// A vehicle class's cold rig records: its nodes, batches' bones, seats and their cameras.
pub(super) fn rig_records(
    t: &bfe_content::content::VehicleTemplate, class: &bfe_content::defs::VehicleClassDef, class_json: Value,
) -> Result<Value, String> {
    let motion = bfe_sim::vehicles::build::ground_motion(&class.record, t.clips.as_ref());
    let (lo, hi) = bfe_sim::vehicles::build::local_bounds(&t.shape.positions, &t.shape.indices);
    let row = json!({"class":class_json,"rig":authored_json(&t.rig),"muzzleTips":t.muzzle_tips,"animated":animated_bones(t.clips_of(&class.record).as_ref()),
        "hasClips":t.clips.is_some(),"turnRate":motion.turn_rate,"wheelRadii":t.wheel_radii,"bounds":[lo[0],lo[1],lo[2],hi[0],hi[1],hi[2]]});
    let bytes = bfe_pose::rig::construction::vehicle(&serde_json::to_vec(&integers(row)).map_err(|e| e.to_string())?)?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// A 2005 map supplies the animated hull, while the side supplies the
/// mesh and the bind skeleton its joint indices refer to.
pub(super) fn hull_batches(
    t: &bfe_content::content::VehicleTemplate, rigs: &[bfe_content::content::CraftRig],
) -> Result<(String, Vec<Value>), String> {
    let source = t.rig.get("drawModel").and_then(bfe_content::Value::as_str).unwrap_or(&t.name);
    let (model, drawn, bind) = bfe_content::content::CraftRig::drawn_parts(source, &t.parts, rigs);
    let parts: Vec<_> = drawn.iter().map(|p| {
        let mut part = authored_json(&p.record);
        part["data"] = json!(p.data);
        part["index"] = json!(p.index);
        part
    }).collect();
    let recipe = integers(json!({
        "rig": authored_json(&t.rig), "bindBones": bind.map(authored_json), "parts": parts, "separate": []
    }));
    let bytes = bfe_pose::rig::construction::batches(&serde_json::to_vec(&recipe).map_err(|e| e.to_string())?)?;
    Ok((model, serde_json::from_slice(&bytes).map_err(|e| e.to_string())?))
}

// Authored JSON uses floating numbers, whereas rig indices are integral. The
// numerical builder's resource boundary accepts their exact integer spelling.
pub(super) fn integers(v: Value) -> Value {
    match v {
        Value::Number(n) => {
            n.as_f64().filter(|v| v.fract() == 0. && v.abs() < i64::MAX as f64).map_or(Value::Number(n.clone()), |v| json!(v as i64))
        }
        Value::Array(a) => Value::Array(a.into_iter().map(integers).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, integers(v))).collect()),
        v => v,
    }
}
struct Rider {
    clip: Option<String>,
    anim: Option<String>,
    nine: bool,
    protected: bool,
}

impl Rider {
    fn new(row: &Value) -> Self {
        Self {
            clip: row["clip"].as_str().map(str::to_string),
            anim: row["anim"].as_str().map(str::to_string),
            nine: row["ninePose"].as_bool().unwrap_or(false),
            // Both games' IsPilotExposed reaches the hull rig as shootable.
            protected: row["shootable"].as_bool() == Some(false),
        }
    }
}

/// Crew behind the canopy disappear with their own exterior hull. An open
/// gunner on the same vehicle still belongs in the world the pilot sees.
#[derive(Default)]
pub(crate) struct Cockpit<'a> {
    hull: (u32, u32),
    riders: &'a [Rider],
}

impl Cockpit<'_> {
    pub(crate) fn hides(&self, mount: Option<(u32, u32, usize)>) -> bool {
        mount.is_some_and(|(id, generation, seat)| {
            self.hull == (id, generation) && self.riders.get(seat).is_some_and(|r| r.protected)
        })
    }
}

/// The rig's full node ids include the root, static bone and muzzle markers.
/// Recoil only names a subset of these nodes, and can omit whole weapons.
struct SeatGun {
    /// `(fire_node, source_aimer, kick_index)` per muzzle of this weapon.
    muzzles: Vec<(usize, Option<usize>, Option<usize>)>,
    fallback: Option<usize>,
    aimers: Vec<Option<GunAimer>>,
    channel: usize,
    weapon_id: usize,
}
struct GunAimer {
    direction_node: usize,
    fire_outside: bool,
}
impl SeatGun {
    fn from_rig(
        weapon: &Value,
        source: Option<&bfe_content::Value>,
        settings: Option<&bfe_content::Value>,
        nodes: &[Value],
        kicks: &[Option<usize>],
        channel: usize,
        weapon_id: usize,
    ) -> Self {
        let muzzles = weapon["muzzles"].as_array().into_iter().flatten().enumerate()
            .filter_map(|(i, m)| Some((
                m["fireNode"].as_u64()? as usize,
                m["sourceAimer"].as_u64().map(|id| id as usize),
                kicks.get(i).copied().flatten(),
            )))
            .collect();
        // Match firing_birth's bone table and fallback order. A muzzle
        // marker can be offset from the bone that supplies its direction.
        let named = |name: &str| nodes.iter().rposition(|n| n["name"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(name)));
        let first = source.and_then(|w| w.get("aimers")).and_then(|list| list.at(0));
        let fallback_name = first.and_then(|a| a.get("FirePointName")).and_then(bfe_content::Value::as_str).filter(|v| !v.is_empty())
            .or_else(|| first.and_then(|a| a.get("node")).and_then(bfe_content::Value::as_str).filter(|v| !v.is_empty()))
            .or_else(|| source.and_then(|w| w.get("def")?.get("FirePointName")).and_then(bfe_content::Value::as_str).filter(|v| !v.is_empty()));
        let fallback = match fallback_name {
            Some(name) => named(name),
            None => weapon["aimers"][0]["bone"].as_u64().or_else(|| weapon["fire"].as_u64()).map(|id| id as usize),
        };
        let aimers = weapon["aimers"].as_array().into_iter().flatten().enumerate().map(|(i, aimer)| {
            let bone = aimer["bone"].as_u64()? as usize;
            let authored = source.and_then(|w| w.get("aimers")).and_then(|list| list.at(i));
            let outside = authored.and_then(|a| a.get("FireOutsideLimits")).filter(|v| !v.is_null())
                .or_else(|| settings.and_then(|s| s.get("FireOutsideLimits")));
            let outside = bfe_content::js::parse_float_value(outside);
            let direction_node = authored.and_then(|a| a.get("FirePointName")).and_then(bfe_content::Value::as_str)
                .filter(|name| !name.is_empty())
                .and_then(named)
                .unwrap_or(bone);
            Some(GunAimer { direction_node, fire_outside: outside.is_finite() && outside != 0. })
        }).collect();
        Self { muzzles, fallback, aimers, channel, weapon_id }
    }
    fn has_kicks(&self) -> bool {
        self.muzzles.iter().any(|m| m.2.is_some())
    }
    fn aimer(&self, barrel: usize) -> Option<(usize, &GunAimer)> {
        let index = match barrel.checked_rem(self.muzzles.len()) {
            Some(i) => self.muzzles[i].1?,
            None => 0,
        };
        Some((index, self.aimers.get(index)?.as_ref()?))
    }
    fn point(&self, barrel: usize, turret: Option<usize>, bounds: [f64; 6], nodes: &[f64]) -> Option<[f64; 3]> {
        let node = barrel.checked_rem(self.muzzles.len()).map(|i| self.muzzles[i].0).or(self.fallback).or(turret);
        if let Some(node) = node {
            let at = node * n::STRIDE + n::WORLD + 12;
            return nodes.get(at..at + 3)?.try_into().ok();
        }
        // Hull.fire_nose, in the current root frame, for markerless rigs.
        let mut root = Matrix4::default();
        root.elements.copy_from_slice(nodes.get(n::WORLD..n::WORLD + 16)?);
        let mut nose = three::Vector3::new((bounds[0] + bounds[3]) * 0.5, (bounds[1] + bounds[4]) * 0.5 + 0.5, bounds[5]);
        nose.apply_matrix4(&root);
        Some([nose.x, nose.y, nose.z])
    }
}

fn seat_forward(flying: bool, seat: usize, frame: [f64; 4], [yaw, pitch]: [f64; 2]) -> [f64; 3] {
    if flying && seat == 0 {
        // The flight controller owns the nose. Seat yaw can be stale and
        // the displayed mesh can carry an extra bank.
        let [x, y, z, w] = frame;
        let mut nose = three::Vector3::new(0., 0., 1.);
        nose.apply_quaternion(&three::Quaternion::new(x, y, z, w)).normalize();
        [nose.x, nose.y, nose.z]
    } else {
        [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()]
    }
}

/// Seat aim origin delegating directly to the simulation's shared `seat_aim_origin`.
#[allow(clippy::too_many_arguments)]
fn seat_aim_origin(
    view: &super::seat_view::View, seat: usize, flying: bool, first_person: bool,
    position: Vector3, hull_q: Quaternion, flight: Option<Quaternion>,
    [aim_yaw, pitch]: [f64; 2], dir: Vector3,
) -> Vector3 {
    use bfe_presentation::layout::camera_frame as cf;
    let mut camera = [0.; cf::STRIDE];
    view.seat(&mut camera);
    let vector = |at: usize| Vector3::new(camera[at], camera[at + 1], camera[at + 2]);
    bfe_sim::vehicles::pose::seat_aim_origin(&bfe_sim::vehicles::pose::SeatAimOrigin {
        seat,
        flying,
        first_person,
        has_turret: view.turret,
        position,
        drawn_q: hull_q,
        flight_q: flight.unwrap_or(hull_q),
        aim_yaw,
        pitch,
        dir,
        eye: vector(cf::SEAT_EYE),
        center: vector(cf::SEAT_CENTER),
        offset: vector(cf::SEAT_OFFSET),
        tilt: camera[cf::SEAT_TILT],
        pivot: vector(cf::SEAT_PIVOT),
        up: vector(cf::SEAT_UP),
    })
}

/// A settled gun points exactly at the sight hit. A moving gun follows
/// its barrel, and a split gun can converge inside its seat's pitch arc
/// measured in the turret parent's local frame (matching `Hull::split_gun_converges`).
fn aimed_round(
    origin: Vector3, sight: Vector3, target: Vector3, pose: bfe_presentation::vehicles::PosedAimer,
    fire_outside: bool, barrel: Vector3,
) -> Option<[f64; 3]> {
    if !pose.in_limits && !fire_outside { return None; }
    let facing = v3(pose.facing);
    let mut shot = target;
    shot.sub(&origin);
    let split = pose.posed && pose.split_pitch.is_some_and(|limits| {
        let [qx, qy, qz, qw] = pose.split_parent_q;
        let parent_q = Quaternion::new(qx, qy, qz, qw);
        sight.dot(&facing) > (std::f64::consts::PI / 180.).cos()
            && shot.dot(&facing) > 0.
            && bfe_sim::vehicles::pose::split_gun_elevation_in_limits(&parent_q, &shot, limits)
    });
    if pose.on_target || split {
        if shot.length_sq() <= 1e-8 { return None; }
        return Some(arr(shot.normalize()));
    }
    Some(if pose.posed { arr(&barrel) } else { pose.facing })
}

// Vehicle constructor output is immutable and shared by its live slots.
// Rest nodes, inverse binds and seat views belong to this resource, while
// identity, pose clocks and skin output belong to an admitted replica.
// Separating them avoids both object construction and class lookup on draw.
struct Model {
    class_hash: u32,
    belts: Vec<(usize, treads::Rates)>,
    // Each seat's turret node (its sounds' place) and top turn rate, rad/s.
    turret_seats: Vec<(Option<usize>, f64)>,
    guns: Vec<Vec<SeatGun>>,
    kick_count: usize,
    weapon_count: usize,
    rows: Vec<[f64; draw::REC_STRIDE]>,
    culled: Vec<PosedBounds>,
    inverses: Vec<Matrix4>,
    walk_length: f64,
    views: Vec<super::seat_view::View>,
    bounds: [f64; 6],
    contact: Option<(std::rc::Rc<[f32]>, Box<[u32]>)>,
    flying: bool,
    keep_guns: bool,
    walking: bool,
    bike: bool,
    max_speed: f64,
    camera_blend: f64,
    seats: usize,
    tow_node: Option<usize>,
    has_tow: bool,
    rider: Vec<Rider>,
    hover: f64,
    death_span: f64,
    // Its thrust, damage and death effects (VehicleEffects).
    fx: Option<super::hull_effects::ClassFx>,
    // A walker's feet: its foot detector's content, its
    // StompEffect group and each foot's bone.
    feet: Option<(Value, Option<usize>, Vec<usize>)>,
    // The body bone whose travel moves the cockpit: a walker's, but not an AT-AT's or AT-TE's.
    walker_body: Option<usize>,
}
/// A replicated mounted shot waiting for the playout clock to reach its tick.
#[derive(Clone, Copy)]
struct PendingKick {
    seat: usize,
    weapon_id: usize,
    channel: usize,
    position: Option<[f64; 3]>,
    at: f64,
}
const PENDING_KICKS: usize = 32;

struct Slot {
    rig: usize,
    model: usize,
    identity: Option<(u32, u32)>,
    active: bool,
    skin: Vec<f32>,
    dying: bool,
    velocity: [f64; 3],
    flight_frame: [f64; 4],
    health: f64,
    boosting: bool,
    // Each recoiling barrel's latest kick time (s, NaN for none), replicated
    // shots queued ahead of the playout clock, fallback barrel counters per
    // weapon, and whether this life has been posed at least once.
    kicks: Vec<f64>,
    pending_kicks: Vec<PendingKick>,
    next_barrels: Vec<usize>,
    posed: bool,
    // Its body among the foot detectors (first foot), and this frame's walk
    // phase and blend as drawn.
    feet: Option<usize>,
    foot_generation: u32,
    travel: treads::Travel,
    walk: [f64; 2],
    cable: Option<tethers::Cable>,
}
impl Slot {
    fn bind(&mut self, identity: (u32, u32)) {
        self.identity = Some(identity);
        self.travel = Default::default();
        self.dying = false;
        self.kicks.fill(f64::NAN);
        self.pending_kicks.clear();
        self.next_barrels.fill(0);
        self.posed = false;
        // Network generations are per identity. A different hull can take
        // this same rig with the same generation, even within one frame.
        self.foot_generation = self.foot_generation.wrapping_add(1);
    }

    fn foot_motion(&self, row: &mut [f64]) {
        use bfe_presentation::layout::foot_input as fi;
        row[fi::PRESENT] = (self.identity.is_some() && !self.dying) as u8 as f64;
        row[fi::GENERATION] = self.foot_generation as f64;
        row[fi::PHASE] = self.walk[0];
        row[fi::BLEND] = self.walk[1];
    }
}
pub struct Hulls {
    pub owner: Box<Vehicles>,
    pub hidden: Option<usize>,
    mounts: Box<bfe_presentation::network::mounts::Phase>,
    preview: Box<bfe_presentation::network::preview::Phase>,
    /// The aim of the player's own vehicle seat as this frame shows it (the minimap's heading).
    pub seat_yaw: Option<f64>,
    epoch: f64,
    models: Vec<Model>,
    classes: Vec<Option<usize>>,
    slots: Vec<Slot>,
    bound: Index,
    pub visible: usize,
    pub refused: u64,
    /// BFE_AI_TRACE: world vehicles against bound and linked hulls every 10 s.
    census: bool,
    census_tick: u64,
    collision: Collision,
    world: u32,
    // Each hull's life as its effects see it, by identity, kept while its
    // record lasts, then until its delayed wreck dust has risen. The model
    // remains known after a tombstone releases the hull's network rig.
    bodies: Vec<((u32, u32), super::hull_effects::Body, bool, usize)>,
    // Every walker slot's feet, where each comes down this frame.
    feet: bfe_presentation::feet::Feet,
    /// Each turret seat as drawn this frame, for its sounds (VehicleSounds.
    /// updateTurrets): unit, a stable id, manned, aim yaw and pitch, top turn
    /// rate, and where it is.
    pub sound_turrets: Vec<((u32, u32), usize, bool, f64, f64, f64, [f64; 3])>,
    mounted_feedback: super::mounted_feedback::MountedFeedback,
    water: Option<bfe_sim::units::water::WaterState>,
}
impl Hulls {
    pub async fn new(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], collision: Collision, world: u32) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let defs = content.defs()?;
        let mut owner = Box::new(Vehicles::new());
        let mut models = Vec::new();
        let mut descriptors = Vec::new();
        let mut classes = vec![None; defs.registry.classes.len() + 1];
        let effect_names = content.effects.iter().find(|(n, _)| n == "battle").map(|(_, e)| e.handles.clone()).unwrap_or_default();
        let effect = |name: &str| effect_names.iter().find(|(n, _)| n == name).map(|(_, id)| *id);
        // new Vehicle and RigBatches use the same cold numerical builders
        // as the client. Their records preserve authored bone and muzzle order.
        // Native admission creates GPU resources from those completed records;
        // it does not rebuild an independent vehicle rig or animator.
        let mut budget = crate::loading_work::Budget::new();
        for class in &defs.vehicles {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let (Some(id), Some(template)) = (class.registry_id, class.template) else {
                continue;
            };
            let t = &content.content.vehicle_templates[template];
            let clips = t.clips_of(&class.record);
            let bone_count = bfe_content::derived::rig_bones(&t.rig).len();
            let motion = bfe_sim::vehicles::build::ground_motion(&class.record, t.clips.as_ref());
            let (lo, hi) = bfe_sim::vehicles::build::local_bounds(&t.shape.positions, &t.shape.indices);
            let mut class_json = authored_json(&class.record);
            let pairs = swbf2_unit_pairs(content, defs.names.text(class.name)).unwrap_or_default();
            overlay_swbf2_walker_cameras(&pairs, &mut class_json);
            let wheels = treads::sections(&pairs);
            let records = rig_records(t, class, class_json)?;
            let nodes = records["nodes"].as_array().ok_or("invalid vehicle node records")?;
            let bones:Vec<_>=nodes[1..1+bone_count].iter().map(|node|{let p=node["pose"].as_array().unwrap();json!({"parent":node["parent"].as_i64().unwrap_or(-1)-1,"position":&p[..3],"quaternion":&p[3..7],"scale":&p[7..10],"bind":[p[3],p[4],p[5],p[6],p[0],p[1],p[2]]})}).collect();
            let (drawn_model, batches) = hull_batches(t, &content.craft_rigs)?;
            // Skeleton inverse binds are captured before placement. The pose
            // owner later publishes world matrices; multiplying these same
            // inverses before the final f32 write preserves the client's skin
            // rounding and the distinction between the static and root bones.
            let inverses: Vec<[f64; 16]> = array(&records["inverses"])?;
            let mut placements = Placements { parts: vec![], deferred: 0 };
            for b in &batches {
                placements.parts.push(Part {
                    instance: 0,
                    attachment: None,
                    model: drawn_model.clone(),
                    source: array(&b["part"])?,
                    colours: None,
                    geometry_key: format!("{}/{}", drawn_model, b["part"]),
                    matrix: Matrix4::default().elements,
                    positions: array(&b["positions"])?,
                    normals: array(&b["normals"])?,
                    uv: array(&b["uv"])?,
                    index: array(&b["indices"])?,
                    joints: array(&b["joints"])?,
                    weights: array(&b["weights"])?,
                    bones: vec![0.; inverses.len() * 16],
                    bind_inverse: Matrix4::default().elements,
                    center: array(&b["center"])?,
                    radius: array(&b["radius"])?,
                });
            }
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            // Admission skips missing meshes and otherwise keeps part order.
            let mut belts = Vec::new();
            let mut programs = Vec::new();
            if !wheels.is_empty() {
                let released = crate::static_scene::keeps_released(content, &placements, shadow_cascades).is_some();
                let meshes = placements.parts.iter().filter_map(|p| content.placed_mesh(&p.model, p.source));
                for (i, mesh) in meshes.enumerate() {
                    if let Some((rates, key)) = treads::bind(&mesh.material, &wheels, shadow_cascades, released) {
                        belts.push((i, rates));
                        programs.push(bridge.add_owned_program(&key)?);
                    }
                }
            }
            let mut admission = crate::static_scene::moving_props(bridge, content, textures, placements, shadow_cascades)?;
            for (&(i, _), program) in belts.iter().zip(programs) {
                admission.records[i][draw::REC_PROGRAM] = program as f64;
            }
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            let base = class.record.get("base").and_then(bfe_content::Value::as_str).unwrap_or("hover");
            let flying = base == "flyer";
            let walking = base == "walker" || base == "commandwalker";
            let animal = class
                .record
                .get("settings")
                .and_then(|s| s.get("HealthType"))
                .and_then(bfe_content::Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("animal"));
            let mut seats = Vec::new();
            let mut rider = Vec::new();
            let mut kick_cursor = 0usize;
            let mut seat_kicks = Vec::new();
            for s in records["seats"].as_array().ok_or("invalid vehicle seats")? {
                let v = &s["view"];
                let mut weapons = Vec::new();
                let mut muzzles = Vec::new();
                let mut weapon_kicks = Vec::new();
                for w in s["weapons"].as_array().unwrap() {
                    let mut a = w["aimers"].as_array().unwrap().clone();
                    for a in &mut a {
                        a["bone"] = json!(a["bone"].as_i64().unwrap_or(0) - 1);
                        a["yaw"] = json!(0);
                        a["pitch"] = json!(0);
                    }
                    weapons.push(a);
                    let mut mk = Vec::new();
                    for m in w["muzzles"].as_array().unwrap() {
                        let kick = kicking_barrel(w, m, bone_count, content.family == bfe_family::GameFamily::Swbf2).map(|m| {
                            muzzles.push(m);
                            kick_cursor += 1;
                            kick_cursor - 1
                        });
                        mk.push(kick);
                    }
                    weapon_kicks.push(mk);
                }
                seat_kicks.push(weapon_kicks);
                rider.push(Rider::new(&v["rider"]));
                seats.push(json!({"turret":v["turret"].as_i64().unwrap_or(0)-1,"up":v["up"],"yawFactor":v["yawFactor"],"pitchFactor":v["pitchFactor"],"weapons":weapons,"muzzles":muzzles,"rider":{"node":v["rider"]["node"].as_i64().unwrap_or(-1),"turnRate":v["turnRate"],"pitchLimits":v["pitchLimits"],"yawLimits":v["yawLimits"],"wrap":v["wrapYaw"]}}));
            }
            let mut rest: Vec<_> = nodes[1 + bone_count..]
                .iter()
                .map(|node| {
                    let p = node["pose"].as_array().unwrap();
                    json!({"parent":node["parent"],"position":&p[..3],"quaternion":&p[3..7],"scale":&p[7..10],"skinned":false})
                })
                .collect();
            for _ in &admission.records {
                rest.push(json!({"parent":0,"position":[0,0,0],"quaternion":[0,0,0,1],"scale":[1,1,1],"skinned":true}));
            }
            let wheels: Vec<_> =
                records["wheels"].as_array().unwrap().iter().map(|w| json!([w["bone"].as_i64().unwrap_or(0) - 1, w["axis"]])).collect();
            let mut descriptor = json!({"bones":&bones,"yxz":!flying,"hasPose":t.clips.is_some()&&!flying,"poseRoot":records["poseRoot"].as_i64().unwrap_or(-1),"flying":flying,"creature":walking&&animal,"gearRoot":nodes[1..1+bone_count].iter().position(|b|b["name"].as_str().is_some_and(|s|s.eq_ignore_ascii_case("dummyroot"))).map_or(-1,|n|n as i64),"flight":null,"legs":null,"seats":seats,"wheels":wheels,"nodes":rest,"deathSpan":0,"sourceHeight":hi[1]-lo[1],"sourceAnimal":animal});
            if flying {
                let config = bfe_sim::flight::Config::for_family(&class.record, content.content.battle.family);
                descriptor["flight"] = json!({"takeoffTime":config.takeoff_time,"landingTime":config.landing_time,"takeoffHeight":config.takeoff_height,"landedHeight":config.landed_height,"gearFoot":t.gear_foot});
            }
            if let Some(legs) = bfe_sim::vehicles::pose::leg_pairs(&class.record) {
                let descendants = legs
                    .names
                    .iter()
                    .map(|names| {
                        let roots = names
                            .iter()
                            .filter_map(|name| {
                                nodes[1..1 + bone_count]
                                    .iter()
                                    .position(|b| b["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                            })
                            .map(|i| i + 1)
                            .collect::<Vec<_>>();
                        (1..=bone_count)
                            .filter(|index| {
                                let mut parent = *index as i64;
                                while parent > 0 {
                                    if roots.contains(&(parent as usize)) {
                                        return true;
                                    }
                                    parent = nodes[parent as usize]["parent"].as_i64().unwrap_or(-1);
                                }
                                false
                            })
                            .map(|i| i - 1)
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                descriptor["legs"] = json!({"rayLength":legs.ray_length,"at":legs.at,"bones":descendants});
            }
            descriptor["deathSpan"] = json!(class
                .record
                .get("fx")
                .and_then(|fx| fx.get("dying"))
                .and_then(|d| d.get("span"))
                .and_then(bfe_content::Value::as_f64)
                .unwrap_or(0.));
            // Clip admission retains authored role names and handles. The pose
            // owner alone samples walk, lifted feet, death and landing gear.
            for (name, key) in [
                ("idle", "idle"),
                ("walk_leftfoot_rightfoot", "left"),
                ("walk_rightfoot_leftfoot", "right"),
                ("leftfoot_up", "liftLeft"),
                ("rightfoot_up", "liftRight"),
                ("death01", "death"),
                ("takeoff", "takeoff"),
            ] {
                descriptor[key] = if let Some(c) = clips.as_ref().and_then(|c| c.get(name)) {
                    let handle = load_clip(&mut owner, c, c.root_motion);
                    json!({"handle":handle,"duration":c.duration})
                } else {
                    Value::Null
                };
            }
            if base == "hover" && content.family == bfe_family::GameFamily::Swbf2 {
                if let Some(c) = bfe_content::vehicle_swbf2::hover_fins(&content.content.battle, defs.names.text(class.name), &t.rig) {
                    let handle = load_clip(&mut owner, &c, false);
                    descriptor["fins"] = json!({"handle":handle, "forward":motion.speed, "reverse":motion.reverse_speed,
                        "strafe":motion.strafe_speed, "turn":motion.turn_rate});
                }
            }
            let hover = if walking {
                if animal {
                    0.
                } else {
                    0.08
                }
            } else {
                bfe_content::odf::num(class.record.get("settings").and_then(|s| s.get("SetAltitude")), 0.5)
            };
            classes[id as usize] = Some(models.len());
            let walk_length =
                descriptor["left"]["duration"].as_f64().unwrap_or(0.) + descriptor["right"]["duration"].as_f64().unwrap_or(0.);
            let death_span = descriptor["deathSpan"].as_f64().unwrap_or(0.);
            let mut fx = super::hull_effects::ClassFx::parse(
                id as usize,
                &class.record,
                nodes.iter().map(|n| n["name"].as_str().unwrap_or("").to_string()).collect(),
                effect,
            );
            let body = nodes[1..1 + bone_count].iter()
                .position(|n| n["name"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("bone_root")));
            if let Some((node, inverse)) = body.and_then(|bone| inverses.get(bone).map(|inverse| (bone + 1, *inverse))) {
                if let Some(fx) = fx.as_mut() { fx.body_carrier(node, Matrix4 { elements: inverse }); }
            }
            let guns: Vec<Vec<SeatGun>> = records["seats"].as_array().unwrap().iter().enumerate().map(|(i, s)| {
                let seat = class.seats.get(i);
                let settings = seat.and_then(|s| s.record.get("settings"));
                s["weapons"].as_array().unwrap().iter().enumerate()
                    .map(|(j, w)| {
                        let source = seat.and_then(|s| s.weapons.get(j));
                        let channel = source
                            .and_then(|w| w.get("def").and_then(|d| d.get("channel")).or_else(|| w.get("channel")))
                            .and_then(bfe_content::Value::as_f64)
                            .map_or(j, |c| c as usize);
                        let weapon_id = seat
                            .and_then(|s| s.weapon_ids.get(j).copied().flatten())
                            .map_or(0, usize::from);
                        let kicks = seat_kicks.get(i).and_then(|sw| sw.get(j)).map_or(&[][..], Vec::as_slice);
                        SeatGun::from_rig(w, source, settings, &nodes[..=bone_count], kicks, channel, weapon_id)
                    })
                    .collect()
            }).collect();
            let weapon_count = guns.iter().map(Vec::len).sum();
            descriptors.push(descriptor);
            models.push(Model {
                belts,
                class_hash: audio_control::swbf2::zero_hash(defs.names.text(class.name)),
                guns,
                kick_count: kick_cursor,
                weapon_count,
                turret_seats: records["seats"].as_array().unwrap().iter()
                    .map(|s| (s["view"]["turret"].as_u64().map(|n| n as usize), s["view"]["turnRate"].as_f64().unwrap_or(2.)))
                    .collect(),
                views: records["seats"].as_array().unwrap().iter().map(|s| super::seat_view::View::new(&s["view"])).collect(),
                tow_node: records["seats"][1]["view"]["turret"].as_u64()
                    .or_else(|| records["seats"].as_array().unwrap().iter().find_map(|s| s["view"]["turret"].as_u64()))
                    .map(|n| n as usize),
                has_tow: class.seats.iter().any(|s| s.weapons.iter().any(|w|
                    w.get("def").and_then(|d| d.get("ordnance")).and_then(|o| o.get("base"))
                        .and_then(bfe_content::Value::as_str) == Some("towcable"))),
                bounds: [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]],
                contact: (!(walking && animal)).then(|| (t.shape.positions.clone(), t.shape.indices.clone().into_boxed_slice())),
                flying,
                walking,
                keep_guns: !flying && content.family == bfe_family::GameFamily::Swbf2,
                bike: defs.names.text(class.name).contains("speederbike"),
                max_speed: motion.speed,
                camera_blend: if flying && content.family == bfe_family::GameFamily::Swbf2 {
                    bfe_sim::flight::config::Tuning::of(bfe_sim::flight::config::flight_class(defs.names.text(class.name))).camera_blend_time
                } else {
                    0.
                },
                rows: admission.records.into_iter().map(|mut row| { row[bfe_render::instances::REC_RECEIVE_SHADOW] = 1.; row }).collect(),
                culled: admission.bounds,
                inverses: inverses.into_iter().map(|elements| Matrix4 { elements }).collect(),
                walk_length,
                seats: seats.len(),
                rider,
                hover,
                death_span,
                feet: walker_feet(&class.record, &records, &bones, clips.as_ref(), walk_length, &effect),
                fx,
                walker_body: body.filter(|_| content.family == bfe_family::GameFamily::Swbf1 && base == "walker").map(|bone| bone + 1),
            });
        }
        // The fixed hull pool is shared by class, with a minimum reservation
        // per admitted template. Excess identities remain network state and
        // are counted, rather than growing trees in a displayed frame.
        let mut slots = Vec::new();
        let mut feet = bfe_presentation::feet::Feet::default();
        let tow_program = if models.iter().any(|m| m.has_tow) {
            Some(bridge.add_owned_program("utility/line-plain-solid")?)
        } else { None };
        for (model, m) in models.iter().enumerate() {
            for _ in 0..(POOL / models.len().max(1)).max(1) {
                if crate::loading_work::checkpoint().await {
                    bridge.r.core.state.reset();
                }
                let rig = owner.add_rig(array(&descriptors[model])?);
                let foot = match &m.feet {
                    Some((content, _, _)) => Some(feet.add(array(content)?)),
                    None => None,
                };
                slots.push(Slot {
                    rig,
                    model,
                    identity: None,
                    active: false,
                    skin: vec![0.; m.inverses.len() * 16],
                    dying: false,
                    velocity: [0.; 3],
                    flight_frame: [0., 0., 0., 1.],
                    health: 0.,
                    boosting: false,
                    kicks: vec![f64::NAN; m.kick_count],
                    pending_kicks: Vec::with_capacity(PENDING_KICKS),
                    next_barrels: vec![0; m.weapon_count],
                    posed: false,
                    feet: foot,
                    foot_generation: 0, travel: Default::default(),
                    walk: [0.; 2],
                    cable: if m.has_tow {
                        Some(tethers::Cable::new(bridge, tow_program.unwrap())?)
                    } else { None },
                });
            }
        }
        Ok(Self {
            owner,
            hidden: None,
            mounts: Box::new(Default::default()),
            preview: Box::new(Default::default()),
            seat_yaw: None,
            epoch: 0.,
            models,
            classes,
            slots,
            bound: Index::new(POOL.max(128)),
            visible: 0,
            refused: 0,
            census: std::env::var_os("BFE_AI_TRACE").is_some(),
            census_tick: u64::MAX,
            collision,
            world,
            bodies: Vec::with_capacity(POOL),
            feet,
            sound_turrets: Vec::with_capacity(POOL),
            mounted_feedback: Default::default(),
            water: super::water::new(content),
        })
        .inspect(|hulls: &Self| {
            if std::env::var_os("BFE_BENCH").is_some() {
                eprintln!("bench: cable resources={}", hulls.slots.iter().filter(|s| s.cable.is_some()).count());
            }
            if crate::app::bench::fx().is_some() {
                eprintln!("fx-hulls classes={} with-effects={}", hulls.models.len(), hulls.models.iter().filter(|m| m.fx.is_some()).count());
            }
        })
    }
    // CameraPhase accepts raw seat configuration and the pose just published
    // by Vehicles. Camera obstruction, easing, enclosure and field of view
    // remain in that owner. A seat lookup must match both id and generation;
    // resource slot reuse cannot keep another occupant's eye frame.
    pub(crate) fn cockpit_class(&self, id: u32, generation: u32) -> Option<u32> {
        let slot = &self.slots[*self.bound.get(&(id, generation))?];
        Some(self.models[slot.model].class_hash)
    }

    /// The seat whose view needs a cockpit model. A pilot over a ground map looks
    /// straight out from the craft's eye without one, as in Space.
    pub(crate) fn overlaid_seat(&self, key: (u32, u32), seat: usize) -> Option<(u32, usize)> {
        let model = &self.models[self.slots[*self.bound.get(&key)?].model];
        (seat != 0 || !model.flying).then_some((model.class_hash, seat))
    }

    pub fn camera(&self, id: f64, generation: f64, seat: usize, x: &mut [f64]) -> Option<usize> {
        use bfe_presentation::layout::camera_frame as f;
        let slot = *self.bound.get(&(id as u32, generation as u32))?;
        let slot = &self.slots[slot];
        let m = &self.models[slot.model];
        let view = m.views.get(seat)?;
        let at = self.owner.slot_output(slot.rig, 0);
        let output = &self.owner.stream_out[at..];
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        let matrix = &nodes[n::WORLD..n::WORLD + 16];
        let q = &output[o::QUATERNION..o::QUATERNION + 4];
        let quaternion = three::Quaternion::new(q[0], q[1], q[2], q[3]);
        let angles = camera_angles(&quaternion, m.flying);
        x[f::VEHICLE_ACTIVE] = 1.;
        x[f::VEHICLE_ID] = id;
        x[f::VEHICLE_FLYING] = m.flying as u8 as f64;
        x[f::VEHICLE_WALKING] = m.walking as u8 as f64;
        x[f::VEHICLE_BIKE] = m.bike as u8 as f64;
        x[f::VEHICLE_SEAT] = seat as f64;
        x[f::VEHICLE_HULL..f::VEHICLE_HULL + 16].copy_from_slice(matrix);
        x[f::VEHICLE_POSITION..f::VEHICLE_POSITION + 3].copy_from_slice(&matrix[12..15]);
        x[f::SEAT_POSITION..f::SEAT_POSITION + 3].copy_from_slice(&matrix[12..15]);
        x[f::VEHICLE_DRAWN..f::VEHICLE_DRAWN + 4].copy_from_slice(q);
        // Flight cameras follow the controller frame; the drawn hull may
        // include a cosmetic bank that belongs only to its cockpit view.
        x[f::VEHICLE_FLIGHT_FRAME..f::VEHICLE_FLIGHT_FRAME + 4].copy_from_slice(&slot.flight_frame);
        x[f::VEHICLE_VELOCITY..f::VEHICLE_VELOCITY + 3].copy_from_slice(&slot.velocity);
        x[f::VEHICLE_AGE] = output[o::AGE];
        x[f::VEHICLE_BOOSTING] = slot.boosting as u8 as f64;
        x[f::VEHICLE_BLEND_DURATION] = m.camera_blend;
        x[f::VEHICLE_YAW] = angles.y;
        x[f::VEHICLE_TILT] = -angles.x;
        x[f::VEHICLE_ROLL] = angles.z;
        x[f::VEHICLE_HUMAN] = 1.;
        x[f::VEHICLE_MAX_SPEED] = m.max_speed;
        x[f::VEHICLE_HEALTH] = slot.health;
        x[f::VEHICLE_BOUNDS..f::VEHICLE_BOUNDS + 6].copy_from_slice(&m.bounds);
        for k in 0..3 {
            x[f::VEHICLE_CENTER + k] = (m.bounds[k] + m.bounds[k + 3]) * 0.5;
            x[f::VEHICLE_SIZE + k] = m.bounds[k + 3] - m.bounds[k];
        }
        let at = self.owner.slot_seats(slot.rig, 0) + seat * bfe_presentation::layout::vehicle_seat_input::STRIDE;
        x[f::SEAT_YAW] = self.owner.stream_in[at + bfe_presentation::layout::vehicle_seat_input::AIM_YAW];
        x[f::SEAT_PITCH] = self.owner.stream_in[at + bfe_presentation::layout::vehicle_seat_input::PITCH];
        view.seat(x);
        let vector = |at: usize| Vector3::new(x[at], x[at + 1], x[at + 2]);
        x[f::VEHICLE_EYE_HULL] = bfe_sim::vehicles::pose::eye_on_hull(
            seat, view.turret, &vector(f::SEAT_EYE), &vector(f::SEAT_PIVOT),
        ) as u8 as f64;
        Some(slot.rig)
    }
    /// Both ends of the ray belong to the same frame, including loose look
    /// since the last command and smoothing applied to the pilot's hull.
    pub fn gun_pose(&self, gun: super::replay::MountedGun) -> Option<([f64; 3], [f64; 3])> {
        let slot = &self.slots[*self.bound.get(&gun.identity)?];
        if !slot.active || gun.kind != k::VEHICLE {
            return None;
        }
        let model = &self.models[slot.model];
        let weapon = model.guns.get(gun.seat)?.get(gun.slot)?;
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        let turret = model.turret_seats.get(gun.seat)?.0;
        let muzzle = gun.barrel.checked_rem(weapon.muzzles.len()).map(|i| weapon.muzzles[i].0);
        let origin = match muzzle.and_then(|node| self.owner.unkicked(slot.rig, node)) {
            Some(origin) => origin,
            None => weapon.point(gun.barrel, turret, model.bounds, nodes)?,
        };
        let at = self.owner.slot_seats(slot.rig, 0) + gun.seat * seat::STRIDE;
        let input = self.owner.stream_in.get(at..at + seat::STRIDE)?;
        let forward = seat_forward(model.flying, gun.seat, slot.flight_frame, [input[seat::AIM_YAW], input[seat::PITCH]]);
        let Some((index, aimer)) = weapon.aimer(gun.barrel) else {
            if input[seat::TARGET] != 0. {
                let target = v3(input[seat::TARGET_POINT..seat::TARGET_POINT + 3].try_into().ok()?);
                let mut shot = target;
                shot.sub(&v3(origin));
                if shot.dot(&v3(forward)) > 0. && shot.length_sq() > 1e-8 {
                    return Some((origin, arr(shot.normalize())));
                }
            }
            return Some((origin, forward));
        };
        if input[seat::TARGET] == 0. { return None; }
        let pose = self.owner.posed_aimer(slot.rig, 0, gun.seat, gun.slot, index)?;
        let target = v3(input[seat::TARGET_POINT..seat::TARGET_POINT + 3].try_into().ok()?);
        let at = aimer.direction_node * n::STRIDE + n::WORLD;
        let mut world = Matrix4::default();
        world.elements.copy_from_slice(nodes.get(at..at + 16)?);
        let mut barrel = Vector3::new(0., 0., 1.);
        barrel.transform_direction(&world);
        let aim = aimed_round(v3(origin), v3(forward), target, pose, aimer.fire_outside, barrel)?;
        Some((origin, aim))
    }
    /// Current world-space firing direction of a vehicle seat weapon barrel,
    /// working for remote and bot seats that carry no local sight target.
    pub fn barrel_direction(&self, identity: (u32, u32), seat: usize, slot_idx: usize) -> Option<[f64; 3]> {
        let slot = &self.slots[*self.bound.get(&identity)?];
        if !slot.active {
            return None;
        }
        let model = &self.models[slot.model];
        let weapon = model.guns.get(seat)?.get(slot_idx)?;
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        if let Some((_, aimer)) = weapon.aimer(0) {
            let at = aimer.direction_node * n::STRIDE + n::WORLD;
            let mut world = Matrix4::default();
            world.elements.copy_from_slice(nodes.get(at..at + 16)?);
            let mut barrel = Vector3::new(0., 0., 1.);
            barrel.transform_direction(&world);
            if barrel.length_sq() > 1e-8 {
                return Some(arr(barrel.normalize()));
            }
        }
        let at = self.owner.slot_seats(slot.rig, 0) + seat * seat::STRIDE;
        let input = self.owner.stream_in.get(at..at + seat::STRIDE)?;
        Some(seat_forward(model.flying, seat, slot.flight_frame, [input[seat::AIM_YAW], input[seat::PITCH]]))
    }
    pub fn seat_force_mode(&self, id: f64, generation: f64, seat: usize) -> u8 {
        let Some(&slot) = self.bound.get(&(id as u32, generation as u32)) else { return 0; };
        self.models[self.slots[slot].model].views.get(seat).map_or(0, |v| v.force_mode)
    }
    pub fn rider(&self, rig: usize, seat: usize) -> Option<(&str, &str, bool)> {
        let slot = self.slots.iter().find(|s| s.rig == rig)?;
        let rider = self.models[slot.model].rider.get(seat)?;
        Some((rider.clip.as_deref().unwrap_or(""), rider.anim.as_deref().unwrap_or(""), rider.nine))
    }
    pub(crate) fn cockpit(&self) -> Cockpit<'_> {
        let Some(rig) = self.hidden else { return Cockpit::default() };
        let Some(slot) = self.slots.iter().find(|s| s.active && s.rig == rig) else { return Cockpit::default() };
        let Some(hull) = slot.identity else { return Cockpit::default() };
        Cockpit { hull, riders: &self.models[slot.model].rider }
    }
    /// Whether a hull in the records is drawn this frame, and flies.
    pub fn flies(&self, key: (u32, u32)) -> Option<bool> {
        let slot = &self.slots[*self.bound.get(&key)?];
        slot.active.then_some(self.models[slot.model].flying)
    }
    pub(super) fn touches(&self, key: (u32, u32), point: [f64; 3], reach: f64) -> bool {
        let Some(slot) = self.bound.get(&key).map(|&id| &self.slots[id]) else { return false };
        let model = &self.models[slot.model];
        let Some((positions, indices)) = &model.contact else { return false };
        if !slot.active || (0..3).any(|a| point[a] < model.bounds[a] - reach || point[a] > model.bounds[a + 3] + reach) {
            return false;
        }
        touches_triangles(positions, indices, point, reach)
    }
    /// Where a walker's body bone stands on its hull as this frame draws it.
    pub(crate) fn walker_body(&self, rig: usize) -> Option<super::seat_cockpit::Body> {
        let slot = self.slots.iter().find(|slot| slot.rig == rig)?;
        let node = self.models[slot.model].walker_body?;
        let nodes = self.owner.slot_nodes(rig, 0)?;
        let mut hull = Matrix4::default();
        hull.elements.copy_from_slice(&nodes[n::WORLD..n::WORLD + 16]);
        hull.invert();
        let at = node * n::STRIDE + n::WORLD + 12;
        let mut body = Vector3::new(nodes[at], nodes[at + 1], nodes[at + 2]);
        body.apply_matrix4(&hull);
        Some(super::seat_cockpit::Body { walker: slot.identity?, at: [body.x, body.y, body.z], blend: slot.walk[1] })
    }
    /// A hull's frame as this frame draws it (its root: the player's own
    /// predicted hull, a hover's bob and lean).
    pub fn drawn(&self, key: (u32, u32)) -> Option<Matrix4> {
        let slot = &self.slots[*self.bound.get(&key)?];
        if !slot.active {
            return None;
        }
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        let mut frame = Matrix4::default();
        frame.elements.copy_from_slice(&nodes[n::WORLD..n::WORLD + 16]);
        Some(frame)
    }
    pub fn rig(&self, id: f64, generation: f64) -> Option<usize> {
        self.bound.get(&(id as u32, generation as u32)).map(|i| self.slots[*i].rig)
    }
    pub fn aim_point(&self, key: (u32, u32)) -> Option<[f64; 3]> {
        let slot = &self.slots[*self.bound.get(&key)?];
        if !slot.active || slot.health <= 0. || slot.dying { return None; }
        let b = self.models[slot.model].bounds;
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        let mut matrix = Matrix4::default();
        matrix.elements.copy_from_slice(&nodes[n::WORLD..n::WORLD + 16]);
        let mut center = three::Vector3::new((b[0] + b[3]) / 2., (b[1] + b[4]) / 2., (b[2] + b[5]) / 2.);
        center.apply_matrix4(&matrix);
        Some([center.x, center.y, center.z])
    }
    pub fn seat_angles(&self, key: (u32, u32)) -> Option<Value> {
        let slot = &self.slots[*self.bound.get(&key)?];
        let start = self.owner.slot_seats(slot.rig, 0);
        let seats: Vec<_> = (0..self.models[slot.model].seats).map(|i| {
            let x = &self.owner.stream_in[start + i * seat::STRIDE..];
            [x[seat::AIM_YAW], x[seat::PITCH], x[seat::HELD]]
        }).collect();
        let aimers: Vec<_> = self.owner.aimer_angles(slot.rig).collect();
        let nodes = self.owner.slot_nodes(slot.rig, 0)?;
        Some(json!({"seats": seats, "aimers": aimers, "world": &nodes[n::WORLD..n::WORLD + 16]}))
    }
    pub(super) fn frame(
        &mut self,
        receiver: &Receiver,
        tick: f64,
        dt: f64,
        prediction: &super::hull_replay::Fleet,
        fx: &mut super::hull_effects::HullEffects,
        sight: &super::replicas::MountedSight<'_>,
    ) {
        let history = sight.input;
        use bfe_presentation::network_layout::{net_mount_frame as mf, net_mount_input as mi};
        if self.epoch != receiver.epoch {
            self.mounts.reset();
            self.bodies.clear();
            self.mounted_feedback = Default::default();
            for slot in &mut self.slots {
                slot.kicks.fill(f64::NAN);
                slot.pending_kicks.clear();
                slot.next_barrels.fill(0);
                slot.posed = false;
                slot.foot_generation = slot.foot_generation.wrapping_add(1);
                slot.travel = Default::default();
                if let Some(cable) = &mut slot.cable { cable.state = None; }
            }
            self.epoch = receiver.epoch;
        }
        // Mount records have their own short history. Position snapshots can
        // arrive without new seat aim, and seat changes can arrive without a
        // new hull position. Sampling both at the same playout tick retains
        // the client's presentMounts behavior through packet loss and pause.
        for field in receiver.publications.iter() {
            if field.row[r::KIND] == k::MOUNT as f64 {
                self.mounts.ingest(&field.row);
            }
        }
        let own_mount = bfe_sim::prediction::corrections::own_mounted(&receiver.checkpoint[..receiver.checkpoint_length]).ok().flatten();
        let mut mounts = 0;
        for row in receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64 && r[r::STATE] != 4.) {
            let Some(model) = self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() else {
                continue;
            };
            if mounts == self.mounts.input.len() / mi::STRIDE {
                self.refused += 1;
                break;
            }
            let x = &mut self.mounts.input[mounts * mi::STRIDE..][..mi::STRIDE];
            x.fill(0.);
            x[mi::ID] = row[r::ID];
            x[mi::GENERATION] = row[r::GENERATION];
            x[mi::ALIVE] = 1.;
            x[mi::SEAT_COUNT] = self.models[model].seats as f64;
            x[mi::WALK_LENGTH] = self.models[model].walk_length;
            mounts += 1;
        }
        self.mounts.frame[mf::COUNT] = mounts as f64;
        self.mounts.present(tick);
        for s in &mut self.slots {
            s.active = false;
        }
        for row in receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64 && r[r::STATE] != 4.) {
            let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
            if let Some(&i) = self.bound.get(&key) {
                if self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() == Some(self.slots[i].model) {
                    self.slots[i].active = true;
                }
            }
        }
        // Mark all surviving qualified identities before claiming any free
        // resource. Packet order is not lifetime order: an early birth cannot
        // steal a rig whose unchanged current owner occurs later in this frame.
        // Retired network links release their Session timeline leases here.
        for (i, s) in self.slots.iter_mut().enumerate() {
            if !s.active {
                if let Some(key) = s.identity.take() {
                    if self.bound.get(&key) == Some(&i) {
                        self.bound.remove(&key);
                    }
                    self.owner.unbind_rig(s.rig);
                }
            }
        }
        if self.census && (tick as u64) % 600 == 0 && tick as u64 != self.census_tick {
            self.census_tick = tick as u64;
            let world = receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64 && r[r::STATE] != 4.).count();
            let unmapped = receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64 && r[r::STATE] != 4.)
                .filter(|r| self.classes.get(r[r::CLASS_ID] as usize).copied().flatten().is_none()).count();
            let bound = self.slots.iter().filter(|s| s.active && s.identity.is_some()).count();
            let unlinked = self.slots.iter().filter(|s| s.active && s.identity.is_some() && !self.owner.network.live(s.rig)).count();
            eprintln!("vehicles census t={}s world={world} bound={bound} unmapped={unmapped} unlinked={unlinked} refused={}", tick as u64 / 60, self.refused);
        }
        self.visible = 0;
        self.seat_yaw = None;
        let blank_mount = [0.; mo::STRIDE];
        let mut mount_index = 0;
        let mut aiming = None;
        for row in receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64 && r[r::STATE] != 4.) {
            let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let Some(model) = self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() else {
                continue;
            };
            // Mount output is paired with every valid admitted class, even
            // when its GPU rig pool is exhausted. Advancing this cursor only
            // for drawn objects would feed a later hull another hull's aim.
            // Exhaustion skips drawing and leaves receive and input running.
            let mount_at = mount_index;
            mount_index += 1;
            let slot = if let Some(&i) = self.bound.get(&key) {
                i
            } else {
                let Some(i) = self.slots.iter().position(|s| s.model == model && s.identity.is_none()) else {
                    self.refused += 1;
                    continue;
                };
                self.slots[i].bind(key);
                self.bound.insert(key, i);
                i
            };
            // As for soldiers (replicas.rs): a link retired on its birth frame,
            // while the timeline still showed the previous life, would leave a
            // respawned hull deferred, never placed, for its whole life.
            self.owner.network.keep(self.slots[slot].rig, key.0 as f64, key.1 as f64, 1., &receiver.network);
            let s = &mut self.slots[slot];
            s.active = true;
            let m = &self.models[s.model];
            let mount = self.mounts.output.get(mount_at * mo::STRIDE..(mount_at + 1) * mo::STRIDE).unwrap_or(&blank_mount);
            let input = self.owner.slot_input(s.rig, 0);
            let output = self.owner.slot_output(s.rig, 0);
            let x = &mut self.owner.input[f::STRIDE + self.visible * e::STRIDE..][..e::STRIDE];
            x.fill(0.);
            x[e::RIG] = s.rig as f64;
            x[e::MODE] = if row[r::STATE] == 6. { mode::DYING } else { mode::ALIVE } as f64;
            s.dying = row[r::STATE] == 6.;
            // Dying records carry the authoritative milliseconds left in power.
            x[e::DYING] = if s.dying { row[r::POWER] / 1000. } else { 0. };
            x[e::ALPHA] = 1.;
            x[e::DT] = dt;
            x[e::FRAME_DT] = dt;
            x[e::LOCAL_PRESENT] = 0.;
            x[e::POSITION..e::POSITION + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            x[e::QUATERNION..e::QUATERNION + 4].copy_from_slice(&row[r::QUATERNION..r::QUATERNION + 4]);
            x[e::YAW] = hull_heading(row);
            // The record carries its lean as the wire's angle codes (its mount record, when this
            // client has one, gives them in radians): a hull with no mount sample yet, such as one
            // parked since before the player joined, is drawn at its decoded lean, never at the codes.
            x[e::TILT] = lean_angle(row[r::TILT]);
            x[e::ROLL] = lean_angle(row[r::MOUNT_ROLL]);
            if mount[mo::VALID] != 0. {
                x[e::TILT] = mount[mo::TILT];
                x[e::ROLL] = mount[mo::ROLL];
            }
            x[e::VELOCITY..e::VELOCITY + 3].copy_from_slice(&row[r::VELOCITY..r::VELOCITY + 3]);
            x[e::SPEED] = row[r::VELOCITY..r::VELOCITY + 3].iter().map(|n| n * n).sum::<f64>().sqrt();
            x[e::SOURCE_YAW_RATE] = row[r::LEAN];
            x[e::WALK_PHASE] = row[r::WALK_PHASE] / 1000.;
            x[e::WALK_BLEND] = row[r::WALK_BLEND] / 255.;
            if mount[mo::VALID] != 0. {
                x[e::WALK_PHASE] = mount[mo::WALK_PHASE];
                x[e::WALK_BLEND] = mount[mo::WALK_BLEND];
            }
            x[e::HOVER] = m.hover;
            x[e::AGE] = tick / 60.;
            x[e::NOW] = tick / 60.;
            x[e::BODY] = -1.;
            if m.flying {
                follow_gear(x, row, &prediction.bodies);
            }
            x[e::INPUT] = input as f64;
            x[e::OUTPUT] = output as f64;
            s.health = row[r::HEALTH];
            s.boosting = false;
            let mut poses = None;
            // Only the currently piloted qualified hull may use the private
            // continuation. All other hulls borrow Session's delayed sample.
            // The local result carries the solver's gait and gear as facts;
            // Vehicles still owns pose, springs, seats and node publication.
            if prediction.identity == Some((row[r::ID], row[r::GENERATION])) {
                if let Some(p) = &prediction.state {
                    x[e::LOCAL_PRESENT] = 1.;
                    // Vehicle.present draws the solver's last two tick states
                    // at the input clock's fraction, including its walk cycle.
                    x[e::ALPHA] = prediction.alpha;
                    let from = |then: Option<f64>, now: f64| {
                        let then = then.unwrap_or(now);
                        then + bfe_sim::vehicles::hull::angle(now - then) * prediction.alpha
                    };
                    poses = Some(([x[e::YAW], x[e::TILT], x[e::ROLL]],
                        [from(p.tick_from_yaw, p.yaw), from(p.tick_from_tilt, p.tilt), from(p.tick_from_roll, p.roll)]));
                    let offset = prediction.offset();
                    let shifted = |v: [f64; 3]| [v[0] + offset[0], v[1] + offset[1], v[2] + offset[2]];
                    x[e::TICK_FROM..e::TICK_FROM + 3].copy_from_slice(&shifted(p.tick_from.unwrap_or(p.position)));
                    x[e::TICK_QUATERNION..e::TICK_QUATERNION + 4].copy_from_slice(&p.flight_tick_q.unwrap_or(p.quaternion));
                    x[e::TICK_YAW] = p.tick_from_yaw.unwrap_or(p.yaw);
                    x[e::TICK_TILT] = p.tick_from_tilt.unwrap_or(p.tilt);
                    x[e::TICK_ROLL] = p.tick_from_roll.unwrap_or(p.roll);
                    x[e::POSITION..e::POSITION + 3].copy_from_slice(&shifted(p.position));
                    x[e::QUATERNION..e::QUATERNION + 4].copy_from_slice(&p.quaternion);
                    x[e::VELOCITY..e::VELOCITY + 3].copy_from_slice(&p.velocity);
                    x[e::YAW] = p.yaw;
                    x[e::TILT] = p.tilt;
                    x[e::ROLL] = p.roll;
                    x[e::DYING] = p.dying;
                    s.health = p.health;
                    s.boosting = p.boosting.unwrap_or(false);
                    if let Some(gear) = p.gear {
                        x[e::GEAR] = gear;
                        x[e::GEAR_FOLLOW] = 0.;
                    }
                    x[e::WALK_PHASE] = prediction.walk[0];
                    x[e::WALK_BLEND] = prediction.walk[1];
                    x[e::WALK_FROM_PHASE] = prediction.walk[2];
                    x[e::WALK_FROM_BLEND] = prediction.walk[3];
                }
            }
            // Retain the same presented motion facts for VehicleCamera.
            // The camera must not infer velocity from its own eased pose.
            s.velocity.copy_from_slice(&x[e::VELOCITY..e::VELOCITY + 3]);
            if !m.belts.is_empty() && !s.dying {
                s.travel.advance(s.velocity, x[e::YAW], x[e::TILT], dt);
            }
            s.flight_frame.copy_from_slice(&x[e::QUATERNION..e::QUATERNION + 4]);
            let start = self.owner.slot_seats(s.rig, 0);
            let held = receiver.vehicle_seats(key.0, key.1);
            for seat_no in 0..m.seats {
                let x = &mut self.owner.stream_in[start + seat_no * seat::STRIDE..][..seat::STRIDE];
                x.fill(0.);
                x[seat::HELD] = ((held >> seat_no) & 1) as f64;
                x[seat::POSE] = f64::from(x[seat::HELD] != 0. || m.keep_guns && m.guns.get(seat_no).is_some_and(|g| !g.is_empty()));
                let mut aim = seat_aim(row, mount, seat_no);
                if let Some((recorded, drawn)) = poses.filter(|_| m.keep_guns && x[seat::HELD] == 0.) {
                    aim = empty_aim(aim, recorded, drawn);
                }
                [x[seat::AIM_YAW], x[seat::PITCH]] = aim;
            }
            if prediction.identity == Some((row[r::ID], row[r::GENERATION])) && m.seats > 0 {
                let aim = match m.views.first() {
                    Some(view) => prediction.shown_aim(view, history, &mut self.preview),
                    None => prediction.aim,
                };
                self.seat_yaw = Some(aim[0]);
                let x = &mut self.owner.stream_in[start..][..seat::STRIDE];
                x[seat::AIM_YAW] = aim[0];
                x[seat::PITCH] = aim[1];
            }
            // Passenger look belongs to its current qualified lease. The
            // pilot's lean and every other seat remain on the sampled clock.
            if let Some(mount) = own_mount.as_ref().filter(|p| p.mode == 2 && p.id == key.0 && p.generation == key.1) {
                let seat_no = mount.index as usize;
                if let Some(view) = m.views.get(seat_no) {
                    use bfe_presentation::network_layout::{net_preview_frame as p, net_preview_output as po};
                    let a = &mut self.preview.frame;
                    a.fill(0.);
                    a[p::ENABLED] = 1.;
                    a[p::PREDICTED] = 1.;
                    a[p::SCALE] = 1.;
                    a[p::ZOOM] = 1.;
                    a[p::VEHICLE_ACTIVE] = 1.;
                    a[p::SEAT_INDEX] = seat_no as f64;
                    a[p::HULL_YAW] = hull_heading(row);
                    a[p::SEAT_YAW] = mount.values[0];
                    a[p::SEAT_PITCH] = mount.values[1];
                    a[p::HAS_LOOK_YAW] = (mount.flags & 1 != 0) as u8 as f64;
                    a[p::HAS_LOOK_PITCH] = (mount.flags & 2 != 0) as u8 as f64;
                    a[p::LOOK_YAW] = mount.values[2];
                    a[p::LOOK_PITCH] = mount.values[2 + usize::from(mount.flags & 1 != 0)];
                    view.preview(a, false);
                    history.preview(&mut self.preview);
                    self.preview.present();
                    let at = start + seat_no * seat::STRIDE;
                    self.owner.stream_in[at + seat::AIM_YAW] = self.preview.output[po::VEHICLE_YAW];
                    self.owner.stream_in[at + seat::PITCH] = self.preview.output[po::VEHICLE_PITCH];
                    self.seat_yaw = Some(self.preview.output[po::VEHICLE_YAW]);
                }
            }
            if let Some((id, generation, seat)) = receiver.own.mount {
                if receiver.own.mount_kind == k::VEHICLE && key == (id, generation) && seat < m.seats && !s.dying {
                    // Always pose the local seat, including the frame the
                    // player boards. Its first round needs a current target
                    // and the actual limits of the posed barrel.
                    self.owner.input[f::STRIDE + self.visible * e::STRIDE + e::DEFERRED] = 0.;
                    aiming = Some((slot, seat));
                }
            }
            self.visible += 1;
        }
        self.receive_shots(receiver);
        self.apply_kicks(tick / 60.);
        self.owner.input[f::VERSION] = VERSION as f64;
        self.owner.input[f::ENTRIES] = self.visible as f64;
        // Vehicles.place publishes the complete collision request batch.
        // The native map query owner answers it once, then Vehicles.pose
        // finishes all admitted rigs. No object invokes a numerical bridge
        // while its skin or attached model is being submitted to the renderer.
        self.owner.place();
        // The placement phase has sampled this hull and its flight frame.
        // Supply the target before the rig turns its aimers, even between
        // shots, so their speed limits are applied continuously.
        if let Some((slot, seat_no)) = aiming {
            let slot = &self.slots[slot];
            let model = &self.models[slot.model];
            let output = self.owner.slot_output(slot.rig, 0);
            let out = &self.owner.stream_out[output..];
            let position = v3(std::array::from_fn(|i| out[o::VISUAL + i]));
            let hull_q = Quaternion::new(out[o::QUATERNION], out[o::QUATERNION + 1], out[o::QUATERNION + 2], out[o::QUATERNION + 3]);
            let frame = std::array::from_fn(|i| out[o::FRAME + i]);
            let flight = model.flying.then(|| Quaternion::new(frame[0], frame[1], frame[2], frame[3]));
            let at = self.owner.slot_seats(slot.rig, 0) + seat_no * seat::STRIDE;
            let input = &mut self.owner.stream_in[at..at + seat::STRIDE];
            let aim = [input[seat::AIM_YAW], input[seat::PITCH]];
            let dir = v3(seat_forward(model.flying, seat_no, frame, aim));
            let origin = seat_aim_origin(
                &model.views[seat_no], seat_no, model.flying, sight.first_person,
                position, hull_q, flight, aim, dir,
            );
            let point = sight.point(origin, dir);
            input[seat::POSE] = 1.;
            input[seat::HELD] = 1.;
            input[seat::TARGET] = 1.;
            input[seat::TARGET_POINT..seat::TARGET_POINT + 3].copy_from_slice(&arr(&point));
        }
        let count = self.owner.header[h::RAYS] as usize;
        self.collision.borrow_mut().cast_rows(self.world, &mut self.owner.rays[..count * ray::STRIDE]);
        self.owner.pose();
        // Skeleton.update writes f32 skin matrices after the native pose. The
        // immutable inverse binds were captured before placing this hull.
        for slot_idx in 0..self.slots.len() {
            if !self.slots[slot_idx].active {
                continue;
            }
            // Prediction and pose interpolation can replace the input gait.
            // Feet must follow the phase actually sampled into these bones.
            let rig = self.slots[slot_idx].rig;
            let model = self.slots[slot_idx].model;
            let output = self.owner.slot_output(rig, 0);
            self.slots[slot_idx].walk = [
                self.owner.stream_out[output + o::SHOWN_PHASE],
                self.owner.stream_out[output + o::SHOWN_BLEND],
            ];
            if self.models[model].flying {
                self.slots[slot_idx].flight_frame.copy_from_slice(&self.owner.stream_out[output + o::FRAME..output + o::FRAME + 4]);
            }
            if self.update_skin(slot_idx) {
                self.slots[slot_idx].posed = true;
            }
        }
        self.effects(receiver, dt, fx);
        self.turret_seats();
        self.stomp(dt, fx);
    }

    fn update_skin(&mut self, slot_idx: usize) -> bool {
        let s = &mut self.slots[slot_idx];
        let m = &self.models[s.model];
        // Walkers publish leg-side values before aimers and nodes. The
        // pose owner supplies the node block instead of host offset math.
        let Some(nodes) = self.owner.slot_nodes(s.rig, 0) else {
            return false;
        };
        for (i, inverse) in m.inverses.iter().enumerate() {
            let node = if i + 1 < m.inverses.len() { i + 1 } else { m.inverses.len() };
            let at = node * n::STRIDE + n::WORLD;
            let mut world = Matrix4::default();
            world.elements.copy_from_slice(&nodes[at..at + 16]);
            let mut skin = Matrix4::default();
            skin.multiply_matrices(&world, inverse);
            for (k, v) in skin.elements.iter().enumerate() {
                s.skin[i * 16 + k] = *v as f32;
            }
        }
        true
    }

    fn receive_shots(&mut self, receiver: &Receiver) {
        for field in receiver.publications.iter() {
            let Some(event) = super::mounted_feedback::MountedShot::read(field) else {
                continue;
            };
            let own = event.owner_id as f64 == receiver.own.id
                && event.owner_generation as f64 == receiver.own.generation;
            if own && self.mounted_feedback.claim(
                event.owner_generation,
                (event.mount_id, event.mount_generation, event.seat),
                event.weapon_id,
                event.channel,
                field.row[r::TICK],
            ) {
                continue;
            }
            let Some(&slot_idx) = self.bound.get(&(event.mount_id, event.mount_generation)) else {
                continue;
            };
            let slot = &mut self.slots[slot_idx];
            if !slot.active || slot.kicks.is_empty() {
                continue;
            }
            if slot.pending_kicks.len() == PENDING_KICKS {
                slot.pending_kicks.remove(0);
            }
            slot.pending_kicks.push(PendingKick {
                seat: event.seat,
                weapon_id: event.weapon_id,
                channel: event.channel,
                position: event.position,
                at: field.row[r::TICK] / 60.,
            });
        }
    }

    fn apply_kicks(&mut self, now: f64) {
        for slot in &mut self.slots {
            if !slot.active || slot.kicks.is_empty() {
                continue;
            }
            let model = &self.models[slot.model];
            let nodes = slot.posed.then(|| self.owner.slot_nodes(slot.rig, 0)).flatten();
            slot.pending_kicks.retain(|&pk| {
                if pk.at > now {
                    return true;
                }
                if let Some((w_idx, gun)) = match_seat_gun(&model.guns, pk.seat, pk.weapon_id, pk.channel)
                    .filter(|(_, gun)| gun.has_kicks())
                {
                    let flat = weapon_flat_index(&model.guns, pk.seat, w_idx);
                    let m_idx = pick_muzzle(gun, pk.position, nodes, &mut slot.next_barrels[flat]);
                    if let Some(kick_idx) = gun.muzzles[m_idx].2
                        .filter(|&kick_idx| slot.kicks[kick_idx].is_nan() || pk.at >= slot.kicks[kick_idx])
                    {
                        slot.kicks[kick_idx] = pk.at;
                    }
                }
                false
            });
            let start = self.owner.slot_kicks(slot.rig, 0);
            self.owner.stream_in[start..start + slot.kicks.len()].copy_from_slice(&slot.kicks);
        }
    }

    /// Record a locally predicted mounted shot so the player's own vehicle
    /// recoils immediately, and remember it to suppress the returning server copy.
    pub(super) fn kick_predicted(
        &mut self,
        gun: super::replay::MountedGun,
        own_generation: u32,
        weapon_id: usize,
        channel: usize,
        shot_tick: f64,
        shown_tick: f64,
    ) -> Option<usize> {
        if gun.kind != k::VEHICLE {
            return None;
        }
        let &slot_idx = self.bound.get(&gun.identity)?;
        let slot = &mut self.slots[slot_idx];
        if !slot.active || slot.kicks.is_empty() {
            return None;
        }
        let model = &self.models[slot.model];
        let seat_gun = model.guns.get(gun.seat)?.get(gun.slot)?;
        let m_idx = gun.barrel.checked_rem(seat_gun.muzzles.len())?;
        let kick_idx = seat_gun.muzzles[m_idx].2?;
        self.mounted_feedback.remember(
            own_generation,
            (gun.identity.0, gun.identity.1, gun.seat),
            weapon_id,
            channel,
            shot_tick,
        );
        let now = shown_tick / 60.;
        slot.kicks[kick_idx] = now;
        let flat = weapon_flat_index(&model.guns, gun.seat, gun.slot);
        slot.next_barrels[flat] = (m_idx + 1) % seat_gun.muzzles.len();
        let start = self.owner.slot_kicks(slot.rig, 0);
        self.owner.stream_in[start + kick_idx] = now;
        Some(slot_idx)
    }

    /// Re-pose barrel recoil and skin matrices for a slot kicked by local prediction.
    pub(super) fn refresh_recoil(&mut self, slot_idx: usize, shown_tick: f64) {
        let Some(slot) = self.slots.get(slot_idx) else { return };
        if !slot.active {
            return;
        }
        self.owner.recoil_slot(slot.rig, 0, shown_tick / 60.);
        self.update_skin(slot_idx);
    }
    // VehicleEffects.updateStomp: where a walker's foot comes down this
    // frame (by its walk cycle's phase as drawn), its StompEffect, level
    // with the walker's root and turned as the foot's primitive is.
    fn stomp(&mut self, dt: f64, fx: &mut super::hull_effects::HullEffects) {
        use bfe_presentation::layout::{foot_event as fe, foot_frame as ff, foot_input as fi};
        if self.feet.output.is_empty() {
            return;
        }
        self.feet.input[ff::DT] = dt;
        for s in &self.slots {
            let (Some(first), Some((_, _, bones))) = (s.feet, &self.models[s.model].feet) else {
                continue;
            };
            let nodes = if s.active { self.owner.slot_nodes(s.rig, 0) } else { None };
            for (k, bone) in bones.iter().enumerate() {
                let x = &mut self.feet.input[ff::STRIDE + (first + k) * fi::STRIDE..][..fi::STRIDE];
                let Some(nodes) = nodes else {
                    x[fi::PRESENT] = 0.;
                    continue;
                };
                s.foot_motion(x);
                x[fi::ROOT_Y] = nodes[n::WORLD + 13];
                let at = (bone + 1) * n::STRIDE + n::WORLD;
                x[fi::MATRIX..fi::MATRIX + 16].copy_from_slice(&nodes[at..at + 16]);
            }
        }
        self.feet.frame();
        for s in self.slots.iter().filter(|s| s.active) {
            let (Some(first), Some((_, group, bones))) = (s.feet, &self.models[s.model].feet) else {
                continue;
            };
            for k in 0..bones.len() {
                let out = &self.feet.output[(first + k) * fe::STRIDE..][..fe::STRIDE];
                if let Some(group) = group.filter(|_| out[fe::COUNT] > 0.) {
                    let turn = if out[fe::HAS_TURN] != 0. { std::array::from_fn(|i| out[fe::TURN + i]) } else { [0., 0., 0., 1.] };
                    fx.shot(group, std::array::from_fn(|i| out[fe::POSITION + i]), turn);
                }
            }
        }
    }
    /// Footfall facts from the displayed pose, including walkers without a
    /// dust effect. Audio keeps its own distance and playback gates.
    pub fn foot_sounds(&self, mut emit: impl FnMut((u32, u32), usize, usize, [f64; 3])) {
        use bfe_presentation::layout::foot_event as fe;
        for s in self.slots.iter().filter(|s| s.active && !s.dying) {
            let (Some(identity), Some(first), Some((_, _, bones))) =
                (s.identity, s.feet, &self.models[s.model].feet) else { continue; };
            for k in 0..bones.len() {
                let out = &self.feet.output[(first + k) * fe::STRIDE..][..fe::STRIDE];
                let point = [out[fe::POSITION], out[fe::HEIGHT], out[fe::POSITION + 2]];
                for (key, count) in [(k, out[fe::COUNT]), (6, out[fe::LIFTS])] {
                    if count > 0. { emit(identity, key, count as usize, point); }
                }
            }
        }
    }
    fn turret_seats(&mut self) {
        use bfe_presentation::layout::vehicle_seat_input as seat;
        self.sound_turrets.clear();
        for (index, s) in self.slots.iter().enumerate() {
            let (Some(unit), true, false) = (s.identity, s.active, s.dying) else { continue };
            let m = &self.models[s.model];
            let Some(nodes) = self.owner.slot_nodes(s.rig, 0) else { continue };
            let start = self.owner.slot_seats(s.rig, 0);
            for (k, &(turret, top)) in m.turret_seats.iter().enumerate().take(m.seats).skip(1) {
                let x = &self.owner.stream_in[start + k * seat::STRIDE..];
                let at = turret.map_or(n::WORLD, |node| node * n::STRIDE + n::WORLD);
                let point = [nodes[at + 12], nodes[at + 13], nodes[at + 14]];
                self.sound_turrets.push((unit, index * 8 + k.min(7), x[seat::HELD] != 0., x[seat::AIM_YAW], x[seat::PITCH], top, point));
            }
        }
    }
    // VehicleEffects.update: every hull with effects, drawn or a wreck
    // whose record remains, from the pose just published.
    fn effects(&mut self, receiver: &Receiver, dt: f64, fx: &mut super::hull_effects::HullEffects) {
        use super::hull_effects::Frame;
        for body in &mut self.bodies {
            body.2 = false;
        }
        for row in receiver.active().filter(|r| r[r::KIND] == k::VEHICLE as f64) {
            let Some(model) = self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() else {
                continue;
            };
            let Some(class) = self.models[model].fx.as_ref() else {
                continue;
            };
            let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let state = row[r::STATE];
            let slot = self.bound.get(&key).copied().filter(|&i| self.slots[i].active && state != 4.);
            let nodes = slot.and_then(|i| self.owner.slot_nodes(self.slots[i].rig, 0)).map(|nodes| (nodes, n::STRIDE, n::WORLD));
            let at = match self.bodies.iter().position(|(k, _, _, _)| *k == key) {
                Some(at) => at,
                None => {
                    if state == 4. {
                        // A wreck first seen already destroyed shows nothing.
                        continue;
                    }
                    self.bodies.push((key, Default::default(), false, model));
                    self.bodies.len() - 1
                }
            };
            let entry = &mut self.bodies[at];
            entry.2 = true;
            let (health, velocity, dying) = match slot {
                Some(i) => {
                    let s = &self.slots[i];
                    (s.health, s.velocity, if s.dying { (self.models[model].death_span - row[r::POWER] / 1000.).max(0.) } else { 0. })
                }
                None => (row[r::HEALTH], std::array::from_fn(|i| row[r::VELOCITY + i]), 0.),
            };
            let frame = Frame {
                key: (key.0 as u64) << 20 | (key.1 as u64 & 0xfffff),
                generation: key.1,
                state: if state == 4. { 2 } else if state == 6. { 1 } else { 0 },
                dying,
                health,
                thrusting: self.models[model].flying && (1. ..=3.).contains(&state),
                velocity,
                water: self.water.as_ref().filter(|w| w.over(row[r::POSITION], row[r::POSITION + 2])).map(|w| w.level()),
                nodes,
            };
            fx.hull(class, &mut entry.1, frame, dt);
        }
        // NetworkEntityGame.remove destroys a qualified hull on its tombstone.
        // Instant deaths have no final vehicle row: retain the last posed
        // nodes for the same destruction transition and its delayed dust.
        for (key, body, seen, model) in &mut self.bodies {
            if *seen { continue; }
            let retired = receiver.publications.iter().any(|field| {
                let row = &field.row;
                row[r::KIND] == k::TOMBSTONE as f64
                    && row[r::ID] == key.0 as f64 && row[r::GENERATION] == key.1 as f64
            });
            if !retired && !body.pending() { continue; }
            let Some(class) = self.models[*model].fx.as_ref() else { continue; };
            fx.hull(class, body, Frame {
                key: (key.0 as u64) << 20 | (key.1 as u64 & 0xfffff),
                generation: key.1, state: 2, dying: 0., health: 0.,
                thrusting: false, velocity: [0.; 3], nodes: None, water: None,
            }, dt);
        }
        self.bodies.retain(|b| b.2 || b.1.pending());
        self.receive_tethers(receiver);
    }
    // Shadow storage covers the largest admitted rig, including models that
    // have not appeared in a snapshot yet.
    pub fn max_bones(&self) -> usize {
        self.models.iter().map(|model| model.inverses.len()).max().unwrap_or(1)
    }
    pub fn record_budget(&self) -> usize {
        self.slots.iter().filter(|s| s.active && self.hidden != Some(s.rig)).map(|s| self.models[s.model].rows.len()).sum()
    }
    /// Instance records and bone matrices used by the hidden hull.
    pub fn hidden_shadow_budget(&self) -> (usize, usize) {
        self.slots
            .iter()
            .filter(|s| s.active && self.hidden == Some(s.rig))
            .fold((0, 0), |(records, bones), slot| {
                let model = &self.models[slot.model];
                let parts = model.rows.len();
                (records + parts, bones + parts * model.inverses.len())
            })
    }
    pub fn append(&self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
        self.append_visibility(bridge, records, bones, false)
    }
    pub fn append_hidden_shadow(
        &self,
        bridge: &mut Bridge,
        records: usize,
        bones: usize,
    ) -> (usize, usize) {
        self.append_visibility(bridge, records, bones, true)
    }
    fn append_visibility(
        &self,
        bridge: &mut Bridge,
        mut records: usize,
        mut bones: usize,
        hidden: bool,
    ) -> (usize, usize) {
        for s in &self.slots {
            if !s.active || (self.hidden == Some(s.rig)) != hidden {
                continue;
            }
            let m = &self.models[s.model];
            let Some(nodes) = self.owner.slot_nodes(s.rig, 0) else {
                continue;
            };
            let root = &nodes[n::WORLD..n::WORLD + 16];
            for (part, (template, culled)) in m.rows.iter().zip(&m.culled).enumerate() {
                let count = m.inverses.len();
                if records == draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(1);
                    continue;
                }
                if bones + count > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                    continue;
                }
                let mut row = *template;
                if let Some((_, rates)) = m.belts.iter().find(|(i, _)| *i == part) {
                    let time = bridge.r.core.input[bfe_render::cameras::layout::shader_frame::TIME];
                    s.travel.apply(*rates, time, &mut row);
                }
                let(id,generation)=s.identity.unwrap_or((0,0));row[draw::REC_MOTION_ID]=12884901888.+id as f64;row[draw::REC_MOTION_GENERATION]=generation as f64;row[draw::REC_MOTION_PART]=part as f64;
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(root);
                let mut inverse = Matrix4::default();
                inverse.elements.copy_from_slice(root);
                inverse.invert();
                row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
                culled.place(&s.skin, &mut row);
                row[draw::REC_BONES] = count as f64;
                row[draw::REC_BONE_AT] = bones as f64;
                bridge.r.core.bones[bones * 16..(bones + count) * 16].copy_from_slice(&s.skin);
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
                bones += count;
            }
        }
        (records, bones)
    }
}

/// A muzzle's barrel as the pose owner takes it, or None for one that has
/// none. Battlefront II can give a recoil without naming a barrel (the AT-AT's
/// chin guns): our records then name the aimer's own node, which the original
/// never kicks.
fn kicking_barrel(weapon: &Value, muzzle: &Value, bones: usize, swbf2: bool) -> Option<Value> {
    if muzzle["rest"].is_null() {
        return None;
    }
    let node = muzzle["barrel"].as_i64()?;
    let barrel = node.checked_sub(1).filter(|&b| usize::try_from(b).is_ok_and(|b| b < bones))?;
    let mut kicking = muzzle.clone();
    kicking["barrel"] = json!(barrel);
    let aimer = muzzle["sourceAimer"].as_u64().and_then(|a| weapon["aimers"].get(a as usize));
    if swbf2 && aimer.is_some_and(|a| a["bone"].as_i64() == Some(node)) {
        kicking["recoil"] = json!(0);
    }
    Some(kicking)
}

fn weapon_flat_index(guns: &[Vec<SeatGun>], seat: usize, weapon: usize) -> usize {
    guns[..seat].iter().map(Vec::len).sum::<usize>() + weapon
}

fn match_seat_gun(guns: &[Vec<SeatGun>], seat: usize, weapon_id: usize, channel: usize) -> Option<(usize, &SeatGun)> {
    let weapons = guns.get(seat)?;
    if weapon_id != 0 {
        if let Some(found) = weapons.iter().enumerate().find(|(_, g)| g.weapon_id == weapon_id && g.channel == channel) {
            return Some(found);
        }
        if let Some(found) = weapons.iter().enumerate().find(|(_, g)| g.weapon_id == weapon_id) {
            return Some(found);
        }
    }
    if let Some(found) = weapons.iter().enumerate().find(|(_, g)| g.channel == channel) {
        return Some(found);
    }
    (weapons.len() == 1).then(|| (0, &weapons[0]))
}

fn pick_muzzle(gun: &SeatGun, position: Option<[f64; 3]>, nodes: Option<&[f64]>, next_barrel: &mut usize) -> usize {
    let count = gun.muzzles.len();
    if count <= 1 {
        return 0;
    }
    if let (Some(pos), Some(nodes)) = (position, nodes) {
        let mut best = None;
        let mut best_sq = f64::INFINITY;
        for (i, &(fire_node, _, _)) in gun.muzzles.iter().enumerate() {
            let at = fire_node * n::STRIDE + n::WORLD + 12;
            let Some(m) = nodes.get(at..at + 3) else { continue };
            let d_sq = (m[0] - pos[0]).powi(2) + (m[1] - pos[1]).powi(2) + (m[2] - pos[2]).powi(2);
            if d_sq < best_sq {
                best_sq = d_sq;
                best = Some(i);
            }
        }
        if let Some(i) = best {
            *next_barrel = (i + 1) % count;
            return i;
        }
    }
    let i = *next_barrel % count;
    *next_barrel = (i + 1) % count;
    i
}

// gait() and Footfalls' content for a walker: its bones
// as bound, its two walk clips, each foot primitive's bone and the point it
// meets the ground at, and the class's stomp rules.
fn walker_feet(
    record: &bfe_content::Value,
    records: &Value,
    bones: &[Value],
    clips: Option<&bfe_content::clips::Clips>,
    length: f64,
    effect: &dyn Fn(&str) -> Option<usize>,
) -> Option<(Value, Option<usize>, Vec<usize>)> {
    let footfalls = record.get("footfalls");
    let fx = authored_json(footfalls.or_else(|| record.get("fx"))?);
    let group = fx["stomp"]["effect"].as_str().and_then(effect);
    let feet = fx["feet"].as_array().filter(|f| !f.is_empty())?;
    let clips = clips?;
    let rate = bfe_content::odf::num(record.get("settings").and_then(|s| s.get("AnimationSpeed")), 1.);
    let rate = if rate > 0. { rate } else { 1. };
    // Foot::new samples 16 times per 60 Hz tick for every foot, direction
    // and replica. Skip an excessively slow 2005 cycle before admission.
    if footfalls.is_some() && length / rate > 30. {
        return None;
    }
    let walk: Vec<Value> = ["walk_leftfoot_rightfoot", "walk_rightfoot_leftfoot"]
        .iter()
        .map(|name| clips.get(name).map(|c| json!({"frames":c.frames_f64() as usize,"fps":c.fps,"rootMotion":c.root_motion,"tracks":c.tracks.iter().map(|t| *t as i32).collect::<Vec<_>>(),"data":c.data()})))
        .collect::<Option<_>>()?;
    let names: Vec<&str> = records["nodes"].as_array()?.iter().skip(1).take(bones.len()).map(|n| n["name"].as_str().unwrap_or("")).collect();
    let mut primitives = Vec::new();
    let mut foot_bones = Vec::new();
    for foot in feet {
        let bone = foot["bone"].as_str().and_then(|b| names.iter().position(|n| n.eq_ignore_ascii_case(b)));
        let point = if foot["bottom"].is_array() { &foot["bottom"] } else { &foot["at"] };
        primitives.push(json!({"bone":bone.map_or(-1, |b| b as i64),"point":point,"turn":foot["turn"]}));
        foot_bones.push(bone.unwrap_or(0));
    }
    let rules = &fx["stomp"];
    let content = integers(json!({
        "bones": bones,
        "root": records["poseRoot"].as_i64().unwrap_or(-1),
        "clips": walk,
        "feet": primitives,
        "length": length,
        "detection": rules["detection"].as_f64().unwrap_or(0.) != 0.,
        "threshold": rules["threshold"].as_f64().unwrap_or(0.15),
        "hydraulic": rules["hydraulic"].as_f64().unwrap_or(1.),
        "centred": !feet.iter().any(|f| f["bottom"].is_array()),
        "rate": rate,
    }));
    (length > 0.).then_some((content, group, foot_bones))
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    #[test]
    fn a_clip_goes_to_the_pose_owner_with_its_own_frame_count() {
        // The owner refuses samples that do not fill the frames of every track.
        for frames in [9, 10] {
            let clip = bfe_content::clips::Clip {
                name: "fins".into(), fps: 30., frames: bfe_content::Value::Number(frames as f64), tracks: vec![1., 2.],
                floats: vec![0.; 2 * frames * 7].into(), start: 0, end: 2 * frames * 7,
                duration: 1., root_motion: false, stride: 0., speed: 0.,
            };
            load_clip(&mut Vehicles::new(), &clip, false);
        }
    }

    #[test]
    fn other_pilots_gear_follows_the_replicated_flight_state() {
        use bfe_presentation::layout::vehicle_flight_state as pose;
        use bfe_sim::gen::FlightState;
        for (state, expected) in [
            (FlightState::Flying, pose::FLYING),
            (FlightState::Landing, pose::LANDING),
            (FlightState::Landed, pose::LANDED),
            (FlightState::TakingOff, pose::TAKING_OFF),
            (FlightState::Destroyed, pose::OTHER),
        ] {
            assert_eq!(gear_state(state as u8 as f64), f64::from(expected), "{state:?}");
        }
        assert_eq!(gear_state(5.), f64::from(pose::OTHER)); // Ground vehicle
        assert_eq!(gear_state(6.), f64::from(pose::OTHER)); // Dying
    }

    #[test]
    fn an_observer_measures_takeoff_clearance_past_the_crafts_own_hull() {
        use crate::online::collision::{Bodies, Geometry};
        use bfe_content::install::CollisionKernel;
        use bfe_sim::{collision::CollisionOwner, gen::FlightState};

        let mut collision = Box::new(CollisionOwner::new());
        // The hull's floor is a metre beneath its origin, well above the pad.
        let vertices = [-2., -1., -2., 2., -1., -2., 0., -1., 2.];
        let indices = [0, 2, 1];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&vertices), &indices);
        let positions = collision.positions(&vertices);
        let tree = collision.tree(positions, &indices, &bvh);
        let world = collision.world(tree, -1, -1);
        let class = Geometry { class: 7, tree, bounds: [-2., -1., -2., 2., 0., 2.], leans: false };
        let mut bodies = Bodies::new(&mut collision, world, &[class], 0);
        let mut receiver = Box::new(Receiver::new(json!({})));
        receiver.corrections = 1;
        let row = &mut receiver.own_fact;
        row[r::KIND] = k::VEHICLE as f64;
        row[r::ID] = 5.;
        row[r::GENERATION] = 9.;
        row[r::CLASS_ID] = 7.;
        row[r::STATE] = FlightState::TakingOff as u8 as f64;
        row[r::POSITION + 1] = 9.;
        row[r::QUATERNION + 3] = 1.;
        bodies.frame(&receiver, &mut collision, world);

        let mut x = [0.; e::STRIDE];
        x[e::BODY] = -1.;
        follow_gear(&mut x, &receiver.own_fact, &bodies);
        assert!(x[e::GEAR].is_nan());
        let mut cast = [0.; ray::STRIDE];
        cast[ray::ORIGIN + 1] = x[e::GROUND_FROM + 1];
        cast[ray::DIRECTION + 1] = -1.;
        cast[ray::FAR] = 1024.;
        cast[ray::IGNORE] = -1.;
        collision.cast_rows(world, &mut cast);
        assert_eq!(cast[ray::DISTANCE], 1.);
        cast[ray::IGNORE] = x[e::BODY];
        collision.cast_rows(world, &mut cast);
        assert_eq!(cast[ray::DISTANCE], 10.);
    }

    #[test]
    fn mounted_barrel_uses_its_own_aimer_and_can_override_seat_limits() {
        let weapon = json!({
            "aimers": [{"bone": 1}, {"bone": 2}],
            "muzzles": [{"fireNode": 3, "sourceAimer": 1}, {"fireNode": 4, "sourceAimer": 0}]
        });
        let nodes = [json!({}), json!({"name":"pivot"}), json!({"name":"gun"}), json!({"name":"hp_fire"})];
        let source = bfe_content::json::parse(r#"{"aimers":[
            {"FirePointName":"HP_FIRE", "FireOutsideLimits":0},
            {"FireOutsideLimits":null}
        ]}"#).unwrap();
        let seat = bfe_content::json::parse(r#"{"FireOutsideLimits":"1.0 // allowed"}"#).unwrap();
        let gun = SeatGun::from_rig(&weapon, Some(&source), Some(&seat), &nodes, &[], 0, 0);
        assert_eq!(gun.fallback, Some(3));
        let (index, first) = gun.aimer(0).unwrap();
        assert_eq!((index, first.direction_node, first.fire_outside), (1, 2, true));
        let (index, second) = gun.aimer(3).unwrap();
        assert_eq!((index, second.direction_node, second.fire_outside), (0, 3, false));
    }

    #[test]
    fn mounted_offset_barrel_converges_on_wall_and_respects_gun_stops() {
        use bfe_presentation::vehicles::PosedAimer;
        let origin = v3([2., 1., 0.]);
        let forward = v3([0., 0., 1.]);
        let target = v3([0., 2., 10.]);
        let pose = PosedAimer {
            facing: arr(&forward), posed: true, on_target: true, in_limits: true,
            split_pitch: None, split_parent_q: [0., 0., 0., 1.],
        };
        let shoot = |pose, outside| aimed_round(origin, forward, target, pose, outside, forward);
        let direction = v3(shoot(pose, false).unwrap());
        let mut impact = origin;
        impact.add_scaled_vector(&direction, 10. / direction.z);
        assert!(impact.distance_to(&target) < 1e-9);
        let turning = PosedAimer { on_target: false, ..pose };
        assert_eq!(shoot(turning, false), Some(arr(&forward)));
        let blocked = PosedAimer { in_limits: false, ..turning };
        assert_eq!(shoot(blocked, false), None);
        assert_eq!(shoot(blocked, true), Some(arr(&forward)));
    }

    #[test]
    fn split_gun_aimed_round_tests_elevation_in_tilted_parent_frame() {
        use bfe_presentation::vehicles::PosedAimer;
        // Hull pitched nose-up by 25 degrees (around -X so +Z pitches up).
        let slope = 25.0_f64.to_radians();
        let mut parent_q = Quaternion::default();
        parent_q.set_from_axis_angle(&Vector3::new(1., 0., 0.), -slope);
        // Sight aims 30 deg above horizontal (only +5 deg above the tilted hull, well inside [-10, +15] deg).
        let world_el = 30.0_f64.to_radians();
        let forward = Vector3::new(0., world_el.sin(), world_el.cos());
        let origin = Vector3::new(0., 0., 0.);
        // Target is 25 m along sight, slightly offset so barrel's local elevation is ~+8 deg (inside [-10, +15] deg)
        // while world elevation is ~+33 deg (far outside [-10, +15] deg!).
        let target = Vector3::new(0., 25. * (33.0_f64.to_radians()).sin(), 25. * (33.0_f64.to_radians()).cos());
        let pose = PosedAimer {
            facing: arr(&forward),
            posed: true,
            on_target: false,
            in_limits: true,
            split_pitch: Some([-10.0_f64.to_radians(), 15.0_f64.to_radians()]),
            split_parent_q: [parent_q.x, parent_q.y, parent_q.z, parent_q.w],
        };
        let shot = v3(aimed_round(origin, forward, target, pose, false, forward).unwrap());
        let mut ideal = target;
        ideal.sub(&origin).normalize();
        assert!(
            shot.dot(&ideal) > 1.0 - 1e-10,
            "tilted split gun must converge using turret-local elevation (+8 deg), not world (+33 deg)"
        );
    }

    #[test]
    fn mounted_pilot_uses_flight_frame_while_gunners_keep_preview_aim() {
        let half = std::f64::consts::FRAC_1_SQRT_2;
        let frame = [-half, 0., 0., half];
        let aim = [std::f64::consts::FRAC_PI_2, 0.];
        let pilot = seat_forward(true, 0, frame, aim);
        assert!(pilot[1] > 0.999 && pilot[0].abs() < 1e-9);
        for (flying, seat) in [(true, 1), (false, 0), (false, 1)] {
            let forward = seat_forward(flying, seat, frame, aim);
            assert!(forward[0] > 0.999 && forward[1].abs() < 1e-9);
        }
    }

    #[test]
    fn mounted_gun_follows_current_marker_even_without_recoil_and_wraps_barrels() {
        let gun = SeatGun::from_rig(&json!({"muzzles":[{"fireNode": 2}, {"fireNode": 4}], "fire": 3}), None, None, &[], &[], 0, 0);
        let mut nodes = vec![0.; 5 * n::STRIDE];
        for index in 0..5 {
            let at = index * n::STRIDE + n::WORLD;
            nodes[at..at + 16].copy_from_slice(&Matrix4::default().elements);
            nodes[at + 12] = 10. + index as f64;
        }
        assert_eq!(gun.point(0, Some(1), [0.; 6], &nodes), Some([12., 0., 0.]));
        assert_eq!(gun.point(3, Some(1), [0.; 6], &nodes), Some([14., 0., 0.]));
        nodes[4 * n::STRIDE + n::WORLD + 13] = 26.;
        assert_eq!(gun.point(5, Some(1), [0.; 6], &nodes), Some([14., 26., 0.]));
        let plain = SeatGun::from_rig(&json!({"muzzles":[]}), None, None, &[], &[], 0, 0);
        assert_eq!(plain.point(5, Some(1), [0.; 6], &nodes), Some([11., 0., 0.]));
        assert_eq!(plain.point(5, None, [-1., 0., -2., 1., 4., 5.], &nodes), Some([10., 2.5, 5.]));
    }

    #[test]
    fn seat_aim_is_in_radians_even_before_mount_history_arrives() {
        let mut row = [0.; r::STRIDE];
        row[r::SEAT_COUNT] = 2.;
        row[r::SEAT_ANGLES] = -32767.;
        row[r::SEAT_ANGLES + 1] = 204.;
        row[r::SEAT_ANGLES + 2] = 32767.;
        let mut mount = [0.; mo::STRIDE];
        assert_eq!(seat_aim(&row, &mount, 0), [-std::f64::consts::PI, lean_angle(204.)]);
        mount[mo::VALID] = 1.;
        mount[mo::SEAT_COUNT] = 1.;
        mount[mo::SEAT_ANGLES] = -3.1;
        mount[mo::SEAT_ANGLES + 1] = 0.05;
        assert_eq!(seat_aim(&row, &mount, 0), [-3.1, 0.05]);
        assert_eq!(seat_aim(&row, &mount, 1), [std::f64::consts::PI, 0.]);
        assert_eq!(seat_aim(&row, &mount, 2), [0.; 2]);
    }

    #[test]
    fn an_empty_corner_of_the_collision_box_cannot_support_an_item() {
        let xyz = [0., 0., 0., 7., 0., 0., 0., 0., 7.];
        let faces = [0, 1, 2];
        assert!(touches_triangles(&xyz, &faces, [1., 0.19, 2.], 0.2));
        assert!(!touches_triangles(&xyz, &faces, [1., 0.21, 2.], 0.2));
        assert!(!touches_triangles(&xyz, &faces, [6., 0., 6.], 0.2));
    }

    #[test]
    fn passenger_arc_uses_the_published_hull_orientation() {
        let mut row = [0.; r::STRIDE];
        let yaw = 3.02_f64;
        row[r::QUATERNION + 1] = (yaw * 0.5).sin();
        row[r::QUATERNION + 3] = (yaw * 0.5).cos();
        assert!((hull_heading(&row) - yaw).abs() < 1e-12);
        assert_eq!(row[r::YAW], 0.);
    }

    #[test]
    fn an_empty_gun_stays_put_on_the_hull_its_driver_turns_ahead_of_the_server() {
        use bfe_sim::vehicles::pose::aim_vector;
        let local = |aim: [f64; 2], [yaw, tilt, roll]: [f64; 3]| {
            let mut q = Quaternion::default();
            q.set_from_euler(&three::Euler::new(-tilt, yaw, roll, three::EulerOrder::YXZ));
            let mut dir = aim_vector(aim[0], aim[1]);
            dir.apply_quaternion(q.invert());
            dir
        };
        let (recorded, drawn, aim) = ([3.05, 0.1, -0.2], [-3.03, -0.05, 0.12], [2.4, 0.2]);
        let shown = empty_aim(aim, recorded, drawn);
        assert!(local(shown, drawn).distance_to_squared(&local(aim, recorded)) < 1e-18);
        assert!(local(aim, drawn).distance_to_squared(&local(aim, recorded)) > 1e-3);
        let still = empty_aim(aim, recorded, recorded);
        assert!((still[0] - aim[0]).abs() < 1e-12 && (still[1] - aim[1]).abs() < 1e-12);
    }

    #[test]
    fn a_hull_without_a_mount_sample_leans_by_its_decoded_codes() {
        // A parked Kashyyyk tank's record: tilt code -1617 is about 9 degrees nose down, not -1617 radians
        // (about 93 degrees once wrapped, which stood it on its tail).
        assert!((lean_angle(-1617.) - (-0.15503)).abs() < 1e-5);
        assert!((lean_angle(204.) - 0.019559).abs() < 1e-5);
        assert_eq!(lean_angle(32767.), std::f64::consts::PI);
        assert_eq!(lean_angle(0.), 0.);
    }

    #[test]
    fn passenger_camera_retains_the_aircraft_root_order() {
        let yaw = 3.02_f64;
        let q = three::Quaternion::new(0., (yaw * 0.5).sin(), 0., (yaw * 0.5).cos());
        assert!((camera_angles(&q, false).y - yaw).abs() < 1e-12);
        assert!((camera_angles(&q, true).y - (std::f64::consts::PI - yaw)).abs() < 1e-12);
    }

    fn synthetic_walker_feet(count: usize, rate: &str) -> Option<bfe_presentation::feet::Content> {
        let feet: Vec<_> = (0..count).map(|i| json!({"bone":"ankle","bottom":[i,-1,0]})).collect();
        let class = bfe_content::json::parse(&json!({
            "settings":{"AnimationSpeed":rate}, "fx":{},
            "footfalls":{"feet":feet,"stomp":{"detection":1,"hydraulic":0.5}}
        }).to_string()).unwrap();
        let records = json!({"nodes":[{},{"name":"Ankle"}],"poseRoot":-1});
        let bones = [json!({"parent":-1,"position":[0,1,0],"quaternion":[0,0,0,1],"scale":[1,1,1]})];
        let meta = bfe_content::json::parse(r#"{"fps":6,"clips":{
            "walk_leftfoot_rightfoot":{"frames":4,"tracks":[0],"offset":0,"travel":[1,0,0]},
            "walk_rightfoot_leftfoot":{"frames":4,"tracks":[0],"offset":28,"travel":[1,0,0]}
        }}"#).unwrap();
        let keys: Vec<_> = [1., 1., 3., 3., 3., 3., 1., 1.].into_iter()
            .flat_map(|y| [0., 0., 0., 1., 0., y, 0.]).collect();
        let clips = bfe_content::clips::load_clips(&meta, &keys.into(), None).unwrap();
        let (data, group, nodes) = walker_feet(&class, &records, &bones, Some(&clips), 1., &|_| None)?;
        assert_eq!(group, None);
        assert_eq!(nodes, vec![0; count]);
        Some(array(&data).unwrap())
    }

    #[test]
    fn walker_footfalls_refuse_an_unbounded_schedule_before_registration() {
        assert!(synthetic_walker_feet(4, "0.000001").is_none());
        assert!(synthetic_walker_feet(4, "0.5").is_some());
    }

    fn walker_slot() -> Slot {
        Slot {
            rig: 0, model: 0, identity: None, active: true, skin: Vec::new(), dying: false,
            velocity: [0.; 3], flight_frame: [0., 0., 0., 1.], health: 1., boosting: false,
            kicks: Vec::new(), pending_kicks: Vec::new(), next_barrels: Vec::new(), posed: false,
            feet: Some(0), foot_generation: 0, travel: Default::default(), walk: [0.; 2], cable: None,
        }
    }

    fn show_feet(feet: &mut bfe_presentation::feet::Feet, slot: &Slot) {
        use bfe_presentation::layout::{foot_frame as ff, foot_input as fi};
        feet.input[ff::DT] = 1. / 60.;
        for row in feet.input[ff::STRIDE..].as_chunks_mut::<{ fi::STRIDE }>().0 {
            slot.foot_motion(row);
            row[fi::MATRIX..fi::MATRIX + 16].copy_from_slice(&Matrix4::default().elements);
        }
        feet.frame();
    }

    #[test]
    fn walker_footfalls_follow_the_shown_cycle_without_a_dust_effect() {
        use bfe_presentation::layout::foot_event as fe;

        for count in [4, 6] {
            let mut feet = bfe_presentation::feet::Feet::default();
            feet.add(synthetic_walker_feet(count, "1").unwrap());
            let mut slot = walker_slot();
            slot.bind((1, 1));
            let mut events = vec![Vec::new(); count];
            for tick in 0..=150 {
                slot.walk = [(tick % 60) as f64 / 60., (1..=120).contains(&tick) as u8 as f64];
                show_feet(&mut feet, &slot);
                for (i, foot) in feet.output.as_chunks::<{ fe::STRIDE }>().0.iter().enumerate() {
                    assert_eq!(foot[fe::POSITION], i as f64);
                    let counts = (foot[fe::COUNT], foot[fe::LIFTS]);
                    if counts != (0., 0.) {
                        events[i].push(counts);
                    }
                }
            }
            // Each type 1 foot plants on setting off, then lifts and plants once per stride.
            for foot in events {
                assert_eq!(foot, [(1., 0.), (0., 1.), (1., 0.), (0., 1.), (1., 0.)]);
            }
        }
    }

    #[test]
    fn walker_footfalls_reset_when_another_identity_reuses_the_same_generation() {
        use bfe_presentation::layout::foot_event as fe;

        let mut feet = bfe_presentation::feet::Feet::default();
        feet.add(synthetic_walker_feet(1, "1").unwrap());
        let mut slot = walker_slot();
        slot.bind((1, 7));
        show_feet(&mut feet, &slot);
        // The replacement is already moving. It did not set off from the previous hull's standstill.
        slot.bind((2, 7));
        slot.walk = [0.1, 1.];
        show_feet(&mut feet, &slot);
        assert_eq!((feet.output[fe::COUNT], feet.output[fe::LIFTS]), (0., 0.));
        slot.walk = [0.3, 1.];
        show_feet(&mut feet, &slot);
        assert_eq!(feet.output[fe::LIFTS], 1.);
    }

    #[test]
    fn swbf2_walker_turret_camera_keys_overlay_without_changing_seat_records() {
        let force_hash = bfe_content::odf::fnv("ForceMode");
        let pairs: Vec<(String, String)> = [
            ("WALKERSECTION", "BODY"),
            ("ThirdPersonFOV", "60"),
            ("FirstPersonFOV", "43"),
            ("WALKERSECTION", "TURRET1"),
            ("ThirdPersonFOV", "55"),
            (&force_hash, "1"),
            ("WALKERSECTION", "TURRET2"),
            ("ThirdPersonFOV", "55"),
            ("FirstPersonFOV", "52"),
            ("ChunkSection", "tail"),
            (&force_hash, "1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut class_json = json!({
            "seats": [
                {"name": "BODY", "settings": {"ThirdPersonFOV": "60", "FirstPersonFOV": "43", "MaxHealth": "7500"}},
                {"name": "SEAT2", "settings": {"ThirdPersonFOV": "55", "9d1f5707": "1"}},
                {"name": "SEAT3", "settings": {"9d1f5707": "1"}}
            ]
        });
        overlay_swbf2_walker_cameras(&pairs, &mut class_json);
        assert_eq!(class_json["seats"][0]["settings"]["ThirdPersonFOV"], json!("60"));
        assert_eq!(class_json["seats"][0]["settings"]["FirstPersonFOV"], json!("43"));
        assert_eq!(class_json["seats"][0]["settings"]["MaxHealth"], json!("7500"));
        assert_eq!(class_json["seats"][1]["settings"]["ThirdPersonFOV"], json!("55"));
        assert_eq!(class_json["seats"][1]["settings"]["ForceMode"], json!("1"));
        assert_eq!(class_json["seats"][2]["settings"]["ThirdPersonFOV"], json!("55"));
        assert_eq!(class_json["seats"][2]["settings"]["FirstPersonFOV"], json!("52"));
        assert_eq!(class_json["seats"][2]["settings"]["ForceMode"], json!("1"));
    }

    #[test]
    #[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
    fn swbf2_walker_cameras_match_sim_seat_records() {
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
        let missions = [
            ("geo1", "cw"), ("hot1", "gcw"), ("kas2", "cw"), ("myg1", "cw"),
            ("fel1", "cw"), ("nab2", "cw"), ("end1", "gcw"), ("uta1", "cw"),
            ("pol1", "cw"), ("cor1", "cw"), ("yav1", "gcw"),
        ];
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut checked = std::collections::BTreeSet::new();
        let mut walkers = std::collections::BTreeSet::new();
        let mut mismatches = Vec::new();
        let cam_keys = ["EyePointOffset", "TrackCenter", "TrackOffset", "TiltValue"];
        for (map, era) in missions {
            let query = format!("?map={map}&era={era}&mode=con&seed=1");
            let content = match crate::scene::Scene::online_content_swbf2(&root, map, &query, textures, None) {
                Ok(c) => c,
                Err(e) => {
                    assert!(!matches!(map, "geo1" | "hot1"), "failed to load {map}: {e}");
                    continue;
                }
            };
            let defs = content.defs().expect("defs");
            for class in &defs.vehicles {
                let name = defs.names.text(class.name).to_string();
                if !checked.insert(name.clone()) {
                    continue;
                }
                let base_json = authored_json(&class.record);
                let mut overlaid = base_json.clone();
                let is_walker = base_json["base"].as_str() == Some("walker");
                if is_walker {
                    walkers.insert(name.clone());
                }
                if let Some(pairs) = swbf2_unit_pairs(&content, &name) {
                    overlay_swbf2_walker_cameras(&pairs, &mut overlaid);
                }
                let base_seats = base_json["seats"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let over_seats = overlaid["seats"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                assert_eq!(base_seats.len(), over_seats.len(), "{name}: seat count differs");
                for (si, (b, o)) in base_seats.iter().zip(over_seats.iter()).enumerate() {
                    let bs = b.get("settings").and_then(Value::as_object);
                    let os = o.get("settings").and_then(Value::as_object);
                    for key in cam_keys {
                        let bv = bs.and_then(|m| m.get(key));
                        let ov = os.and_then(|m| m.get(key));
                        if bv != ov {
                            mismatches.push(format!("{name} s{si} {key}: sim={bv:?} client_overlay={ov:?}"));
                        }
                    }
                }
                if is_walker {
                    println!("2005 walker camera parity OK: {name} ({} seats)", base_seats.len());
                }
            }
        }
        println!("Checked {} 2005 vehicles ({} walkers), {} mismatches", checked.len(), walkers.len(), mismatches.len());
        assert!(!walkers.is_empty(), "expected at least one 2005 walker (checked {} vehicles)", checked.len());
        assert!(mismatches.is_empty(), "2005 walker camera mismatches:\n{}", mismatches.join("\n"));
    }
}

#[cfg(test)]
mod cockpit_tests {
    use super::*;
    use crate::local::publication::Publication;
    use crate::online::receiver::seat_lease;
    use bfe_family::GameFamily::{Swbf1, Swbf2};
    use bfe_sim::{
        gen::{
            WireOwn, WirePublicationOutput, WirePublishedGroup, WirePublishedOwn,
            WireRecord, WireRecordKind, WireRecordState, WireSpan,
        },
        store::{block::Block, Strings},
        wire::{codec, records, PositionBounds},
    };

    #[test]
    fn a_cockpit_hides_its_own_protected_seats_only() {
        // Two riders behind glass and one in the open. All have a pose and a
        // real seat node, so all three are visible from outside the craft.
        let bones = ["front", "rear", "roof"].map(|name| json!({
            "name": name, "parent": -1, "local": Matrix4::default().elements
        }));
        let craft = json!({
            "class": {"base": "flyer", "seats": [
                {"settings":{"PilotPosition":"front","PilotAnimation":"steer","2b60e217":"0"}},
                {"settings":{"PilotPosition":"rear","PilotAnimation":"aim","2b60e217":"0"}},
                {"settings":{"PilotPosition":"roof","Pilot9Pose":"aim","2b60e217":"1"}}
            ]},
            "rig": {"bones": bones},
            "muzzleTips": [], "animated": [], "hasClips": false, "turnRate": 1.
        });
        let bytes = bfe_pose::rig::construction::vehicle(&serde_json::to_vec(&craft).unwrap()).unwrap();
        let records: Value = serde_json::from_slice(&bytes).unwrap();
        let riders: Vec<_> = records["seats"].as_array().unwrap().iter().map(|s| {
            let rider = &s["view"]["rider"];
            assert!(rider["node"].is_number());
            Rider::new(rider)
        }).collect();
        let cockpit = Cockpit { hull: (19, 3), riders: &riders };
        assert!(cockpit.hides(Some((19, 3, 0))));
        assert!(cockpit.hides(Some((19, 3, 1))));
        assert!(!cockpit.hides(Some((19, 3, 2))));
        assert!(!cockpit.hides(Some((19, 3, 3))));
        assert!(!cockpit.hides(Some((19, 2, 1))));
        assert!(!cockpit.hides(Some((20, 3, 1))));
        assert!(!cockpit.hides(None));
        assert!(!Cockpit::default().hides(Some((19, 3, 1))));
    }

    #[test]
    fn local_and_online_gunners_follow_the_cockpit_view_in_both_games() {
        let rows = [
            WireRecord {
                kind: WireRecordKind::Soldier, id: 12., generation: 2., health: Some(1.),
                yaw: Some(0.), pitch: Some(0.),
                state: WireRecordState::F64(0.), position: Some([0.; 3]), ..Default::default()
            },
            WireRecord {
                kind: WireRecordKind::Seat, id: 12., vehicle_id: Some(19.), seat_index: Some(1.), ..Default::default()
            },
            WireRecord {
                kind: WireRecordKind::Vehicle, id: 19., generation: 3., health: Some(1.),
                state: WireRecordState::F64(0.), position: Some([0.; 3]), quaternion: Some([0., 0., 0., 1.]), ..Default::default()
            },
        ];
        let bounds = PositionBounds::LEGACY;
        let snapshot = records::snapshot_from_records(
            6., 1., &rows, vec![], &mut Default::default(), &bounds, None, &Strings::new(),
        ).unwrap();
        let packets = codec::encode_entities(&snapshot, None, 1., bounds.width()).unwrap();
        let own = codec::own_datagram(&WireOwn {
            tick: snapshot.tick, epoch: snapshot.epoch, interval: 1., own_parts: 1., ..Default::default()
        }).unwrap();
        let mut bytes = Vec::new();
        let mut append = |part: &[u8]| {
            let span = WireSpan { offset: bytes.len() as u32, length: part.len() as u32 };
            bytes.extend_from_slice(part);
            span
        };
        let shared = WirePublishedGroup {
            clients: vec![1],
            parts: packets.iter().map(|part| append(part)).collect(),
            ..Default::default()
        };
        let output = WirePublicationOutput {
            epoch: snapshot.epoch,
            tick: snapshot.tick,
            shared: vec![shared],
            own: vec![WirePublishedOwn { client: 1, span: append(&own) }],
            byte_length: bytes.len() as u32,
            ..Default::default()
        };
        let mut block = Block::new();
        let publication = Publication::from_welcome(&output, &bytes, &mut block).unwrap();
        let riders = [Rider::new(&Value::Null), Rider::new(&json!({"anim":"aim","shootable":false}))];
        let cockpit = Cockpit { hull: (19, 3), riders: &riders };
        for family in [Swbf1, Swbf2] {
            for local in [true, false] {
                let mut receiver = Receiver::new(Value::Null);
                receiver.control_family = family;
                receiver.registry = true;
                receiver.welcomed = true;
                receiver.deployed_local = local;
                if local {
                    publication.deliver(1, &mut receiver, 100.).unwrap();
                } else {
                    for packet in &packets {
                        receiver.message(false, packet, 100.);
                    }
                    receiver.message(false, &own, 100.);
                }
                assert_eq!(receiver.error(), None);
                assert_eq!(Publication::acknowledgement(&receiver), [1., 6.]);
                let gunner = seat_lease(receiver.record(k::SOLDIER, 12., 2.).unwrap());
                assert_eq!(gunner, Some((19, 3, 1)));
                assert!(cockpit.hides(gunner));
                assert!(!Cockpit::default().hides(gunner), "chase view on the same snapshot");
            }
        }
    }
}

#[cfg(test)]
pub(super) mod recoil_tests {
    use super::*;
    use crate::online::hull_effects::HullEffects;
    use crate::online::hull_replay::Fleet;
    use crate::online::replay::{History, MountedGun};
    use crate::online::replicas::MountedSight;
    use bfe_content::install::CollisionKernel;
    use bfe_sim::collision::CollisionOwner;
    use std::cell::RefCell;
    use std::rc::Rc;

    pub(in crate::online) fn test_collision() -> (Rc<RefCell<Box<CollisionOwner>>>, u32) {
        let mut owner = Box::new(CollisionOwner::new());
        let verts = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let idx = [0u32, 1, 2];
        let bvh = bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&verts), &idx);
        let pos = owner.positions(&verts);
        let tree = owner.tree(pos, &idx, &bvh);
        let world = owner.world(tree, -1, -1);
        (Rc::new(RefCell::new(owner)), world)
    }

    /// Build a two-seat vehicle hull with:
    /// - seat 0 weapon 0 (channel 0, weapon_id 11): twin barrels at x = -1.5 (recoil 0.25) and x = +1.5 (recoil 0.50)
    /// - seat 1 weapon 0 (channel 0, weapon_id 12): turret cannon at y = 2.0 (recoil 0.75)
    fn test_hulls(slots_count: usize) -> (Hulls, Rc<RefCell<Box<CollisionOwner>>>, u32) {
        let (collision, world) = test_collision();

        let bone = |parent: i32, p: [f64; 3]| json!({
            "parent": parent, "position": p, "quaternion": [0., 0., 0., 1.], "scale": [1., 1., 1.],
            "bind": [0., 0., 0., 1., p[0], p[1], p[2]]
        });
        // Bones: 0=body, 1=left_barrel (-1.5,1,0), 2=right_barrel (1.5,1,0), 3=turret (0,1.5,0), 4=cannon (0,0.5,0)
        // Nodes: 0=root, 1..=5=bones, 6=fp_left (parent 2, z=2), 7=fp_right (parent 3, z=2), 8=fp_cannon (parent 5, z=3)
        let desc = json!({
            "bones": [
                bone(-1, [0., 0., 0.]),
                bone(0, [-1.5, 1.0, 0.0]),
                bone(0, [1.5, 1.0, 0.0]),
                bone(0, [0.0, 1.5, 0.0]),
                bone(3, [0.0, 0.5, 0.0]),
            ],
            "yxz": true, "hasPose": false, "poseRoot": -1, "flying": false, "creature": false,
            "idle": null, "left": null, "right": null, "liftLeft": null, "liftRight": null,
            "death": null, "takeoff": null, "gearRoot": -1, "flight": null, "legs": null,
            "seats": [
                {
                    "turret": -1, "up": [0., 1., 0.], "yawFactor": 1., "pitchFactor": 1.,
                    "weapons": [[]],
                    "muzzles": [
                        { "barrel": 1, "rest": [-1.5, 1.0, 0.0], "recoil": 0.25 },
                        { "barrel": 2, "rest": [1.5, 1.0, 0.0], "recoil": 0.50 },
                    ]
                },
                {
                    "turret": 3, "up": [0., 1., 0.], "yawFactor": 1., "pitchFactor": 1.,
                    "weapons": [[]],
                    "muzzles": [
                        { "barrel": 4, "rest": [0.0, 0.5, 0.0], "recoil": 0.75 },
                    ]
                }
            ],
            "wheels": [],
            "nodes": [
                { "parent": 2, "position": [0., 0., 2.], "quaternion": [0., 0., 0., 1.], "scale": [1., 1., 1.], "skinned": false },
                { "parent": 3, "position": [0., 0., 2.], "quaternion": [0., 0., 0., 1.], "scale": [1., 1., 1.], "skinned": false },
                { "parent": 5, "position": [0., 0., 3.], "quaternion": [0., 0., 0., 1.], "scale": [1., 1., 1.], "skinned": false },
            ],
            "deathSpan": 0.0
        });
        let mut owner = Box::new(Vehicles::new());
        // Inverse bind matrices for the 5 bones (undoing their bind translations).
        let bind_world = [[0., 0., 0.], [-1.5, 1.0, 0.0], [1.5, 1.0, 0.0], [0.0, 1.5, 0.0], [0.0, 2.0, 0.0]];
        let inverses: Vec<Matrix4> = bind_world.iter().map(|p| {
            let mut m = Matrix4::default();
            m.elements[12] = -p[0];
            m.elements[13] = -p[1];
            m.elements[14] = -p[2];
            m
        }).collect();
        let guns = vec![
            vec![SeatGun {
                muzzles: vec![(6, None, Some(0)), (7, None, Some(1))],
                fallback: Some(6),
                aimers: vec![],
                channel: 0,
                weapon_id: 11,
            }],
            vec![SeatGun {
                muzzles: vec![(8, None, Some(2))],
                fallback: Some(8),
                aimers: vec![],
                channel: 0,
                weapon_id: 12,
            }],
        ];
        let model = Model {
            class_hash: 1, belts: Vec::new(),
            turret_seats: vec![(None, 2.), (Some(4), 2.)],
            guns,
            kick_count: 3,
            weapon_count: 2,
            rows: Vec::new(),
            culled: Vec::new(),
            inverses,
            walk_length: 0.,
            views: Vec::new(),
            bounds: [-2., 0., -2., 2., 3., 2.],
            contact: None,
            flying: false,
            keep_guns: false,
            walking: false,
            bike: false,
            max_speed: 10.,
            camera_blend: 0.,
            seats: 2,
            tow_node: None,
            has_tow: false,
            rider: Vec::new(),
            hover: 0.,
            death_span: 0.,
            fx: None,
            feet: None,
            walker_body: None,
        };
        let mut slots = Vec::new();
        for _ in 0..slots_count {
            let rig = owner.add_rig(array(&desc).unwrap());
            slots.push(Slot {
                rig, model: 0, identity: None, active: false, skin: vec![0.; 5 * 16], dying: false,
                velocity: [0.; 3], flight_frame: [0., 0., 0., 1.], health: 100., boosting: false,
                kicks: vec![f64::NAN; 3], pending_kicks: Vec::with_capacity(PENDING_KICKS),
                next_barrels: vec![0; 2], posed: false, feet: None, foot_generation: 0, travel: Default::default(), walk: [0.; 2], cable: None,
            });
        }
        let hulls = Hulls {
            owner,
            hidden: None,
            mounts: Box::default(),
            preview: Box::default(),
            seat_yaw: None,
            epoch: 0.,
            models: vec![model],
            classes: vec![None, Some(0)],
            slots,
            bound: Index::new(16),
            visible: 0,
            refused: 0,
            census: false,
            census_tick: 0,
            collision: collision.clone(),
            world,
            bodies: Vec::new(),
            feet: bfe_presentation::feet::Feet::default(),
            sound_turrets: Vec::new(),
            mounted_feedback: Default::default(),
            water: None,
        };
        (hulls, collision, world)
    }

    fn vehicle_row(id: u32, generation: u32, pos: [f64; 3], seat1_yaw: f64) -> [f64; r::STRIDE] {
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::VEHICLE as f64;
        row[r::ID] = id as f64;
        row[r::GENERATION] = generation as f64;
        row[r::CLASS_ID] = 1.;
        row[r::HEALTH] = 100.;
        row[r::POSITION..r::POSITION + 3].copy_from_slice(&pos);
        row[r::QUATERNION + 3] = 1.;
        row[r::SEAT_COUNT] = 2.;
        // Seat 1 aim yaw encoded as signed wire code.
        row[r::SEAT_ANGLES + 2] = seat1_yaw * 32767. / std::f64::consts::PI;
        row
    }

    pub(in crate::online) fn push_shot(
        receiver: &mut Receiver,
        serial: u32,
        tick: f64,
        payload: Value,
    ) {
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::COMBAT as f64;
        row[r::ID] = serial as f64;
        row[r::GENERATION] = 1.;
        row[r::TICK] = tick;
        row[r::SCHEMA] = 8.;
        let bytes = serde_json::to_vec(&payload).unwrap();
        receiver.publications.push(&row, &bytes);
    }

    #[test]
    fn a_walkers_body_is_measured_on_its_own_hull_wherever_it_stands_and_faces() {
        let (mut hulls, collision, world) = test_hulls(1);
        let mut receiver = Receiver::new(Value::Null);
        let fleet = Fleet::empty_for_test(&mut collision.borrow_mut(), world);
        let mut fx = HullEffects::default();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut row = vehicle_row(20, 1, [30., 2., -8.], 0.);
        // A turn on a slope moves the hull and the body together.
        row[r::QUATERNION..r::QUATERNION + 4].copy_from_slice(&[0.48, 0.48, -0.36, 0.64]);
        row[r::WALK_BLEND] = 153.;
        receiver.set_test_row(0, row);
        hulls.frame(&receiver, 0., 1. / 60., &fleet, &mut fx, &sight);
        let rig = hulls.slots[0].rig;
        assert_eq!(hulls.walker_body(rig), None, "only a walker's cockpit steps");
        // The second bone of the test rig stands 1.5 m to one side of the hull and 1 m up.
        hulls.models[0].walker_body = Some(2);
        let super::super::seat_cockpit::Body { walker, at, blend } = hulls.walker_body(rig).unwrap();
        assert!((blend - 0.6).abs() < 1e-9);
        assert_eq!(walker, (20, 1));
        assert!(at.iter().zip([-1.5, 1., 0.]).all(|(a, b)| (a - b).abs() < 1e-9), "{at:?}");
    }

    #[test]
    fn only_a_pilot_needs_no_cockpit_model_to_look_out() {
        let (mut hulls, collision, world) = test_hulls(1);
        let mut receiver = Receiver::new(Value::Null);
        let fleet = Fleet::empty_for_test(&mut collision.borrow_mut(), world);
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        receiver.set_test_row(0, vehicle_row(20, 1, [0.; 3], 0.));
        hulls.frame(&receiver, 0., 1. / 60., &fleet, &mut HullEffects::default(), &sight);
        for (flying, pilot) in [(false, Some((1, 0))), (true, None)] {
            hulls.models[0].flying = flying;
            assert_eq!(hulls.overlaid_seat((20, 1), 0), pilot);
            assert_eq!(hulls.overlaid_seat((20, 1), 1), Some((1, 1)), "a gunner or passenger");
        }
    }

    #[test]
    fn recoil_travels_authored_distance_and_time_for_own_remote_and_online_vehicles() {
        let (mut hulls, collision, world) = test_hulls(2);
        let mut receiver = Receiver::new(Value::Null);
        receiver.own.id = 10.;
        receiver.own.generation = 1.;
        let own_key = (20u32, 1u32);
        let other_key = (21u32, 1u32);
        let own_pos = [0., 0., 0.];
        let other_pos = [30., 0., 0.];
        let fleet = Fleet::empty_for_test(&mut collision.borrow_mut(), world);
        let mut fx = HullEffects::default();
        let history = History::default();
        let targets = Vec::new();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &targets);
        let mut step = |hulls: &mut Hulls, receiver: &mut Receiver, tick: f64, seat1_yaw: f64| {
            receiver.set_test_row(0, vehicle_row(own_key.0, own_key.1, own_pos, 0.));
            receiver.set_test_row(1, vehicle_row(other_key.0, other_key.1, other_pos, seat1_yaw));
            hulls.frame(receiver, tick, 1. / 60., &fleet, &mut fx, &sight);
            receiver.publications.clear();
        };
        // Skin matrix translation for bone `bone` relative to root at rest gives exact barrel offset
        // sent to both OpenGL and wgpu (`bridge.r.core.bones`).
        let skin_offset = |hulls: &Hulls, key: (u32, u32), bone: usize| -> [f64; 3] {
            let slot = &hulls.slots[*hulls.bound.get(&key).unwrap()];
            let base = bone * 16;
            [slot.skin[base + 12] as f64, slot.skin[base + 13] as f64, slot.skin[base + 14] as f64]
        };
        let world_pos = |hulls: &Hulls, key: (u32, u32), node: usize| -> [f64; 3] {
            let slot = &hulls.slots[*hulls.bound.get(&key).unwrap()];
            let nodes = hulls.owner.slot_nodes(slot.rig, 0).unwrap();
            let at = node * n::STRIDE + n::WORLD + 12;
            [nodes[at], nodes[at + 1], nodes[at + 2]]
        };

        // Before firing (including tick 0): all barrels at exact rest in skin matrices.
        step(&mut hulls, &mut receiver, 0., 0.);
        for key in [own_key, other_key] {
            let root = world_pos(&hulls, key, 0);
            for bone in [1, 2, 4] {
                let off = skin_offset(&hulls, key, bone);
                for (a, b) in off.iter().zip(root) {
                    assert!((a - b).abs() < 1e-5, "tick 0 rest {key:?} bone {bone}: {off:?} vs {root:?}");
                }
            }
        }

        // 1. Own vehicle fires barrel 0 (BarrelRecoil = 0.25) via local prediction on tick 120.
        step(&mut hulls, &mut receiver, 120., 0.);
        let gun0 = MountedGun { kind: k::VEHICLE, identity: own_key, seat: 0, slot: 0, barrel: 0 };
        let kicked = hulls.kick_predicted(gun0, 1, 11, 0, 124., 120.).expect("own barrel 0 kicked");
        hulls.refresh_recoil(kicked, 120.);
        // Immediate full authored travel on firing frame; barrel 1 untouched.
        assert!((skin_offset(&hulls, own_key, 1)[2] - (-0.25)).abs() < 1e-5);
        assert!(skin_offset(&hulls, own_key, 2)[2].abs() < 1e-5);

        // Only the drawing moves: the next round leaves from the gun's own fire point.
        let origin = |hulls: &Hulls| hulls.gun_pose(gun0).expect("fire point").0;
        assert!((world_pos(&hulls, own_key, 6)[2] - 1.75).abs() < 1e-9, "the drawn marker is kicked back");
        for (got, want) in origin(&hulls).iter().zip([-1.5, 1.0, 2.0]) {
            assert!((got - want).abs() < 1e-9, "fire point {:?}", origin(&hulls));
        }

        // Authoritative returning shot arrives 4 ticks later (simulating online RTT): must not double-kick.
        for t in 121..=138 {
            if t == 124 {
                push_shot(&mut receiver, 1001, 124., json!({
                    "kind": "shot", "ownerId": 10, "ownerGeneration": 1,
                    "mountId": own_key.0, "mountGeneration": own_key.1,
                    "seat": 0, "channel": 0, "weaponId": 11, "position": [-1.5, 1.0, 2.0]
                }));
            }
            step(&mut hulls, &mut receiver, t as f64, 0.);
            let dt = (t - 120) as f64 / 60.;
            let expected = -0.25 * (1.0 - 4.0 * dt).max(0.0);
            let got = skin_offset(&hulls, own_key, 1)[2];
            assert!((got - expected).abs() < 1e-5, "own barrel 0 tick {t} (dt={dt:.4}): got {got}, expected {expected}");
            assert!(skin_offset(&hulls, own_key, 2)[2].abs() < 1e-5, "own barrel 1 must stay at rest");
        }

        // 2. Other player's vehicle fires twin side guns (spatial match picks right barrel: BarrelRecoil = 0.50)
        // AND turret cannon (BarrelRecoil = 0.75) with online playout delay: shot at server tick 186 arrives at shown tick 180.
        step(&mut hulls, &mut receiver, 179., 0.);
        push_shot(&mut receiver, 2001, 186., json!({
            "kind": "shot", "ownerId": 99, "ownerGeneration": 1,
            "mountId": other_key.0, "mountGeneration": other_key.1,
            "seat": 0, "channel": 0, "weaponId": 11, "position": [31.5, 1.0, 2.0]
        }));
        push_shot(&mut receiver, 2002, 186., json!({
            "kind": "shot", "ownerId": 98, "ownerGeneration": 1,
            "mountId": other_key.0, "mountGeneration": other_key.1,
            "seat": 1, "channel": 0, "weaponId": 12, "position": [30.0, 2.0, 3.0]
        }));
        for t in 180..=212 {
            // While cannon is mid-recoil at tick 190, a second shot for tick 195 arrives ahead of playout.
            if t == 190 {
                push_shot(&mut receiver, 2003, 195., json!({
                    "kind": "shot", "ownerId": 98, "ownerGeneration": 1,
                    "mountId": other_key.0, "mountGeneration": other_key.1,
                    "seat": 1, "channel": 0, "weaponId": 12, "position": [30.0, 2.0, 3.0]
                }));
            }
            step(&mut hulls, &mut receiver, t as f64, 0.);
            // Left barrel never fired -> stays at rest.
            assert!(skin_offset(&hulls, other_key, 1)[2].abs() < 1e-5, "remote left barrel tick {t}");
            // Right barrel fired at tick 186 (recoil 0.50 over 0.25 s).
            let exp_right = if t < 186 { 0.0 } else { -0.50 * (1.0 - 4.0 * ((t - 186) as f64 / 60.)).max(0.0) };
            let got_right = skin_offset(&hulls, other_key, 2)[2];
            assert!((got_right - exp_right).abs() < 1e-5, "remote right barrel tick {t}: got {got_right}, expected {exp_right}");
            // Turret cannon fired at tick 186 and again at tick 195 (recoil 0.75 over 0.25 s);
            // the queued 195 shot must NOT cancel the 186 recoil during ticks 190..194.
            let exp_cannon = if t < 186 {
                0.0
            } else if t < 195 {
                -0.75 * (1.0 - 4.0 * ((t - 186) as f64 / 60.)).max(0.0)
            } else {
                -0.75 * (1.0 - 4.0 * ((t - 195) as f64 / 60.)).max(0.0)
            };
            let got_cannon = skin_offset(&hulls, other_key, 4)[2];
            assert!((got_cannon - exp_cannon).abs() < 1e-5, "remote cannon tick {t}: got {got_cannon}, expected {exp_cannon}");
        }

        // 3. Turned turret (seat 1 held and rotated 0.8 rad): recoil travels along the barrel's aimed -Z axis.
        let turn = 0.8_f64;
        // Seat 1 is held on other_key by giving it a valid seat lease; step once at rest to capture rest pose.
        receiver.set_test_row(2, {
            let mut s = [0.; r::STRIDE];
            s[r::KIND] = k::SOLDIER as f64;
            s[r::ID] = 98.;
            s[r::GENERATION] = 1.;
            s[r::SEAT_PRESENT] = 1.;
            s[r::SEAT_VEHICLE_ID] = other_key.0 as f64;
            s[r::SEAT_VEHICLE_GENERATION] = other_key.1 as f64;
            s[r::SEAT_INDEX] = 1.;
            s
        });
        step(&mut hulls, &mut receiver, 240., turn);
        let rest_world = world_pos(&hulls, other_key, 5);
        let cannon_fwd = {
            let slot = &hulls.slots[*hulls.bound.get(&other_key).unwrap()];
            let nodes = hulls.owner.slot_nodes(slot.rig, 0).unwrap();
            let w = &nodes[5 * n::STRIDE + n::WORLD..];
            [w[8], w[9], w[10]]
        };
        assert!((cannon_fwd[0] - turn.sin()).abs() < 1e-5 && (cannon_fwd[2] - turn.cos()).abs() < 1e-5,
            "turret barrel must aim along turn={turn}: fwd={cannon_fwd:?}");
        push_shot(&mut receiver, 2004, 241., json!({
            "kind": "shot", "ownerId": 98, "ownerGeneration": 1,
            "mountId": other_key.0, "mountGeneration": other_key.1,
            "seat": 1, "channel": 0, "weaponId": 12
        }));
        for (dt_ticks, frac) in [(0, 1.0), (5, 2.0 / 3.0), (10, 1.0 / 3.0), (15, 0.0)] {
            step(&mut hulls, &mut receiver, (241 + dt_ticks) as f64, turn);
            let now_world = world_pos(&hulls, other_key, 5);
            let travel = -((now_world[0] - rest_world[0]) * cannon_fwd[0]
                + (now_world[1] - rest_world[1]) * cannon_fwd[1]
                + (now_world[2] - rest_world[2]) * cannon_fwd[2]);
            let expected = 0.75 * frac;
            assert!((travel - expected).abs() < 1e-5, "turned turret dt={dt_ticks}: got {travel}, expected {expected}");
        }
    }

    #[test]
    fn a_2005_recoil_without_a_named_barrel_moves_nothing() {
        let weapon = json!({"aimers": [{"bone": 3}, {"bone": 5}]});
        let muzzle = |barrel: i32| json!({"fireNode": 9, "sourceAimer": 0, "barrel": barrel, "rest": [0., 0., 0.], "recoil": 0.4});
        let recoil = |barrel, swbf2| kicking_barrel(&weapon, &muzzle(barrel), 6, swbf2).map(|m| (m["barrel"].as_i64(), m["recoil"].as_f64()));
        assert_eq!(recoil(3, true), Some((Some(2), Some(0.))), "the aimer's own node");
        assert_eq!(recoil(3, false), Some((Some(2), Some(0.4))), "2004 names it");
        assert_eq!(recoil(4, true), Some((Some(3), Some(0.4))), "a barrel of its own");
        assert_eq!(recoil(0, true), None, "the root is no barrel");
        assert_eq!(recoil(7, true), None, "a node past the bones");
        assert!(kicking_barrel(&weapon, &json!({"barrel": 4, "rest": null}), 6, true).is_none());
    }

    #[test]
    #[ignore = "requires prepared Battlefront (2004) in BFE_SWBF1_PREPARED and Battlefront II (2005) in BFE_SWBF2_PREPARED"]
    fn prepared_bf1_and_bf2_vehicle_barrels_recoil_to_authored_distance_and_time() {
        use bfe_content_native::BattleContent;
        use crate::scene::{Scene, TextureOptions};
        let textures = TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let bf1_root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF1_PREPARED").expect("BFE_SWBF1_PREPARED"));
        let bf2_root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));

        let check_content = |label: &str, content: &BattleContent, want_class: &str| {
            let defs = content.defs().expect("defs");
            let class = defs.vehicles.iter()
                .find(|c| defs.names.text(c.name).eq_ignore_ascii_case(want_class))
                .unwrap_or_else(|| panic!("{label}: missing vehicle {want_class}"));
            let t = &content.content.vehicle_templates[class.template.expect("template")];
            let bone_count = bfe_content::derived::rig_bones(&t.rig).len();
            let mut class_json = authored_json(&class.record);
            if let Some(pairs) = swbf2_unit_pairs(content, defs.names.text(class.name)) {
                overlay_swbf2_walker_cameras(&pairs, &mut class_json);
            }
            let records = rig_records(t, class, class_json).expect("rig_records");
            let nodes = records["nodes"].as_array().unwrap();
            let bones: Vec<_> = nodes[1..1 + bone_count].iter().map(|node| {
                let p = node["pose"].as_array().unwrap();
                json!({"parent":node["parent"].as_i64().unwrap_or(-1)-1,"position":&p[..3],"quaternion":&p[3..7],"scale":&p[7..10],"bind":[p[3],p[4],p[5],p[6],p[0],p[1],p[2]]})
            }).collect();
            let mut seats = Vec::new();
            let mut seat_kicks = Vec::new();
            let mut kick_cursor = 0usize;
            // (seat_idx, weapon_idx, muzzle_idx, kick_idx, bone_idx, recoil)
            let mut authored = Vec::new();
            for (si, s) in records["seats"].as_array().unwrap().iter().enumerate() {
                let v = &s["view"];
                let mut weapons = Vec::new();
                let mut muzzles = Vec::new();
                let mut weapon_kicks = Vec::new();
                for (wi, w) in s["weapons"].as_array().unwrap().iter().enumerate() {
                    let mut a = w["aimers"].as_array().unwrap().clone();
                    for a in &mut a {
                        a["bone"] = json!(a["bone"].as_i64().unwrap_or(0) - 1);
                        a["yaw"] = json!(0);
                        a["pitch"] = json!(0);
                    }
                    weapons.push(a);
                    let mut mk = Vec::new();
                    for (mi, m) in w["muzzles"].as_array().unwrap().iter().enumerate() {
                        let kick = kicking_barrel(w, m, bone_count, label == "BF2").map(|m| {
                            authored.push((si, wi, mi, kick_cursor, m["barrel"].as_i64().unwrap() as usize, m["recoil"].as_f64().unwrap_or(0.)));
                            muzzles.push(m);
                            kick_cursor += 1;
                            kick_cursor - 1
                        });
                        mk.push(kick);
                    }
                    weapon_kicks.push(mk);
                }
                seat_kicks.push(weapon_kicks);
                seats.push(json!({"turret":v["turret"].as_i64().unwrap_or(0)-1,"up":v["up"],"yawFactor":v["yawFactor"],"pitchFactor":v["pitchFactor"],"weapons":weapons,"muzzles":muzzles,"rider":{"node":v["rider"]["node"].as_i64().unwrap_or(-1),"turnRate":v["turnRate"],"pitchLimits":v["pitchLimits"],"yawLimits":v["yawLimits"],"wrap":v["wrapYaw"]}}));
            }
            let rest_nodes: Vec<_> = nodes[1 + bone_count..].iter().map(|node| {
                let p = node["pose"].as_array().unwrap();
                json!({"parent":node["parent"],"position":&p[..3],"quaternion":&p[3..7],"scale":&p[7..10],"skinned":false})
            }).collect();
            let descriptor = json!({"bones":bones,"yxz":true,"hasPose":false,"poseRoot":-1,"flying":false,"creature":false,"gearRoot":-1,"flight":null,"legs":null,"seats":seats,"wheels":[],"nodes":rest_nodes,"deathSpan":0,"sourceHeight":1.0,"sourceAnimal":false});
            let inverses: Vec<[f64; 16]> = array(&records["inverses"]).unwrap();
            let guns: Vec<Vec<SeatGun>> = records["seats"].as_array().unwrap().iter().enumerate().map(|(i, s)| {
                let seat = class.seats.get(i);
                let settings = seat.and_then(|s| s.record.get("settings"));
                s["weapons"].as_array().unwrap().iter().enumerate().map(|(j, w)| {
                    let source = seat.and_then(|s| s.weapons.get(j));
                    let channel = source
                        .and_then(|w| w.get("def").and_then(|d| d.get("channel")).or_else(|| w.get("channel")))
                        .and_then(bfe_content::Value::as_f64)
                        .map_or(j, |c| c as usize);
                    let weapon_id = seat
                        .and_then(|s| s.weapon_ids.get(j).copied().flatten())
                        .map_or(0, usize::from);
                    SeatGun::from_rig(w, source, settings, &nodes[..=bone_count], &seat_kicks[i][j], channel, weapon_id)
                }).collect()
            }).collect();
            let weapon_count = guns.iter().map(Vec::len).sum();
            let (collision, world) = test_collision();
            let mut owner = Box::new(Vehicles::new());
            let rig = owner.add_rig(array(&descriptor).unwrap());
            let model = Model {
                class_hash: 1, belts: Vec::new(), turret_seats: vec![(None, 2.); seats.len()], guns, kick_count: kick_cursor,
                weapon_count, rows: Vec::new(), culled: Vec::new(),
                inverses: inverses.into_iter().map(|elements| Matrix4 { elements }).collect(),
                walk_length: 0., views: Vec::new(), bounds: [-2., 0., -2., 2., 3., 2.], contact: None,
                flying: false, keep_guns: false, walking: false, bike: false, max_speed: 10., camera_blend: 0.,
                seats: seats.len(), tow_node: None, has_tow: false, rider: Vec::new(), hover: 0.,
                death_span: 0., fx: None, feet: None, walker_body: None,
            };
            let inv_count = model.inverses.len();
            let mut hulls = Hulls {
                owner, hidden: None, mounts: Box::default(), preview: Box::default(), seat_yaw: None,
                epoch: 0., models: vec![model], classes: vec![None, Some(0)],
                slots: vec![Slot {
                    rig, model: 0, identity: None, active: false, skin: vec![0.; inv_count * 16], dying: false,
                    velocity: [0.; 3], flight_frame: [0., 0., 0., 1.], health: 100., boosting: false,
                    kicks: vec![f64::NAN; kick_cursor], pending_kicks: Vec::with_capacity(PENDING_KICKS),
                    next_barrels: vec![0; weapon_count], posed: false, feet: None, foot_generation: 0, travel: Default::default(),
                    walk: [0.; 2], cable: None,
                }],
                bound: Index::new(8), visible: 0, refused: 0, census: false, census_tick: 0,
                collision: collision.clone(), world, bodies: Vec::new(),
                feet: bfe_presentation::feet::Feet::default(), sound_turrets: Vec::new(),
                mounted_feedback: Default::default(), water: None,
            };
            let fleet = Fleet::empty_for_test(&mut collision.borrow_mut(), world);
            let mut fx = HullEffects::default();
            let history = History::default();
            let targets = Vec::new();
            let sight = MountedSight::for_test(&history, &collision, world, 10, &targets);
            let mut receiver = Receiver::new(Value::Null);
            receiver.own.id = 10.;
            receiver.own.generation = 1.;
            let key = (50u32, 1u32);
            let mut step = |hulls: &mut Hulls, receiver: &mut Receiver, tick: f64| {
                receiver.set_test_row(0, vehicle_row(key.0, key.1, [0.; 3], 0.));
                hulls.frame(receiver, tick, 1. / 60., &fleet, &mut fx, &sight);
                receiver.publications.clear();
            };
            let skin_delta = |hulls: &Hulls, bone: usize, rest_skin: [f64; 3], fwd: [f64; 3]| -> f64 {
                let s = &hulls.slots[0].skin[bone * 16..];
                -((s[12] as f64 - rest_skin[0]) * fwd[0]
                    + (s[13] as f64 - rest_skin[1]) * fwd[1]
                    + (s[14] as f64 - rest_skin[2]) * fwd[2])
            };
            let mut tick = 60.0;
            let mut serial = 1u32;
            let mut verified = 0usize;
            for &(si, wi, mi, _kick_idx, bone, recoil) in &authored {
                if recoil <= 0.0 {
                    continue;
                }
                step(&mut hulls, &mut receiver, tick);
                let (rest_skin, fwd, fire_pos, weapon_id, channel) = {
                    let nodes = hulls.owner.slot_nodes(rig, 0).unwrap();
                    let w = &nodes[(bone + 1) * n::STRIDE + n::WORLD..][..16];
                    let s = &hulls.slots[0].skin[bone * 16..];
                    let g = &hulls.models[0].guns[si][wi];
                    let fp = g.muzzles[mi].0;
                    let fpw = &nodes[fp * n::STRIDE + n::WORLD..][..16];
                    (
                        [s[12] as f64, s[13] as f64, s[14] as f64],
                        [w[8], w[9], w[10]],
                        [fpw[12], fpw[13], fpw[14]],
                        g.weapon_id,
                        g.channel,
                    )
                };
                // Fire through authoritative replicated shot event (remote / online path) and measure
                // skin matrix travel over 0.30 s against authored BarrelRecoil and 0.25 s decay.
                tick += 1.0;
                serial += 1;
                push_shot(&mut receiver, serial, tick, json!({
                    "kind": "shot", "ownerId": 99, "ownerGeneration": 1,
                    "mountId": key.0, "mountGeneration": key.1,
                    "seat": si, "channel": channel, "weaponId": weapon_id, "position": fire_pos
                }));
                for step_i in [0, 3, 6, 9, 12, 15, 18] {
                    let dt = step_i as f64 / 60.;
                    step(&mut hulls, &mut receiver, tick + step_i as f64);
                    let travel = skin_delta(&hulls, bone, rest_skin, fwd);
                    let expected = recoil * (1.0 - 4.0 * dt).max(0.0);
                    assert!(
                        (travel - expected).abs() < 1e-4,
                        "{label}/{want_class} s{si}w{wi}m{mi} (recoil={recoil}) dt={dt:.4}: got {travel:.6}, expected {expected:.6}"
                    );
                }
                tick += 30.0;
                verified += 1;
            }
            // Its chin guns give a recoil but name no barrel in Battlefront II.
            if label == "BF2" && want_class == "imp_walk_atat" {
                assert_eq!(verified, 0, "chin guns stay still");
                return;
            }
            println!("RECOIL {label} {want_class}: verified {verified} recoiling barrels through Hulls::frame skin matrices (authored BarrelRecoil, 0.25s decay)");
            assert!(verified > 0);
        };

        let load_bf1 = |map: &str, query: &str| {
            let (mut loader, id) = bfe_content_native::Loader::for_map(&bf1_root, map);
            loader.compressed = false;
            loader.load(id, query).unwrap_or_else(|e| panic!("bf1 {map}: {e}"))
        };
        let bf1 = load_bf1("nab2", "map=nab2&era=cw&mode=con&seed=1");
        check_content("BF1", &bf1, "cis_hover_aat");
        check_content("BF1", &bf1, "rep_hover_fightertank");
        let bf1_hoth = load_bf1("hot1", "map=hot1&era=gcw&mode=con&seed=1");
        check_content("BF1", &bf1_hoth, "imp_walk_atst_snow");
        check_content("BF1", &bf1_hoth, "imp_walk_atat");
        let bf2 = Scene::online_content_swbf2(&bf2_root, "myg1", "?map=myg1&era=cw&mode=con&seed=1", textures, None).expect("bf2 myg1");
        check_content("BF2", &bf2, "cis_hover_aat");
        check_content("BF2", &bf2, "rep_hover_fightertank");
        let bf2_hoth = Scene::online_content_swbf2(&bf2_root, "hot1", "?map=hot1&era=gcw&mode=con&seed=1", textures, None).expect("bf2 hot1");
        check_content("BF2", &bf2_hoth, "imp_walk_atst_snow");
        check_content("BF2", &bf2_hoth, "imp_walk_atat");
    }
}
