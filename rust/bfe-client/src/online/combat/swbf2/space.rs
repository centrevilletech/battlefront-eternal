//! Local space observations use the same mission bindings as replicated combat.
use super::{
    rounds::{MeshFlash, Muzzle, Rounds, ShotAdmission},
    Burst, EffectBody, RoundClass, Shot,
};
use crate::local::space::{Aim, Frame, History, Hull};
use crate::local::flight_view::OwnSpaceOverride;
use crate::online::{
    combat::Combat,
    ship_gun::{Placed, Reports, ShipGun},
    turrets::{TurretMuzzle, Turrets},
};
use audio_control::swbf2::zero_hash;
use bfe_content::Value;
use bfe_content_native::{
    effects::enhanced_ordnance::{BLAST as ENHANCED_BLAST, TRAIL as ENHANCED_TRAIL},
    BattleContent,
};
use bfe_sim::space::{
    combat::EmittingBody,
    observations::{Contact, Round},
};
use std::collections::{BTreeMap, VecDeque};
use three::{Quaternion, Vector3};

struct Weapon {
    linear: Option<RoundClass>,
    tracer: Option<RoundClass>,
    flash: Option<usize>,
    muzzle: Muzzle,
    trails: Vec<usize>,
    /// With Enhanced rockets: the trails its rounds fly with instead (the bomb's glowing
    /// orb), and the extras its explosion plays with its own.
    enhanced_trails: Vec<usize>,
    enhanced_blast: Option<usize>,
    /// The class hash of a round drawn as a mounted body.
    mount: Option<u32>,
    /// The combat style of a round class that names its own model (GeometryName): the round
    /// is drawn as that model where it flies.
    model: Option<usize>,
    impact: [Option<usize>; 3],
    explosion: Option<usize>,
    expire_explosion: Option<usize>,
}

impl Weapon {
    /// What a hit plays: the struck surface's effect and the round's explosion. Most flight
    /// guns name an explosion that harms nothing, only to be seen.
    fn strike(&self, hit: &Contact) -> [Option<usize>; 2] {
        let surface = if hit.shield { 2 } else { usize::from(hit.rigid) };
        [self.impact[surface], self.explosion]
    }
}

struct Trail {
    serial: u64,
    group: usize,
    handle: u32,
    seen: bool,
}

enum AnchorTarget {
    Fighter {
        hull: u32,
        generation: u32,
        local_origin: [f64; 3],
        local_dir: [f64; 3],
    },
    Turret {
        building: u32,
        barrel: Option<u32>,
        launch_yaw: f64,
        launch_pitch: f64,
        launch_origin: [f64; 3],
        launch_dir: [f64; 3],
        local_dir: [f64; 3],
        bound: bool,
    },
}

struct BeamAnchor {
    serial: [u32; 2],
    target: AnchorTarget,
}

#[derive(Default)]
struct Counts {
    bolts: u32,
    tracers: u32,
    rockets: u32,
    impacts: u32,
    blasts: u32,
    deaths: u32,
}

pub(crate) struct SpaceEffects {
    weapons: BTreeMap<u32, Weapon>,
    destruction: BTreeMap<u32, usize>,
    hull_lives: Vec<Option<u32>>,
    /// Where each craft last rested on a deck, for its Enhanced deck effect.
    rests: Vec<Option<Rest>>,
    rocket_lives: Vec<(u64, u32)>,
    last_hull_tick: Option<u32>,
    trails: Vec<Trail>,
    beam_anchors: Vec<BeamAnchor>,
    /// The last shot shown of the player's own ship gun, and which of them the
    /// server's recent rounds are.
    own_shown: Reports,
    own_rounds: VecDeque<(u32, u32)>,
    last: Option<u32>,
    counts: Counts,
    /// The rocketEffects setting, as the combat frame last said.
    enhanced: bool,
    trace: Option<std::io::BufWriter<std::fs::File>>,
}

/// Metres from a point along a direction to the first surface within a reach, or to
/// the first that stops a shot.
pub(crate) type Cast<'a> = &'a mut dyn FnMut([f64; 3], [f64; 3], f64, bool) -> Option<f64>;

/// Beyond any ship gun's range.
const OWN_SHOT_REACH: f64 = 3000.;

/// The serial bit of a round of the player's own ship gun: the server's end below it.
const OWN_SHOT: u32 = 40;

/// A finished round clips a live beam or fast bolt only when it struck something.
/// A missed instant beam retires on launch without advancing past its origin.
fn finish_position(round: &Round) -> Option<[f64; 3]> {
    round.contact.map(|_| round.position)
}

const IDENTITY_BASIS: [[f64; 3]; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize_or_z(v: [f64; 3]) -> [f64; 3] {
    let mag = dot3(v, v).sqrt();
    if mag.is_finite() && mag > 1e-9 {
        [v[0] / mag, v[1] / mag, v[2] / mag]
    } else {
        [0., 0., 1.]
    }
}

fn short_arc_lerp(previous: f64, current: f64, alpha: f64) -> f64 {
    let delta = current - previous;
    previous + alpha * delta.sin().atan2(delta.cos())
}

fn apply_basis(v: [f64; 3], basis: [[f64; 3]; 3]) -> [f64; 3] {
    std::array::from_fn(|k| basis[0][k] * v[0] + basis[1][k] * v[1] + basis[2][k] * v[2])
}

fn project_into_basis(v: [f64; 3], basis: [[f64; 3]; 3]) -> [f64; 3] {
    [dot3(v, basis[0]), dot3(v, basis[1]), dot3(v, basis[2])]
}

/// Orthonormal world basis of a space turret aimed at `(yaw, pitch)`: `root * R_y(yaw) * R_x(-pitch)`.
fn turret_aim_basis(root: [[f64; 3]; 3], yaw: f64, pitch: f64) -> [[f64; 3]; 3] {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let lx = [cy, 0., -sy];
    let ly = [-sy * sp, cp, -cy * sp];
    let lz = [sy * cp, sp, cy * cp];
    [
        apply_basis(lx, root),
        apply_basis(ly, root),
        apply_basis(lz, root),
    ]
}

fn beam_anchor(frame: &Frame, round: &Round, serial: [u32; 2]) -> Option<BeamAnchor> {
    let mag = dot3(round.initial_velocity, round.initial_velocity).sqrt();
    if !mag.is_finite() || mag <= 0. || !round.origin.iter().all(|v| v.is_finite()) {
        return None;
    }
    let launch_dir = [
        round.initial_velocity[0] / mag,
        round.initial_velocity[1] / mag,
        round.initial_velocity[2] / mag,
    ];
    match round.emitter? {
        EmittingBody::Fighter { index, generation } => {
            let hull = frame
                .hulls
                .iter()
                .find(|h| h.id == index && h.generation == generation)?;
            let [qx, qy, qz, qw] = hull.current.rotation;
            let mut inv = Quaternion::new(qx, qy, qz, qw);
            inv.conjugate();
            let mut local_origin = Vector3::new(
                round.origin[0] - hull.current.position[0],
                round.origin[1] - hull.current.position[1],
                round.origin[2] - hull.current.position[2],
            );
            local_origin.apply_quaternion(&inv);
            let mut local_dir = Vector3::new(launch_dir[0], launch_dir[1], launch_dir[2]);
            local_dir.apply_quaternion(&inv);
            local_dir.normalize();
            Some(BeamAnchor {
                serial,
                target: AnchorTarget::Fighter {
                    hull: index as u32,
                    generation,
                    local_origin: [local_origin.x, local_origin.y, local_origin.z],
                    local_dir: [local_dir.x, local_dir.y, local_dir.z],
                },
            })
        }
        EmittingBody::Building { index, .. } => {
            let [launch_yaw, launch_pitch] = frame
                .turrets
                .binary_search_by_key(&index, |t| t.building)
                .ok()
                .map_or([0., 0.], |i| frame.turrets[i].current);
            Some(BeamAnchor {
                serial,
                target: AnchorTarget::Turret {
                    building: index as u32,
                    barrel: round.barrel.map(|b| b as u32),
                    launch_yaw,
                    launch_pitch,
                    launch_origin: round.origin,
                    launch_dir,
                    local_dir: [0., 0., 1.],
                    bound: false,
                },
            })
        }
    }
}

pub(in crate::online) trait SpaceShotSink {
    fn observe_flash(&mut self, flash: MeshFlash);
    fn observe_shot(&mut self, shot: Shot) -> bool;
    fn has_beam(&self, serial: [u32; 2]) -> bool;
    fn finish_live(&mut self, serial: [u32; 2], tick: f64, at: Option<[f64; 3]>);
    fn move_beam(&mut self, serial: [u32; 2], position: [f64; 3], direction: [f64; 3]) -> bool;
    fn observe_burst(&mut self, burst: Burst);
}

impl SpaceShotSink for Combat {
    fn observe_flash(&mut self, flash: MeshFlash) {
        if let Some(fx) = &mut self.mission_effects {
            if fx.barrel_flashes.len() < fx.barrel_flashes.capacity() {
                fx.barrel_flashes.push((None, flash));
            } else {
                fx.refused = fx.refused.saturating_add(1);
            }
        }
    }
    fn observe_shot(&mut self, shot: Shot) -> bool {
        self.observe_mission_shot(shot, true)
    }
    fn has_beam(&self, serial: [u32; 2]) -> bool {
        self.mission_effects
            .as_ref()
            .is_some_and(|fx| fx.rounds.has_beam(serial))
    }
    fn finish_live(&mut self, serial: [u32; 2], tick: f64, at: Option<[f64; 3]>) {
        if let Some(fx) = &mut self.mission_effects {
            fx.rounds.finish_live_words(serial, tick, at);
        }
    }
    fn move_beam(&mut self, serial: [u32; 2], position: [f64; 3], direction: [f64; 3]) -> bool {
        self.mission_effects
            .as_mut()
            .is_some_and(|fx| fx.rounds.move_beam(serial, position, direction))
    }
    fn observe_burst(&mut self, burst: Burst) {
        if let Some(fx) = &mut self.mission_effects {
            fx.observe(burst);
        }
    }
}

struct RoundsSink {
    #[cfg(test)]
    flash: Option<MeshFlash>,
    rounds: Rounds,
    next_serial: u32,
    refused: u32,
}

impl SpaceShotSink for RoundsSink {
    fn observe_flash(&mut self, _flash: MeshFlash) {
        #[cfg(test)]
        { self.flash = Some(_flash); }
    }
    fn observe_shot(&mut self, shot: Shot) -> bool {
        match self.rounds.observe_shot(&mut self.next_serial, shot, true) {
            ShotAdmission::Accepted { .. } => true,
            ShotAdmission::Ignored => false,
            ShotAdmission::Refused => {
                self.refused = self.refused.saturating_add(1);
                false
            }
        }
    }
    fn has_beam(&self, serial: [u32; 2]) -> bool {
        self.rounds.has_beam(serial)
    }
    fn finish_live(&mut self, serial: [u32; 2], tick: f64, at: Option<[f64; 3]>) {
        self.rounds.finish_live_words(serial, tick, at);
    }
    fn move_beam(&mut self, serial: [u32; 2], position: [f64; 3], direction: [f64; 3]) -> bool {
        self.rounds.move_beam(serial, position, direction)
    }
    fn observe_burst(&mut self, _burst: Burst) {}
}

fn anchor_pose(hull: &Hull, alpha: f64, local_origin: [f64; 3], local_dir: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let [px, py, pz, pw] = hull.previous.rotation;
    let [cx, cy, cz, cw] = hull.current.rotation;
    let mut q = Quaternion::new(px, py, pz, pw);
    q.slerp(&Quaternion::new(cx, cy, cz, cw), alpha);
    let mut offset = Vector3::new(local_origin[0], local_origin[1], local_origin[2]);
    offset.apply_quaternion(&q);
    let mut dir = Vector3::new(local_dir[0], local_dir[1], local_dir[2]);
    dir.apply_quaternion(&q);
    dir.normalize();
    let pos: [f64; 3] = std::array::from_fn(|i| {
        hull.previous.position[i] + alpha * (hull.current.position[i] - hull.previous.position[i])
    });
    (
        [pos[0] + offset.x, pos[1] + offset.y, pos[2] + offset.z],
        [dir.x, dir.y, dir.z],
    )
}

fn first<'a>(fields: &'a Value, key: &str) -> Option<&'a str> {
    fields.get(key)?.at(0)?.as_str()
}

fn section_class<'a>(section: &'a bfe_content::Object, name: &str) -> Option<&'a Value> {
    section
        .get(name)
        .or_else(|| section.entries().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
}

fn class_prop<'a>(cls: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let pairs = cls.get("properties")?.as_array()?;
    for want in keys {
        for pair in pairs {
            let Some(arr) = pair.as_array() else { continue };
            if arr.len() >= 2 && arr[0].as_str().is_some_and(|k| k.eq_ignore_ascii_case(want)) {
                let Some(val) = arr[1].as_str().filter(|s| !s.is_empty()) else { continue };
                return Some(val);
            }
        }
    }
    None
}

fn inherited_class_prop<'a>(section: &'a bfe_content::Object, start: &str, keys: &[&str]) -> Option<&'a str> {
    let mut cur = start;
    for _ in 0..16 {
        let cls = section_class(section, cur)?;
        if let Some(val) = class_prop(cls, keys) {
            return Some(val);
        }
        let base = cls.get("base").and_then(Value::as_str).unwrap_or("");
        if base.is_empty() || base.eq_ignore_ascii_case(cur) {
            break;
        }
        cur = base;
    }
    None
}

fn collect_destruction_effects(
    links: &bfe_content::Object,
    map_classes: Option<&Value>,
    binding: &dyn Fn(&str) -> Option<usize>,
    effect_names: &[(String, usize)],
) -> BTreeMap<u32, usize> {
    let mut destruction = BTreeMap::new();
    for (key, fields) in links.entries() {
        let Some(name) = key.strip_prefix("entc/") else { continue };
        let Some(class) =
            first(fields, "ExplosionDestruct").or_else(|| first(fields, "ExplosionName"))
        else {
            continue;
        };
        if let Some(group) = binding(class) {
            destruction.insert(zero_hash(name), group);
        }
    }
    if let Some(entc) = map_classes.and_then(|mc| mc.get("entc")).and_then(Value::as_object) {
        let expc = map_classes.and_then(|mc| mc.get("expc")).and_then(Value::as_object);
        for (name, _) in entc.entries() {
            let hash = zero_hash(name);
            if destruction.contains_key(&hash) {
                continue;
            }
            let Some(exp_name) =
                inherited_class_prop(entc, name, &["ExplosionDestruct", "8a323f32", "ExplosionName"])
            else {
                continue;
            };
            let group = binding(&format!("expc/{exp_name}")).or_else(|| {
                let eff = inherited_class_prop(expc?, exp_name, &["Effect"])?;
                effect_names
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(eff))
                    .map(|(_, g)| *g)
            });
            if let Some(group) = group {
                destruction.insert(hash, group);
            }
        }
    }
    destruction
}

/// The 2005 game runs a craft's ThrustEffect from take-off through flight and
/// landing, at any speed, and stops it only on the deck (or with the craft).
fn engine_burns(state: bfe_sim::space::flight::SpaceFlightState) -> bool {
    state != bfe_sim::space::flight::SpaceFlightState::Landed
}

/// The Enhanced idle shimmer: a craft resting on a deck with its pilot aboard
/// has its engines warm.
fn engine_idles(state: bfe_sim::space::flight::SpaceFlightState, piloted: bool) -> bool {
    piloted && state == bfe_sim::space::flight::SpaceFlightState::Landed
}

/// How far down the Enhanced deck effect looks for a surface under a craft.
pub(crate) const DECK_REACH: f64 = 12.;

/// The Enhanced deck effect under a craft: how hard it blows (0 to 1), whether
/// the lift jets burn, and the surface's distance below. Full on the deck while
/// taking off or landing, thinning out to nothing 10 m up; a lighter blow while
/// flying slowly within 6 m of a surface. `probe` casts only for those craft.
fn deck_blast(state: bfe_sim::space::flight::SpaceFlightState, speed: f64, probe: impl FnOnce() -> Option<f64>) -> (f64, bool, f64) {
    use bfe_sim::space::flight::SpaceFlightState as S;
    let lifting = matches!(state, S::TakingOff | S::Landing);
    if !lifting && !(state == S::Flying && speed < 40.) {
        return (0., false, f64::INFINITY);
    }
    let Some(ground) = probe().filter(|d| d.is_finite() && *d >= 0.) else { return (0., false, f64::INFINITY) };
    let deck = if lifting {
        (1. - (ground - 2.).max(0.) / 8.).clamp(0., 1.)
    } else {
        0.45 * (1. - ground / 6.).clamp(0., 1.) * (1. - speed / 40.).clamp(0., 1.)
    };
    (deck, lifting, ground)
}

/// Where a craft rested on a deck: its origin there, and how far below the deck
/// the surface probe reached at that spot (a hangar deck the probe sees through).
#[derive(Clone, Copy)]
struct Rest {
    at: [f64; 3],
    below: f64,
}

/// The deck under a craft taking off, landing or hovering: the deck it rested on
/// when it is near (just under its resting origin), else the probe's surface
/// lifted by what the probe missed at its last rest, else the probe's surface.
/// Records the rest while the craft sits landed (one cast as it settles).
fn deck_from_rest(
    state: bfe_sim::space::flight::SpaceFlightState,
    at: [f64; 3],
    speed: f64,
    rest: &mut Option<Rest>,
    probe: &mut dyn FnMut([f64; 3]) -> Option<f64>,
) -> (f64, bool, f64) {
    use bfe_sim::space::flight::SpaceFlightState as S;
    if state == S::Landed {
        if rest.is_none_or(|r| r.at != at) {
            let deck = at[1] - 0.25;
            let below = probe(at).map_or(0., |d| (deck - (at[1] - d)).max(0.));
            *rest = Some(Rest { at, below });
        }
        return (0., false, f64::INFINITY);
    }
    deck_blast(state, speed, || {
        let near = rest.filter(|r| (r.at[0] - at[0]).hypot(r.at[2] - at[2]) < 6.);
        match near {
            Some(r) => Some((at[1] - (r.at[1] - 0.25)).max(0.)),
            None => probe(at).map(|d| (d - rest.map_or(0., |r| r.below)).max(0.)),
        }
    })
}

/// Where the fleet draws a craft this display frame: between its two snapshots at
/// the display's blend, or the own craft where its prediction puts it.
fn drawn_pose(h: &Hull, alpha: f64, own: Option<&OwnSpaceOverride>) -> ([f64; 3], [f64; 4]) {
    let pose = match own {
        Some(&OwnSpaceOverride::Pilot { fighter_id, matrix, .. }) if fighter_id == h.id => matrix,
        _ => h.previous.matrix(&h.current, alpha),
    };
    let (mut position, mut rotation, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
    pose.decompose(&mut position, &mut rotation, &mut scale);
    ([position.x, position.y, position.z], [rotation.x, rotation.y, rotation.z, rotation.w])
}

fn rotation(velocity: [f64; 3]) -> [f64; 4] {
    let [x, y, z] = velocity;
    let mut dir = Vector3::new(x, y, z);
    dir.normalize();
    let mut q = Quaternion::default();
    q.set_from_unit_vectors(&Vector3::new(0., 0., 1.), &dir);
    [q.x, q.y, q.z, q.w]
}

impl SpaceEffects {
    pub(crate) fn new(
        content: &BattleContent,
        combat: &mut Combat,
    ) -> Result<Option<Self>, String> {
        let Some(fx) = &mut combat.mission_effects else {
            return Ok(None);
        };
        let pack = content.visual_effects();
        let Some(links) = pack.get("links").and_then(Value::as_object) else {
            return Ok(None);
        };
        let explosion = |fields: &Value| {
            let class =
                first(fields, "ExplosionDestruct").or_else(|| first(fields, "ExplosionName"))?;
            fx.binding(class, "Effect", 0)
        };
        let expire_explosion = |fields: &Value| {
            let class = first(fields, "ExplosionExpire")?;
            fx.binding(class, "Effect", 0)
        };
        let defs = content.defs()?;
        // The style the battle's combat drawing admitted for a round class, when that
        // class names a model it could load.
        let model = |round: &str| {
            let class = round.strip_prefix("ordc/")?;
            let id = defs.registry.combat.iter().position(|(_, def)| {
                def.get("class").and_then(Value::as_str).is_some_and(|c| c.eq_ignore_ascii_case(class))
            })?;
            let style = combat.definitions.get(id + 1).copied().flatten()?;
            combat.styles.get(style)?.model.as_ref().map(|_| style)
        };
        // Enhanced rockets: the groups made, when the pack was read, from a round's own trail
        // and explosion effects (enhanced_ordnance.rs), found by their names.
        let enhanced = |prefix: &str, name: &str| {
            let wanted = format!("{prefix}{name}");
            combat.effect_names.iter().find(|(n, _)| n.eq_ignore_ascii_case(&wanted)).map(|(_, group)| *group)
        };
        let named = |owner: &str, property: &str| -> Vec<String> {
            let list = pack.get("bindings").and_then(|b| b.get(owner)).and_then(|v| v.get(property));
            list.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
        };
        let mut weapons = BTreeMap::new();
        let destruction = collect_destruction_effects(
            links,
            content.content.battle.swbf2.as_ref().and_then(|s| s.map_admission.map_classes.as_ref()),
            &|owner| fx.binding(owner, "Effect", 0),
            &combat.effect_names,
        );
        for (key, fields) in links.entries() {
            let Some(name) = key.strip_prefix("wpnc/") else {
                continue;
            };
            let Some(round) = first(fields, "OrdnanceName") else {
                continue;
            };
            let mut trails = Vec::new();
            let bindings = pack.get("bindings").and_then(|v| v.get(round));
            for property in ["OrdnanceEffect", "TrailEffect"] {
                let count = bindings
                    .and_then(|v| v.get(property))
                    .and_then(Value::as_array)
                    .map_or(0, |v| v.len());
                trails.extend((0..count).filter_map(|i| fx.binding(round, property, i)));
            }
            let mount = round.strip_prefix("entc/").and_then(|class| {
                pack.get("mounts")?.get(class)?.get("maxHealth")?.as_f64()?;
                fx.mount_class(class)?;
                Some(bfe_content::zero_hash::fnv1a(class))
            });
            let impact = fx.binding(round, "ImpactEffect", 0);
            let enhanced_trails = ["OrdnanceEffect", "TrailEffect"]
                .iter()
                .flat_map(|property| named(round, property))
                .filter_map(|trail| enhanced(ENHANCED_TRAIL, &trail))
                .collect();
            let enhanced_blast = links
                .get(round)
                .and_then(|fields| first(fields, "ExplosionDestruct").or_else(|| first(fields, "ExplosionName")))
                .and_then(|class| named(class, "Effect").first().and_then(|effect| enhanced(ENHANCED_BLAST, effect)));
            weapons.insert(
                zero_hash(name),
                Weapon {
                    linear: fx.round(key, 0),
                    tracer: fx.secondary_round(key, 0),
                    flash: fx.binding(key, "MuzzleFlashEffect", 0),
                    muzzle: Muzzle::read(pack, key),
                    trails,
                    enhanced_trails,
                    enhanced_blast,
                    model: mount.is_none().then(|| model(round)).flatten(),
                    mount,
                    impact: [
                        impact,
                        fx.binding(round, "ImpactEffectRigid", 0).or(impact),
                        fx.binding(round, "ImpactEffectShield", 0).or(impact),
                    ],
                    explosion: links.get(round).and_then(explosion),
                    expire_explosion: links.get(round).and_then(expire_explosion),
                },
            );
        }
        let limit = bfe_sim::space::combat::MAX_SPACE_PROJECTILES;
        fx.rounds.reserve_live(limit);
        combat.space_models.reserve(limit);
        let trace = std::env::var_os("BFE_DEV_SWBF2_FX_TRACE")
            .map(std::fs::File::create)
            .transpose()
            .map_err(|e| e.to_string())?
            .map(std::io::BufWriter::new);
        Ok(Some(Self {
            weapons,
            destruction,
            hull_lives: Vec::new(),
            rests: Vec::new(),
            rocket_lives: Vec::with_capacity(limit),
            last_hull_tick: None,
            trails: Vec::with_capacity(limit * 4),
            beam_anchors: Vec::with_capacity(limit),
            own_shown: Reports::default(),
            own_rounds: VecDeque::with_capacity(64),
            last: None,
            counts: Counts::default(),
            enhanced: false,
            trace,
        }))
    }

    pub(crate) fn reserve_fleet(&mut self, slots: usize) {
        self.hull_lives.resize(slots, None);
        self.rests.resize(slots, None);
    }

    /// Lives and retirements, one fixed step at a time up to the frame drawn.
    fn fleet_step(&mut self, frame: &Frame, fx: &mut super::MissionEffects) {
        // The publisher visits live hulls in slot order. Missing slots have retired.
        let mut hulls = frame.hulls.iter().peekable();
        for (slot, previous) in self.hull_lives.iter_mut().enumerate() {
            let hull = hulls.next_if(|h| h.id == slot);
            let generation = hull.map(|h| h.generation);
            if *previous != generation {
                if let Some(old) = *previous {
                    fx.retire_mount(slot as u64, old);
                }
                *previous = generation;
                if let Some(rest) = self.rests.get_mut(slot) {
                    *rest = None;
                }
            }
        }
        self.rocket_lives.retain(|&(id, generation)| {
            let live = frame.rounds.iter().any(|(slot, round)| {
                (1 << 32) | *slot as u64 == id && round.serial as u32 == generation && round.active
            });
            if !live {
                fx.retire_mount(id, generation);
            }
            live
        });
    }

    /// Exhausts, contrails and damage effects ride each craft and guided round
    /// where this display frame draws it: the sampled frame at its blend, the
    /// own craft at its predicted pose. Placed from the latest snapshot instead,
    /// a flame sat up to a few ticks ahead of the drawn nozzle, inside the hull.
    fn fleet_draw(&mut self, frame: &Frame, alpha: f64, shown: f64, own: Option<&OwnSpaceOverride>, probe: &mut dyn FnMut([f64; 3]) -> Option<f64>, fx: &mut super::MissionEffects) {
        for h in frame.hulls.iter().filter(|h| h.max_health > 0.) {
            if self.hull_lives.get(h.id).copied().flatten() != Some(h.generation) {
                continue;
            }
            let (position, rotation) = drawn_pose(h, alpha, own);
            let body = EffectBody {
                owner: h.id as u64,
                generation: h.generation,
                class: h.class,
                tick: frame.tick,
                position,
                rotation,
                velocity: h.velocity,
            };
            let speed = h.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
            let rest = self.rests.get_mut(h.id);
            let (deck, lifting, ground) = match rest {
                Some(rest) => deck_from_rest(h.state, position, speed, rest, &mut *probe),
                None => (0., false, f64::INFINITY),
            };
            // The fleet draws the rig at this lift (local::flight_view, push_drawn).
            let lift = 1.0 - (h.previous.gear + alpha * (h.current.gear - h.previous.gear));
            fx.ship_drawn(body, shown, engine_burns(h.state), deck, lifting, ground, lift, engine_idles(h.state, h.piloted), (h.health / h.max_health).clamp(0., 1.));
        }
        for (slot, r) in &frame.rounds {
            let Some(class) = self.weapons.get(&r.weapon).and_then(|w| w.mount).filter(|_| r.active) else {
                continue;
            };
            let id = ((1 << 32) | *slot as u64, r.serial as u32);
            if !self.rocket_lives.contains(&id) {
                if self.rocket_lives.len() == self.rocket_lives.capacity() {
                    continue;
                }
                self.rocket_lives.push(id);
            }
            let body = EffectBody {
                owner: id.0,
                generation: id.1,
                class,
                tick: frame.tick,
                position: std::array::from_fn(|i| r.previous[i] + alpha * (r.position[i] - r.previous[i])),
                rotation: rotation(r.velocity),
                velocity: r.velocity,
            };
            fx.ship_drawn(body, shown, true, 0., false, f64::INFINITY, 1., false, 1.);
        }
    }

    fn track_beam(
        &mut self,
        frame: &Frame,
        round: &Round,
        beam_serial: [u32; 2],
        sink: &impl SpaceShotSink,
    ) {
        if self.beam_anchors.len() < self.beam_anchors.capacity() && sink.has_beam(beam_serial) {
            if let Some(anchor) = beam_anchor(frame, round, beam_serial) {
                self.beam_anchors.push(anchor);
            }
        }
    }

    /// Shows a round leaving its barrel at `tick`: its bolt or flash, and its tracer.
    fn launch(&mut self, frame: &Frame, r: &Round, tick: f64, sink: &mut impl SpaceShotSink) {
        let Some(w) = self.weapons.get(&r.weapon) else { return };
        let (linear, tracer, flash, has_rocket) =
            (w.linear, w.tracer.filter(|_| r.tracer), w.flash, !w.trails.is_empty() || w.mount.is_some());
        let shot = |round, serial| Shot {
            round,
            serial,
            tick,
            position: r.origin,
            direction: r.initial_velocity,
            contact: None,
        };
        let serial = (1 << 62) | r.serial;
        let words = [serial as u32, (serial >> 32) as u32];
        if let Some(round) = linear {
            if sink.observe_shot(shot(round, serial)) {
                self.counts.bolts = self.counts.bolts.saturating_add(1);
                self.track_beam(frame, r, words, sink);
            }
        } else {
            if has_rocket {
                self.counts.rockets = self.counts.rockets.saturating_add(1);
            }
            if let Some(mesh) = MeshFlash::at_point(r.origin, r.initial_velocity, tick, w.muzzle) {
                sink.observe_flash(mesh);
            }
            if let Some(group) = flash {
                sink.observe_burst(Burst { serial, group, tick, position: r.origin, normal: None });
            }
        }
        if let Some(tracer) = tracer {
            let serial = serial | (1 << 61);
            if sink.observe_shot(shot(tracer, serial)) {
                self.counts.tracers = self.counts.tracers.saturating_add(1);
                self.track_beam(frame, r, [words[0], words[1] | 1 << 29], sink);
            }
        }
    }

    /// Shows the shots of the player's own ship gun as he fires them, each up to
    /// the first solid thing `cast` finds on its way.
    fn own_shots(&mut self, frame: &Frame, shown: f64, own: &Placed<'_>, cast: Cast<'_>, sink: &mut impl SpaceShotSink) {
        for (shot, origin, velocity) in own.since(self.own_shown.last) {
            self.own_shown.last = shot.serial;
            // A modelled round flies only as the server moves it.
            if !self.weapons.get(&shot.weapon).is_some_and(|w| w.linear.is_some()) {
                continue;
            }
            self.own_shown.remember(shot, origin);
            let mut round = Round {
                serial: shot.serial.into(),
                weapon: shot.weapon,
                tracer: shot.tracer,
                barrel: Some(shot.barrel),
                emitter: Some(EmittingBody::Building { index: own.chair.building, life: 0. }),
                origin,
                initial_velocity: velocity,
                ..Default::default()
            };
            round.serial |= 1 << OWN_SHOT;
            self.launch(frame, &round, shown, sink);
            let speed = dot3(velocity, velocity).sqrt();
            let along = normalize_or_z(velocity);
            if let Some(far) = cast(origin, along, OWN_SHOT_REACH, true) {
                let at = Some(std::array::from_fn(|k| origin[k] + along[k] * far));
                let serial = (1 << 62) | round.serial;
                for bit in [0, 1 << 29] {
                    sink.finish_live([serial as u32, (serial >> 32) as u32 | bit], shown + far / speed.max(1.) * 60., at);
                }
            }
        }
    }

    fn events(&mut self, frame: &Frame, sink: &mut impl SpaceShotSink) {
        // An online frame stands for every tick since the one before it.
        let win_start = frame.prev_tick.unwrap_or_else(|| frame.tick.saturating_sub(1));
        for (_, r) in &frame.rounds {
            let Some(w) = self.weapons.get(&r.weapon) else {
                continue;
            };
            let mut fresh = r.born > win_start && r.born <= frame.tick;
            let mut number = r.serial;
            // The player's own ship gun has shown this shot already.
            if let Some(shown) = fresh.then(|| self.own_shown.take(r.weapon, [r.born; 2], r.origin)).flatten() {
                fresh = false;
                if self.own_rounds.len() == self.own_rounds.capacity() {
                    self.own_rounds.pop_front();
                }
                self.own_rounds.push_back((r.serial as u32, shown));
            }
            if let Some((_, shown)) = self.own_rounds.iter().rev().find(|(answer, _)| *answer == r.serial as u32) {
                number = (*shown).into();
                number |= 1 << OWN_SHOT;
            }
            let serial = (1 << 62) | number;
            let tracer_serial = serial | (1 << 61);
            let serial_words = [serial as u32, (serial >> 32) as u32];
            let tracer_words = [tracer_serial as u32, (tracer_serial >> 32) as u32];
            let launch = r.born.saturating_sub(1) as f64;
            let (linear, tracer, weapon_explosion, expire_explosion, impact_hit) = (
                w.linear,
                w.tracer,
                w.explosion,
                w.expire_explosion,
                r.contact.map(|hit| (hit, w.strike(&hit))),
            );
            // Enhanced rockets: the explosion's extras over its own.
            let extra = w.enhanced_blast.filter(|_| self.enhanced);
            if fresh {
                self.launch(frame, r, launch, sink);
            }
            let hit = finish_position(r);
            let hit_tick = r.tick.min(frame.tick) as f64;
            if !r.active && linear.is_some() {
                sink.finish_live(serial_words, hit_tick, hit);
            }
            if !r.active && r.tracer && tracer.is_some() {
                sink.finish_live(tracer_words, frame.tick as f64, hit);
            }
            if let Some((hit, [impact, explosion])) = impact_hit {
                let burst = |group| Burst {
                    serial,
                    group,
                    tick: hit_tick,
                    position: r.position,
                    normal: hit.normal,
                };
                let airburst = r.blast
                    && !hit.shield
                    && !hit.rigid
                    && hit.normal.is_none()
                    && explosion.is_none()
                    && expire_explosion.is_some();
                if !airburst {
                    if let Some(group) = impact {
                        sink.observe_burst(burst(group));
                        self.counts.impacts = self.counts.impacts.saturating_add(1);
                    }
                }
                let blast_group = explosion.or_else(|| r.blast.then_some(expire_explosion).flatten());
                if let Some(group) = blast_group {
                    sink.observe_burst(burst(group));
                    self.counts.blasts = self.counts.blasts.saturating_add(1);
                    if let Some(group) = extra.filter(|_| explosion.is_some()) {
                        sink.observe_burst(burst(group));
                    }
                }
            } else if !r.active && r.blast {
                if let Some(group) = expire_explosion.or(weapon_explosion) {
                    sink.observe_burst(Burst {
                        serial,
                        group,
                        tick: hit_tick,
                        position: r.position,
                        normal: None,
                    });
                    self.counts.blasts = self.counts.blasts.saturating_add(1);
                }
            }
        }
        for (i, death) in frame.deaths.iter().enumerate() {
            if let Some(&group) = self.destruction.get(&death.class) {
                sink.observe_burst(Burst {
                    serial: (1 << 63) | (u64::from(frame.tick) << 16) | i as u64,
                    group,
                    tick: frame.tick as f64,
                    position: death.position,
                    normal: None,
                });
                self.counts.deaths = self.counts.deaths.saturating_add(1);
            }
        }
    }

    pub(in crate::online) fn repose_beams(
        &mut self,
        history: &History,
        shown: f64,
        turrets: Option<&Turrets>,
        sink: &mut impl SpaceShotSink,
    ) {
        let Some((frame, alpha)) = history.sample(shown) else {
            return;
        };
        let lookup = |building: usize, barrel: Option<usize>| {
            turrets.and_then(|rig| rig.muzzle_pose(building, barrel))
        };
        self.repose_beams_on(frame, alpha, &lookup, sink);
    }

    fn repose_beams_on(
        &mut self,
        frame: &Frame,
        alpha: f64,
        turret_muzzle: &dyn Fn(usize, Option<usize>) -> Option<TurretMuzzle>,
        sink: &mut impl SpaceShotSink,
    ) {
        self.beam_anchors.retain_mut(|anchor| match &mut anchor.target {
            AnchorTarget::Fighter {
                hull,
                generation,
                local_origin,
                local_dir,
            } => {
                let Some(found) = frame
                    .hulls
                    .iter()
                    .find(|h| h.id as u32 == *hull && h.generation == *generation)
                else {
                    return false;
                };
                let (position, direction) = anchor_pose(found, alpha, *local_origin, *local_dir);
                sink.move_beam(anchor.serial, position, direction)
            }
            AnchorTarget::Turret {
                building,
                barrel,
                launch_yaw,
                launch_pitch,
                launch_origin,
                launch_dir,
                local_dir,
                bound,
            } => {
                let bidx = *building as usize;
                let barrel_idx = barrel.map(|b| b as usize);
                if let Some(muzzle) = turret_muzzle(bidx, barrel_idx) {
                    if !*bound {
                        let launch_basis =
                            turret_aim_basis(muzzle.root_basis, *launch_yaw, *launch_pitch);
                        *local_dir = normalize_or_z(project_into_basis(*launch_dir, launch_basis));
                        *bound = true;
                    }
                    let direction = apply_basis(*local_dir, muzzle.basis);
                    sink.move_beam(anchor.serial, muzzle.origin, direction)
                } else if let Ok(i) = frame.turrets.binary_search_by_key(&bidx, |t| t.building) {
                    let aim = &frame.turrets[i];
                    let yaw = short_arc_lerp(aim.previous[0], aim.current[0], alpha);
                    let pitch = short_arc_lerp(aim.previous[1], aim.current[1], alpha);
                    let launch_basis =
                        turret_aim_basis(IDENTITY_BASIS, *launch_yaw, *launch_pitch);
                    let dir_local = normalize_or_z(project_into_basis(*launch_dir, launch_basis));
                    let cur_basis = turret_aim_basis(IDENTITY_BASIS, yaw, pitch);
                    let direction = apply_basis(dir_local, cur_basis);
                    sink.move_beam(anchor.serial, *launch_origin, direction)
                } else {
                    false
                }
            }
        });
    }

    /// `cast`: metres from a point along a direction to the battle's surface, within a
    /// reach: straight down for the Enhanced deck effect ([`DECK_REACH`]), and along the
    /// shots of `gun`, the player's own ship gun.
    pub(crate) fn frame(&mut self, history: &History, shown: f64, own: Option<&OwnSpaceOverride>, gun: Option<&ShipGun>, cast: Cast<'_>, combat: &mut Combat) {
        let Some((frame, alpha)) = history.sample(shown) else {
            return;
        };
        self.enhanced = combat.enhanced_rockets;
        let fx = combat.mission_effects.as_mut().unwrap();
        for fixed in history.after(self.last_hull_tick, frame.tick) {
            self.fleet_step(fixed, fx);
            self.last_hull_tick = Some(fixed.tick);
        }
        self.fleet_draw(frame, alpha, shown, own, &mut |from| cast(from, [0., -1., 0.], DECK_REACH, false), fx);
        let gun = gun.and_then(|gun| gun.placed(own, frame, alpha));
        if let Some(gun) = &gun {
            self.own_shots(frame, shown, gun, cast, combat);
        }
        let previous = self.last;
        for new in history.after(previous, frame.tick) {
            self.events(new, combat);
            self.last = Some(new.tick);
        }
        if self.last != previous {
            use std::io::Write;
            if let Some(out) = &mut self.trace {
                let fx = combat.mission_effects.as_ref().unwrap();
                let c = &self.counts;
                let [thrust, contrails, hull_smoke, system_smoke] = fx.mounts.active_emitters();
                let _ = writeln!(
                    out,
                    "{},{},{},{},{},{},{},{},{},{},{},{thrust},{contrails},{hull_smoke},{system_smoke},{},{}",
                    frame.tick,
                    c.bolts,
                    c.rockets,
                    c.impacts,
                    c.blasts,
                    c.deaths,
                    self.trails.len(),
                    self.rocket_lives.len() + self.hull_lives.iter().flatten().count(),
                    fx.bursts,
                    fx.refused,
                    combat.total_blasters,
                    c.tracers,
                    combat.space_models.len()
                );
            }
        }
    }
    /// The frame's rounds as drawn: the model a round class names, and the trails the
    /// rounds carry (a bomb's glow, a torpedo's flare), started with their round, moved with
    /// it each frame and stopped once it is gone. The trails are commands to the battle's
    /// effects player, so this runs once the combat frame has opened the frame's command
    /// batch: issued before, they were cleared unread and the rounds flew with no trail at all.
    pub(crate) fn round_views(&mut self, history: &History, shown: f64, combat: &mut Combat) {
        combat.space_models.clear();
        self.enhanced = combat.enhanced_rockets;
        let Some((frame, alpha)) = history.sample(shown) else {
            return;
        };
        self.round_models(&frame.rounds, alpha, &mut combat.space_models);
        self.round_trails(&frame.rounds, alpha, &mut combat.effects);
    }
    /// Each round of a class with a model, where this frame draws it, turned along its flight.
    fn round_models(&self, rounds: &[(usize, Round)], alpha: f64, out: &mut Vec<(usize, [f64; 16])>) {
        for (_, r) in rounds {
            if !r.active && alpha >= 1. {
                continue;
            }
            let Some(style) = self.weapons.get(&r.weapon).and_then(|w| w.model) else {
                continue;
            };
            if out.len() == out.capacity() {
                break;
            }
            let [x, y, z, w] = rotation(r.velocity);
            let mut matrix = three::Matrix4::default();
            matrix.compose(
                &Vector3::new(
                    r.previous[0] + alpha * (r.position[0] - r.previous[0]),
                    r.previous[1] + alpha * (r.position[1] - r.previous[1]),
                    r.previous[2] + alpha * (r.position[2] - r.previous[2]),
                ),
                &Quaternion::new(x, y, z, w),
                &Vector3::new(1., 1., 1.),
            );
            out.push((style, matrix.elements));
        }
    }
    fn round_trails(&mut self, rounds: &[(usize, Round)], alpha: f64, effects: &mut crate::online::effects::Spawner) {
        for trail in &mut self.trails {
            trail.seen = false;
        }
        for (_, r) in rounds {
            if !r.active && alpha >= 1. {
                continue;
            }
            let Some(w) = self.weapons.get(&r.weapon) else {
                continue;
            };
            // Enhanced rockets fly with their Enhanced trails where the round has them.
            let trails = if self.enhanced && !w.enhanced_trails.is_empty() { &w.enhanced_trails } else { &w.trails };
            if trails.is_empty() {
                continue;
            }
            let position =
                std::array::from_fn(|i| r.previous[i] + alpha * (r.position[i] - r.previous[i]));
            let turn = rotation(r.velocity);
            for &group in trails {
                if let Some(t) = self.trails.iter_mut().find(|t| {
                    t.serial == r.serial && t.group == group && effects.playing(t.handle)
                }) {
                    t.seen = true;
                    effects.sync(t.handle, position, Some(turn), Some(r.velocity));
                } else if self.trails.len() < self.trails.capacity() {
                    if let Some(handle) = effects.start_turned(
                        group,
                        position,
                        r.velocity,
                        turn,
                        r.serial as u32,
                    ) {
                        self.trails.push(Trail {
                            serial: r.serial,
                            group,
                            handle,
                            seen: true,
                        });
                    }
                }
            }
        }
        self.trails.retain(|t| {
            if !t.seen {
                effects.stop(t.handle);
            }
            t.seen
        });
    }
    fn harness_for_beam(weapon_hash: u32, range: f64, life: f64, capacity: usize) -> (Self, RoundsSink) {
        let (rounds, round_class) = Rounds::for_beam_harness(range, life, capacity);
        let mut weapons = BTreeMap::new();
        weapons.insert(
            weapon_hash,
            Weapon {
                linear: Some(round_class),
                tracer: None,
                flash: None,
                muzzle: Muzzle::default(),
                trails: Vec::new(),
                enhanced_trails: Vec::new(),
                enhanced_blast: None,
                mount: None,
                model: None,
                impact: [None; 3],
                explosion: None,
                expire_explosion: None,
            },
        );
        (
            Self {
                weapons,
                destruction: BTreeMap::new(),
                hull_lives: Vec::new(),
            rests: Vec::new(),
                rocket_lives: Vec::new(),
                last_hull_tick: None,
                trails: Vec::new(),
                beam_anchors: Vec::with_capacity(capacity),
                own_shown: Reports::default(),
                own_rounds: VecDeque::with_capacity(64),
                last: None,
                counts: Counts::default(),
                enhanced: false,
                trace: None,
            },
            RoundsSink {
                #[cfg(test)]
                flash: None,
                rounds,
                next_serial: 0,
                refused: 0,
            },
        )
    }
}

#[doc(hidden)]
pub struct SpaceBeamHarness {
    effects: SpaceEffects,
    sink: RoundsSink,
    frame: Frame,
    weapon_hash: u32,
    next_round_id: u32,
}

#[doc(hidden)]
impl SpaceBeamHarness {
    pub fn new(capacity: usize) -> Self {
        let weapon_hash = 0x51a7_0001;
        let (effects, sink) = SpaceEffects::harness_for_beam(weapon_hash, 180., 0.3, capacity);
        let mut frame = Frame::default();
        frame.hulls = Vec::with_capacity(2);
        frame.turrets = Vec::with_capacity(1);
        frame.rounds = Vec::with_capacity(2);
        Self {
            effects,
            sink,
            frame,
            weapon_hash,
            next_round_id: 1,
        }
    }

    pub fn step(&mut self, step: usize) -> ([f64; 3], [f64; 3], [f64; 3], [f64; 3]) {
        let tick_u32 = 10u32.saturating_add(step as u32);
        let tick = tick_u32.into();
        let angle = (step as f64) * 0.05;
        let prev_angle = angle - 0.05;
        let mut q_prev = Quaternion::default();
        q_prev.set_from_axis_angle(&Vector3::new(0., 1., 0.), prev_angle);
        let mut q_cur = Quaternion::default();
        q_cur.set_from_axis_angle(&Vector3::new(0., 1., 0.), angle);

        self.frame.tick = tick;
        self.frame.hulls.clear();
        let mut hull = Hull {
            id: 2,
            generation: 5,
            team: 1,
            ..Default::default()
        };
        hull.previous.position = [10. + (step as f64 - 1.) * 2., 3., 5.];
        hull.previous.rotation = [q_prev.x, q_prev.y, q_prev.z, q_prev.w];
        hull.current.position = [10. + (step as f64) * 2., 3., 5.];
        hull.current.rotation = [q_cur.x, q_cur.y, q_cur.z, q_cur.w];
        self.frame.hulls.push(hull);

        self.frame.turrets.clear();
        self.frame.turrets.push(Aim {
            building: 9,
            previous: [prev_angle, 0.1],
            current: [angle, 0.1],
            class: 0,
            weapon: 0,
            position: [0.; 3],
            yaw_rate: 0.,
            pitch_rate: 0.,
            alive: true,
            health: None,
            held: false,
            fired: false,
            firing: false,
            spinning: false,
            overheated: false,
            heat: 0.,
            heat_threshold: 0.,
        });

        self.frame.rounds.clear();
        if step.is_multiple_of(15) {
            let f_serial = self.next_round_id.into();
            self.next_round_id = self.next_round_id.wrapping_add(1).max(1);
            let mut offset = Vector3::new(0., 0., 4.);
            offset.apply_quaternion(&q_cur);
            let mut f_dir = Vector3::new(0., 0., 1.);
            f_dir.apply_quaternion(&q_cur);
            self.frame.rounds.push((
                0,
                Round {
                    serial: f_serial,
                    weapon: self.weapon_hash,
                    emitter: Some(EmittingBody::Fighter {
                        index: 2,
                        generation: 5,
                    }),
                    born: tick,
                    tick,
                    origin: [
                        hull.current.position[0] + offset.x,
                        hull.current.position[1] + offset.y,
                        hull.current.position[2] + offset.z,
                    ],
                    initial_velocity: [f_dir.x * 1200., f_dir.y * 1200., f_dir.z * 1200.],
                    position: [
                        hull.current.position[0] + offset.x,
                        hull.current.position[1] + offset.y,
                        hull.current.position[2] + offset.z,
                    ],
                    active: false,
                    contact: None,
                    ..Default::default()
                },
            ));
            let t_serial = self.next_round_id.into();
            self.next_round_id = self.next_round_id.wrapping_add(1).max(1);
            let t_basis = turret_aim_basis(IDENTITY_BASIS, angle, 0.1);
            let t_origin = [
                100. + t_basis[2][0] * 6.,
                20. + t_basis[2][1] * 6.,
                -40. + t_basis[2][2] * 6.,
            ];
            self.frame.rounds.push((
                1,
                Round {
                    serial: t_serial,
                    weapon: self.weapon_hash,
                    barrel: Some(step % 2),
                    emitter: Some(EmittingBody::Building {
                        index: 9,
                        life: 1.,
                    }),
                    born: tick,
                    tick,
                    origin: t_origin,
                    initial_velocity: [
                        t_basis[2][0] * 1200.,
                        t_basis[2][1] * 1200.,
                        t_basis[2][2] * 1200.,
                    ],
                    position: t_origin,
                    active: false,
                    contact: None,
                    ..Default::default()
                },
            ));
        }

        self.effects.events(&self.frame, &mut self.sink);
        let shown_yaw = short_arc_lerp(prev_angle, angle, 0.5);
        let muzzle_basis = turret_aim_basis(IDENTITY_BASIS, shown_yaw, 0.1);
        let muzzle_lookup = |building: usize, barrel: Option<usize>| -> Option<TurretMuzzle> {
            (building == 9).then(|| {
                let side = if barrel == Some(1) { -1.2 } else { 1.2 };
                let offset = apply_basis([side, 0., 6.], muzzle_basis);
                TurretMuzzle {
                    origin: [100. + offset[0], 20. + offset[1], -40. + offset[2]],
                    base: None,
                    basis: muzzle_basis,
                    root_basis: IDENTITY_BASIS,
                }
            })
        };
        self.effects
            .repose_beams_on(&self.frame, 0.5, &muzzle_lookup, &mut self.sink);
        let draws = self.sink.rounds.take_beams(f64::from(tick_u32));
        let first = draws
            .first()
            .map_or(([0.; 3], [0.; 3]), |b| (b.position, b.end));
        let last = draws
            .last()
            .map_or(([0.; 3], [0.; 3]), |b| (b.position, b.end));
        self.sink.rounds.return_beams(draws);
        (first.0, first.1, last.0, last.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An invented bomb class with a model (style 5), a gun class without one: the bomb is
    // drawn halfway between its snapshots as this frame shows it, its model's +Z along its
    // flight; the bolt is not; a bomb gone at the newer snapshot is not drawn either.
    #[test]
    fn a_round_of_a_class_with_a_model_is_drawn_where_the_frame_puts_it_turned_along_its_flight() {
        let (mut space, _) = SpaceEffects::harness_for_beam(91, 175., 0.25, 4);
        let bomb = Weapon {
            linear: None,
            tracer: None,
            flash: None,
            muzzle: Muzzle::default(),
            trails: Vec::new(),
            enhanced_trails: Vec::new(),
            enhanced_blast: None,
            mount: None,
            model: Some(5),
            impact: [None; 3],
            explosion: None,
            expire_explosion: None,
        };
        space.weapons.insert(92, bomb);
        let bomb_round = Round { serial: 1, weapon: 92, active: true, previous: [10., 2., 0.], position: [10., 2., 4.], velocity: [175., 0., 0.], ..Default::default() };
        let bolt_round = Round { serial: 2, weapon: 91, active: true, previous: [0.; 3], position: [0., 0., 9.], velocity: [0., 0., 500.], ..Default::default() };
        let gone = Round { serial: 3, weapon: 92, active: false, previous: [0.; 3], position: [1.; 3], velocity: [0., 0., 175.], ..Default::default() };
        let mut out = Vec::with_capacity(8);
        space.round_models(&[(0, bomb_round), (1, bolt_round), (2, gone)], 0.5, &mut out);
        space.round_models(&[(2, gone)], 1., &mut out);
        assert_eq!(out.len(), 2, "the bomb, and the ended bomb only while the frame is between its snapshots");
        let (style, m) = out[0];
        assert_eq!(style, 5);
        assert_eq!([m[12], m[13], m[14]], [10., 2., 2.], "halfway along, where the frame draws it");
        let forward = [m[8], m[9], m[10]];
        assert!((forward[0] - 1.).abs() < 1e-9 && forward[1].abs() < 1e-9 && forward[2].abs() < 1e-9, "turned along its flight: {forward:?}");
        let mut full = Vec::new();
        space.round_models(&[(0, bomb_round)], 0.5, &mut full);
        assert!(full.is_empty(), "no room: nothing drawn, nothing grown");
    }

    // A round whose class has its own trail (group 1) and an Enhanced one (group 2): with
    // Enhanced rockets it flies with the Enhanced trail alone, with Classic with its own.
    #[test]
    fn enhanced_rockets_fly_a_round_with_its_enhanced_trail_instead_of_its_own() {
        use bfe_presentation::layout::{effect as eo, frame as f, header as h};
        let played = |enhanced: bool| -> Vec<f64> {
            let mut content: serde_json::Value =
                serde_json::from_str(include_str!("../../../../../../tests/fixtures/presentation.json")).unwrap();
            content["groups"] = serde_json::json!([[], [0], [0]]);
            let limits = bfe_presentation::Limits { effects: 8, emitters: 8, particles: 64, commands: 16, events: 256 };
            let mut player = crate::online::effects::Spawner::new(bfe_presentation::Presentation::new(serde_json::from_value(content).unwrap(), limits));
            let (mut space, _) = SpaceEffects::harness_for_beam(91, 175., 0.25, 4);
            let weapon = space.weapons.get_mut(&91).unwrap();
            (weapon.linear, weapon.trails, weapon.enhanced_trails) = (None, vec![1], vec![2]);
            space.trails = Vec::with_capacity(4);
            space.enhanced = enhanced;
            let input = &mut player.owner.input;
            input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
            input[f::PRESENT] = 1.;
            input[f::DT] = 1. / 60.;
            input[f::COMMANDS] = 0.;
            let round = Round { serial: 7, weapon: 91, active: true, previous: [0., 0., 4.], position: [0., 0., 5.], velocity: [0., 0., 60.], ..Default::default() };
            space.round_trails(&[(0, round)], 1., &mut player);
            player.frame();
            let owner = &player.owner;
            owner.effect_output.chunks_exact(eo::STRIDE).take(owner.header[h::EFFECTS] as usize).map(|r| r[eo::CONTENT]).collect()
        };
        assert_eq!(played(true), [2.]);
        assert_eq!(played(false), [1.]);
    }

    // A round carrying a trail (an invented one-emitter glow) and the battle's effects
    // player. The combat frame opens the player's command batch; a trail issued before
    // that is cleared unread and never plays, one issued after it plays and draws.
    #[test]
    fn a_rounds_trail_issued_after_the_batch_opens_plays_and_draws() {
        use bfe_presentation::layout::{effect as eo, frame as f, header as h};
        let lit = |issue_after_opening: bool| -> (usize, f64) {
            let mut content: serde_json::Value =
                serde_json::from_str(include_str!("../../../../../../tests/fixtures/presentation.json")).unwrap();
            content["definitions"][0]["burstDelay"] = serde_json::json!([0.01, 0.01]);
            content["definitions"][0]["maxParticles"] = serde_json::json!([-1, -1]);
            let limits = bfe_presentation::Limits { effects: 8, emitters: 8, particles: 256, commands: 16, events: 1024 };
            let mut player = crate::online::effects::Spawner::new(bfe_presentation::Presentation::new(serde_json::from_value(content).unwrap(), limits));
            let (mut space, _) = SpaceEffects::harness_for_beam(91, 175., 0.25, 4);
            let weapon = space.weapons.get_mut(&91).unwrap();
            (weapon.linear, weapon.trails) = (None, vec![1]);
            space.trails = Vec::with_capacity(4);
            let open = |player: &mut crate::online::effects::Spawner| {
                let input = &mut player.owner.input;
                input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
                input[f::PRESENT] = 1.;
                input[f::DT] = 1. / 60.;
                input[f::COMMANDS] = 0.;
            };
            let (mut effects, mut particles) = (0, 0.);
            for step in 0..6 {
                let z = 5. + step as f64;
                let round = Round { serial: 7, weapon: 91, active: true, previous: [0., 0., z - 1.], position: [0., 0., z], velocity: [0., 0., 60.], ..Default::default() };
                if issue_after_opening {
                    open(&mut player);
                    space.round_trails(&[(0, round)], 1., &mut player);
                } else {
                    space.round_trails(&[(0, round)], 1., &mut player);
                    open(&mut player);
                }
                player.frame();
                let owner = &player.owner;
                effects = owner.effect_output.chunks_exact(eo::STRIDE).take(owner.header[h::EFFECTS] as usize).filter(|r| r[eo::CONTENT] == 1.).count();
                particles = owner.header[h::PARTICLES];
            }
            (effects, particles)
        };
        let (effects, particles) = lit(true);
        assert_eq!(effects, 1, "the trail plays");
        assert!(particles > 0., "and draws its particles");
        assert_eq!(lit(false), (0, 0.), "issued before the batch opened, it never reached the player");
    }

    // A craft 2 m along between its snapshots, drawn a quarter of the way: its
    // exhausts ride the drawn quarter, not the newer snapshot; the own craft
    // rides its predicted matrix.
    #[test]
    fn mounts_ride_the_craft_where_this_frame_draws_it() {
        let pose = |z: f64| crate::local::space::Pose { position: [3., 5., z], rotation: [0., 0., 0., 1.], ..Default::default() };
        let hull = Hull { id: 4, previous: pose(10.), current: pose(12.), ..Default::default() };
        let (at, turn) = super::drawn_pose(&hull, 0.25, None);
        assert!((at[2] - 10.5).abs() < 1e-9 && at[0] == 3. && at[1] == 5., "{at:?}");
        assert!((turn[3] - 1.).abs() < 1e-9);
        let mut predicted = three::Matrix4::default();
        predicted.make_translation(3., 5., 13.25);
        let own = OwnSpaceOverride::Pilot { fighter_id: 4, seat: 0, class: 0, matrix: predicted, bank: 0., velocity: [0.; 3], trick: Default::default(), gunner_aim: None };
        assert_eq!(super::drawn_pose(&hull, 0.25, Some(&own)).0, [3., 5., 13.25]);
        let other = OwnSpaceOverride::Pilot { fighter_id: 5, seat: 0, class: 0, matrix: predicted, bank: 0., velocity: [0.; 3], trick: Default::default(), gunner_aim: None };
        assert!((super::drawn_pose(&hull, 0.25, Some(&other)).0[2] - 10.5).abs() < 1e-9);
    }

    #[test]
    fn the_deck_blast_is_full_near_the_deck_thins_with_height_and_is_light_in_a_slow_hover() {
        use bfe_sim::space::flight::SpaceFlightState as S;
        let at = |d: f64| move || Some(d);
        assert_eq!(super::deck_blast(S::TakingOff, 0., at(1.5)), (1., true, 1.5));
        assert_eq!(super::deck_blast(S::Landing, 0., at(6.)), (0.5, true, 6.));
        assert_eq!(super::deck_blast(S::TakingOff, 0., at(11.)).0, 0.);
        assert_eq!(super::deck_blast(S::TakingOff, 0., || None).0, 0.);
        let (hover, lifting, _) = super::deck_blast(S::Flying, 10., at(3.));
        assert!(hover > 0. && hover < 0.45 && !lifting);
        assert_eq!(super::deck_blast(S::Flying, 60., || panic!("no cast for a fast craft")).0, 0.);
        assert_eq!(super::deck_blast(S::Landed, 0., || panic!("no cast on the deck")).0, 0.);
    }

    // An invented hangar whose deck the probe sees 2 m through: the deck effect
    // takes the deck the craft rested on, and the probe lifted by what it missed.
    #[test]
    fn the_deck_effect_finds_the_deck_a_craft_rested_on() {
        use bfe_sim::space::flight::SpaceFlightState as S;
        let mut rest = None;
        let mut through = |at: [f64; 3]| Some(at[1] - (-3.25));
        assert_eq!(super::deck_from_rest(S::Landed, [10., -1., 4.], 0., &mut rest, &mut through).0, 0.);
        let (_, lifting, ground) = super::deck_from_rest(S::TakingOff, [10., 0.5, 4.], 8., &mut rest, &mut through);
        assert!(lifting && (ground - 1.75).abs() < 1e-9, "{ground}");
        // Landing 20 m away in the same hangar: the probe, lifted by the 2 m it missed.
        let (_, _, ground) = super::deck_from_rest(S::Landing, [30., 1.75, 4.], 8., &mut rest, &mut through);
        assert!((ground - 3.).abs() < 1e-9, "{ground}");
    }

    #[test]
    fn an_engine_burns_from_take_off_to_landing_and_rests_on_the_deck() {
        use bfe_sim::space::flight::SpaceFlightState as S;
        assert!(!super::engine_burns(S::Landed));
        assert!([S::TakingOff, S::Flying, S::Landing].into_iter().all(super::engine_burns));
    }

    #[test]
    fn an_engine_idles_only_at_rest_with_its_pilot_aboard() {
        use bfe_sim::space::flight::SpaceFlightState as S;
        assert!(super::engine_idles(S::Landed, true));
        assert!(!super::engine_idles(S::Landed, false));
        assert!([S::TakingOff, S::Flying, S::Landing].into_iter().all(|state| !super::engine_idles(state, true)));
    }

    #[test]
    fn a_hit_plays_its_surface_and_its_explosion() {
        let mut weapon = Weapon {
            linear: None,
            tracer: None,
            flash: None,
            muzzle: Muzzle::default(),
            trails: Vec::new(),
            enhanced_trails: Vec::new(),
            enhanced_blast: None,
            mount: None,
            model: None,
            impact: [Some(3), Some(4), None],
            explosion: Some(9),
            expire_explosion: None,
        };
        let hit = |shield, rigid| Contact { shield, rigid, ..Contact::default() };
        assert_eq!(weapon.strike(&hit(false, false)), [Some(3), Some(9)]);
        assert_eq!(weapon.strike(&hit(false, true)), [Some(4), Some(9)]);
        // A shield without an effect of its own still shows the explosion.
        assert_eq!(weapon.strike(&hit(true, true)), [None, Some(9)]);
        weapon.explosion = None;
        assert_eq!(weapon.strike(&hit(false, true)), [Some(4), None]);
    }

    #[test]
    fn events_preserves_authored_range_on_missed_instant_beam_and_clips_on_contact() {
        let weapon = 0x1020_3040;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 175., 0.25, 16);
        let mut frame = Frame::default();
        frame.tick = 40;
        // Missed instant beam retires on launch without advancing past origin.
        frame.rounds.push((
            0,
            Round {
                serial: 11,
                weapon,
                born: 40,
                tick: 40,
                origin: [12., 4., -8.],
                initial_velocity: [0., 0., 1200.],
                position: [12., 4., -8.],
                active: false,
                contact: None,
                ..Default::default()
            },
        ));
        // Hit instant beam clips to its recorded impact point.
        frame.rounds.push((
            1,
            Round {
                serial: 12,
                weapon,
                born: 40,
                tick: 40,
                origin: [20., 4., -8.],
                initial_velocity: [0., 0., 1200.],
                position: [20., 4., 52.],
                active: false,
                contact: Some(Contact {
                    rigid: true,
                    ..Contact::default()
                }),
                ..Default::default()
            },
        ));
        effects.events(&frame, &mut sink);
        let draws = sink.rounds.take_beams(40.);
        assert_eq!(draws.len(), 2);
        assert_eq!(draws[0].position, [12., 4., -8.]);
        assert_eq!(draws[0].end, [12., 4., 167.]);
        assert_eq!(draws[1].position, [20., 4., -8.]);
        assert_eq!(draws[1].end, [20., 4., 52.]);
        sink.rounds.return_beams(draws);
    }

    #[test]
    fn guided_rocket_flashes_once_at_launch_even_when_first_seen_downrange() {
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(8, 150., 1., 16);
        let weapon = effects.weapons.get_mut(&8).unwrap();
        weapon.linear = None;
        weapon.muzzle = Muzzle { radius: 0.15, ticks: 6., ..Default::default() };
        let origin = [5., 2., 1.];
        let mut frame = Frame { tick: 53, prev_tick: Some(50), ..Frame::default() };
        frame.rounds.push((0, Round {
            weapon: 8, born: 51, active: true, origin,
            position: [5., 2., 11.], initial_velocity: [0., 0., 100.], ..Default::default()
        }));
        effects.events(&frame, &mut sink);
        let mesh = sink.flash.take().unwrap();
        assert_eq!((mesh.position(), mesh.tick()), (origin, 50.));
        frame.prev_tick = Some(53);
        frame.tick = 56;
        effects.events(&frame, &mut sink);
        assert!(sink.flash.is_none());
    }

    /// The player's own ship gun shows its shot when he fires. The server's copy, some
    /// ticks later, only says how far it got; another gun's shot is still shown.
    #[test]
    fn a_shot_of_the_players_ship_gun_is_shown_once_from_his_barrel() {
        use crate::{local::space::Chair, online::ship_gun::Shot};
        let weapon = 0x2233_4455;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 150., 1., 16);
        let shots = VecDeque::from([Shot { serial: 1, tick: 52, weapon, barrel: 0, tracer: false, origin: [1., 0., 8.], velocity: [0., 0., 1200.] }]);
        let mut base = three::Matrix4::default();
        base.elements[12] = 100.;
        let chair = Chair { instance: 7, building: 7, class: 1, matrix: base.elements, center: [0.; 3], radius: 3. };
        let own = Placed { shots: &shots, chair, base };
        let mut frame = Frame::default();
        for shown in [40., 41.] {
            effects.own_shots(&frame, shown, &own, &mut |_, _, _, shot| shot.then_some(50.), &mut sink);
        }
        let ends = |sink: &mut RoundsSink, tick| {
            let draws = sink.rounds.take_beams(tick);
            let ends: Vec<_> = draws.iter().map(|d| (d.position, d.end)).collect();
            sink.rounds.return_beams(draws);
            ends
        };
        assert_eq!(ends(&mut sink, 41.), [([101., 0., 8.], [101., 0., 58.])]);

        let round = |serial, x: f64, active| Round {
            serial, weapon, active, born: 52, tick: 52,
            origin: [x, 0., 8.], position: [x, 0., if active { 8. } else { 38. }],
            initial_velocity: [0., 0., 1200.],
            contact: (!active).then(Default::default),
            ..Default::default()
        };
        frame.tick = 52;
        frame.rounds = vec![(0, round(11, 101., true)), (1, round(11, 101., false)), (2, round(12, 200., true))];
        frame.rounds[1].1.born = 0;
        effects.events(&frame, &mut sink); // report after dismount
        assert_eq!(ends(&mut sink, 52.), [([101., 0., 8.], [101., 0., 38.]), ([200., 0., 8.], [200., 0., 158.])]);
    }

    #[test]
    fn events_anchors_fighter_beam_to_its_own_emitter_even_with_a_closer_friendly_hull() {
        let weapon = 0x2233_4455;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 150., 0.25, 16);
        let mut nearby = Hull {
            id: 1,
            generation: 2,
            team: 2,
            ..Default::default()
        };
        nearby.previous.position = [10., 2., 7.];
        nearby.previous.rotation = [0., 0., 0., 1.];
        nearby.current = nearby.previous;

        let mut owner = Hull {
            id: 3,
            generation: 7,
            team: 2,
            ..Default::default()
        };
        owner.previous.position = [10., 2., 5.];
        owner.previous.rotation = [0., 0., 0., 1.];
        owner.current = owner.previous;

        let mut frame = Frame::default();
        frame.tick = 20;
        frame.hulls = vec![nearby, owner];
        // Muzzle is 2 m from `nearby` but 4 m from `owner`, owned explicitly by Fighter 3.
        frame.rounds.push((
            0,
            Round {
                serial: 21,
                weapon,
                team: 2,
                emitter: Some(EmittingBody::Fighter {
                    index: 3,
                    generation: 7,
                }),
                born: 20,
                tick: 20,
                origin: [10., 2., 9.],
                initial_velocity: [0., 0., 1200.],
                position: [10., 2., 9.],
                active: false,
                contact: None,
                ..Default::default()
            },
        ));
        effects.events(&frame, &mut sink);

        // Next frame: move `nearby` opposite while `owner` translates and yaws 90 deg (+Z -> +X).
        let mut turned = Quaternion::default();
        turned.set_from_axis_angle(&Vector3::new(0., 1., 0.), std::f64::consts::FRAC_PI_2);
        frame.tick = 21;
        frame.rounds.clear();
        frame.hulls[0].previous = frame.hulls[0].current;
        frame.hulls[0].current.position = [-50., 2., -50.];
        frame.hulls[1].previous = frame.hulls[1].current;
        frame.hulls[1].current.position = [30., 2., 25.];
        frame.hulls[1].current.rotation = [turned.x, turned.y, turned.z, turned.w];

        let no_turrets = |_: usize, _: Option<usize>| None;
        effects.repose_beams_on(&frame, 1.0, &no_turrets, &mut sink);
        let draws = sink.rounds.take_beams(21.);
        assert_eq!(draws.len(), 1);
        assert!((draws[0].position[0] - 34.).abs() < 1e-6);
        assert!((draws[0].position[1] - 2.).abs() < 1e-6);
        assert!((draws[0].position[2] - 25.).abs() < 1e-6);
        assert!((draws[0].end[0] - 184.).abs() < 1e-6);
        assert!((draws[0].direction[0] - 1.).abs() < 1e-6);
        sink.rounds.return_beams(draws);
    }

    #[test]
    fn events_anchors_turret_and_chair_beams_to_posed_muzzle_while_yawing_and_pitching() {
        let weapon = 0x3344_5566;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 200., 0.5, 16);
        let mut frame = Frame::default();
        frame.tick = 50;
        frame.turrets.push(Aim {
            building: 12,
            previous: [0., 0.],
            current: [0., 0.],
            class: 0,
            weapon: 0,
            position: [0.; 3],
            yaw_rate: 0.,
            pitch_rate: 0.,
            alive: true,
            health: None,
            held: false,
            fired: false,
            firing: false,
            spinning: false,
            overheated: false,
            heat: 0.,
            heat_threshold: 0.,
        });
        // Include slight horizontal weapon spread at launch along (+0.05, 0, ~1).
        let spread_dir = normalize_or_z([0.05, 0., 1.]);
        frame.rounds.push((
            0,
            Round {
                serial: 31,
                weapon,
                barrel: Some(1),
                emitter: Some(EmittingBody::Building {
                    index: 12,
                    life: 1.,
                }),
                born: 50,
                tick: 50,
                origin: [100., 26., -32.],
                initial_velocity: spread_dir.map(|v| v * 1200.),
                position: [100., 26., -32.],
                active: false,
                contact: None,
                ..Default::default()
            },
        ));
        effects.events(&frame, &mut sink);

        // Next frame: the chair yaws 90 deg (+Z -> +X) and pitches up 0.25 rad while moving on a carrier.
        let yaw = std::f64::consts::FRAC_PI_2;
        let pitch = 0.25;
        frame.tick = 51;
        frame.rounds.clear();
        frame.turrets[0].previous = [0., 0.];
        frame.turrets[0].current = [yaw, pitch];
        let posed_basis = turret_aim_basis(IDENTITY_BASIS, yaw, pitch);
        let barrel_offset = apply_basis([-1.5, 0., 8.], posed_basis);
        let expected_origin = [105. + barrel_offset[0], 26. + barrel_offset[1], -40. + barrel_offset[2]];
        let expected_dir = apply_basis(spread_dir, posed_basis);
        let rig_muzzle = |building: usize, barrel: Option<usize>| -> Option<TurretMuzzle> {
            (building == 12 && barrel == Some(1)).then_some(TurretMuzzle {
                origin: expected_origin,
                base: None,
                basis: posed_basis,
                root_basis: IDENTITY_BASIS,
            })
        };
        effects.repose_beams_on(&frame, 1.0, &rig_muzzle, &mut sink);
        let draws = sink.rounds.take_beams(51.);
        assert_eq!(draws.len(), 1);
        for k in 0..3 {
            assert!((draws[0].position[k] - expected_origin[k]).abs() < 1e-6);
            assert!((draws[0].direction[k] - expected_dir[k]).abs() < 1e-6);
            assert!((draws[0].end[k] - (expected_origin[k] + expected_dir[k] * 200.)).abs() < 1e-5);
        }
        sink.rounds.return_beams(draws);

        // Without a posed rig, the Aim fallback still sweeps beam direction with turret yaw/pitch.
        let no_rig = |_: usize, _: Option<usize>| None;
        effects.repose_beams_on(&frame, 1.0, &no_rig, &mut sink);
        let draws = sink.rounds.take_beams(52.);
        assert_eq!(draws.len(), 1);
        for k in 0..3 {
            assert!((draws[0].direction[k] - expected_dir[k]).abs() < 1e-6);
        }
        sink.rounds.return_beams(draws);
    }

    #[test]
    fn repose_beams_reads_the_history_at_the_shown_time_and_follows_the_owning_hull() {
        let weapon = 0x4455_6677;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 120., 0.25, 8);
        let mut history = History::new(crate::local::space::Counts::default());
        let mut shooter = Hull { id: 7, generation: 3, team: 1, ..Default::default() };
        shooter.previous.position = [0., 5., 100.];
        shooter.previous.rotation = [0., 0., 0., 1.];
        shooter.current = shooter.previous;
        // Tick 30: the firing craft, at rest, fires one beam four metres ahead of its centre.
        let mut launch = Frame::default();
        launch.tick = 30;
        launch.hulls = vec![shooter];
        launch.rounds.push((0, Round {
            serial: 41,
            weapon,
            team: 1,
            emitter: Some(EmittingBody::Fighter { index: 7, generation: 3 }),
            born: 30,
            tick: 30,
            origin: [0., 5., 104.],
            initial_velocity: [0., 0., 1200.],
            position: [0., 5., 104.],
            active: false,
            contact: None,
            ..Default::default()
        }));
        effects.events(&launch, &mut sink);
        history.publish(&mut launch);
        // Tick 31: the craft has flown 6 m along x and yawed a quarter turn.
        let mut turned = Quaternion::default();
        turned.set_from_axis_angle(&Vector3::new(0., 1., 0.), std::f64::consts::FRAC_PI_2);
        let mut hull = shooter;
        hull.previous = shooter.current;
        hull.current.position = [6., 5., 100.];
        hull.current.rotation = [turned.x, turned.y, turned.z, turned.w];
        let mut next = Frame::default();
        next.tick = 31;
        next.hulls = vec![hull];
        history.publish(&mut next);
        // Halfway between the two ticks: half the flight and an eighth of a turn.
        effects.repose_beams(&history, 30.5, None, &mut sink);
        let draws = sink.rounds.take_beams(31.);
        assert_eq!(draws.len(), 1);
        let (s, c) = std::f64::consts::FRAC_PI_4.sin_cos();
        let expected = [3. + 4. * s, 5., 100. + 4. * c];
        for (axis, (got, want)) in draws[0].position.iter().zip(expected).enumerate() {
            assert!((got - want).abs() < 1e-9, "axis {axis}: {:?}", draws[0].position);
        }
        assert!((draws[0].direction[0] - s).abs() < 1e-9 && (draws[0].direction[2] - c).abs() < 1e-9);
        sink.rounds.return_beams(draws);
        // A shown time before any published tick re-poses nothing and keeps the beam as it is.
        let empty = History::new(crate::local::space::Counts::default());
        effects.repose_beams(&empty, 30.5, None, &mut sink);
        assert_eq!(sink.rounds.take_beams(31.).len(), 1);
    }

    #[test]
    fn expired_flak_round_emits_expire_explosion_burst_locally_and_online() {
        let weapon = 0x5566_7788;
        let (mut effects, mut sink) = SpaceEffects::harness_for_beam(weapon, 200., 0.5, 8);
        effects.weapons.get_mut(&weapon).unwrap().expire_explosion = Some(17);
        effects.weapons.get_mut(&weapon).unwrap().impact = [Some(3), Some(4), None];
        // Local airburst: inactive round with blast=true and contact=None.
        let mut frame = Frame::default();
        frame.tick = 60;
        frame.rounds.push((0, Round {
            serial: 71,
            weapon,
            born: 50,
            tick: 60,
            position: [120., 40., -80.],
            active: false,
            contact: None,
            blast: true,
            ..Default::default()
        }));
        effects.events(&frame, &mut sink);
        assert_eq!((effects.counts.blasts, effects.counts.impacts), (1, 0));
        // Online airburst: ImpactSnap arrives with blast=true, no shield/rigid/normal.
        frame.tick = 61;
        frame.rounds.clear();
        frame.rounds.push((1, Round {
            serial: 72,
            weapon,
            born: 0,
            tick: 61,
            position: [130., 45., -75.],
            active: false,
            contact: Some(Contact::default()),
            blast: true,
            ..Default::default()
        }));
        effects.events(&frame, &mut sink);
        assert_eq!((effects.counts.blasts, effects.counts.impacts), (2, 0));
    }

    #[test]
    fn unlinked_turret_classes_resolve_destruction_effect_from_map_classes() {
        let links_val = bfe_content::json::parse(
            r#"{
                "entc/tur_bldg_laser": { "ExplosionName": ["expc/tur_bldg_laser_exp"] }
            }"#,
        )
        .unwrap();
        let map_classes = bfe_content::json::parse(
            r#"{
                "entc": {
                    "tur_weap_built_gunturret": {
                        "base": "armedbuilding",
                        "properties": [["ExplosionName", "tur_bldg_laser_exp"]]
                    },
                    "tur_bldg_recoilless_myg_auto": {
                        "base": "armedbuilding",
                        "properties": [["8a323f32", "tur_myg_recoilless_md_exp"]]
                    }
                },
                "expc": {
                    "tur_myg_recoilless_md_exp": {
                        "base": "explosion",
                        "properties": [["Effect", "com_sfx_explosion_lg"]]
                    }
                }
            }"#,
        )
        .unwrap();
        let effect_names = vec![("com_sfx_explosion_lg".to_string(), 9usize)];
        let binding = |owner: &str| (owner.eq_ignore_ascii_case("expc/tur_bldg_laser_exp")).then_some(9usize);
        let destruction = collect_destruction_effects(
            links_val.as_object().unwrap(),
            Some(&map_classes),
            &binding,
            &effect_names,
        );
        assert_eq!(destruction.get(&zero_hash("tur_bldg_laser")), Some(&9));
        assert_eq!(
            destruction.get(&zero_hash("tur_weap_built_gunturret")),
            Some(&9),
            "unlinked turret referencing bound expc must resolve destruction effect"
        );
        assert_eq!(
            destruction.get(&zero_hash("tur_bldg_recoilless_myg_auto")),
            Some(&9),
            "unlinked turret using 8a323f32 hash must resolve destruction effect via map_classes expc"
        );
    }
}
