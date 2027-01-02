//! Exhausts, contrails and damage effects follow the pose between consecutive observations.
use super::{
    authored_json, group, BattleContent, Matrix4, Quaternion, Receiver, Spawner, Value, Vector3,
};
use bfe_presentation::network_layout::{net_kind as kind, net_limits, net_record as r};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};

mod population;
use population::{Demand, Lens, Plays, Ranked};

const MOUNT_LIMIT: usize = crate::online::effects::SLOTS - 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MountClass(usize);

#[derive(Clone, Copy)]
pub struct MountObservation {
    pub owner: u64,
    pub generation: u32,
    pub class: MountClass,
    pub tick: f64,
    pub position: [f64; 3],
    pub rotation: [f64; 4],
    pub velocity: [f64; 3],
    pub health: f64,
    pub thrusting: bool,
    /// How hard the Enhanced deck effect blows, 0 to 1 (0: not at all).
    pub deck: f64,
    /// Taking off or landing: the Enhanced lift jets burn.
    pub lifting: bool,
    /// Metres from the craft's origin down to the surface under it (infinite: none near).
    pub ground: f64,
    /// How far the craft's takeoff clip has run: 0 on the deck, 1 in flight.
    pub lift: f64,
    /// Resting on a deck with its pilot aboard: the Enhanced idle shimmer shows.
    pub idle: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Damage,
    Thrust,
    Contrail,
    /// Enhanced exhaust (generated from the thrust mounts when the pack is read):
    /// the plume burns as the thrust does, the boost flare by the contrail rule,
    /// the deck effect on the surface under a nozzle while the craft takes off,
    /// lands or hovers low, the lift blast at the nozzles while it takes off
    /// or lands, the idle shimmer while it rests on a deck with its pilot aboard,
    /// and the wake of hot air behind a nozzle whenever the thrust burns.
    Plume,
    Boost,
    Deck,
    Lift,
    Idle,
    Wake,
}
impl Kind {
    /// Whether the kind burns at all: a craft's own effects always, the
    /// generated ones only with Enhanced exhaust.
    fn enabled(&self, enhanced: bool) -> bool {
        match self {
            Kind::Plume | Kind::Boost | Kind::Deck | Kind::Lift | Kind::Idle | Kind::Wake => enhanced,
            Kind::Damage | Kind::Thrust | Kind::Contrail => true,
        }
    }
}

/// What a craft's Enhanced deck, lift and idle effects read this frame.
#[derive(Clone, Copy, Default)]
struct Surface {
    deck: f64,
    lifting: bool,
    /// How far the craft's takeoff clip has run: 0 on the deck, 1 in flight.
    lift: f64,
    idle: bool,
}

/// Lifts at which a mount's joint motion is sampled, evenly from 0 to 1.
const LIFT_SAMPLES: usize = 17;

/// How a mount's joint has moved from its bind pose at each sampled lift, as the
/// craft's takeoff clip poses its rig (an X-wing's engines swing out with its
/// wings): `Some` only for a joint the clip moves.
type JointMotion = Box<[[f64; 16]; LIFT_SAMPLES]>;

fn joint_motion(found: &bfe_content::content::CraftRig, joint: &str) -> Option<JointMotion> {
    let source = found.takeoff.as_ref()?;
    let bones = bfe_content::Value::Object(std::rc::Rc::new(bfe_content::value::Object::from_written(vec![(
        std::rc::Rc::from("bones"),
        found.bones.clone(),
    )])));
    let desc = bfe_pose::rig::content::hull_records(&bfe_content::Value::Null, &bones, &[], Vec::new(), true);
    let root = desc.bones.iter()
        .position(|b| matches!(b.name.to_ascii_lowercase().as_str(), "dummyroot" | "dummy_root"))
        .unwrap_or(0);
    let mut rig = bfe_pose::rig::hull::HullRig::new(&desc);
    let node = rig.tree.node_mut(rig.root);
    node.matrix_auto_update = false;
    node.matrix = Matrix4::default();
    let id = rig.named(Some(joint))?;
    let bind = |rig: &mut bfe_pose::rig::hull::HullRig| {
        for (i, &n) in rig.bones.iter().enumerate() {
            let node = rig.tree.node_mut(n);
            node.copy_quaternion(&rig.bind_q[i]);
            node.position = rig.bind_p[i];
        }
        rig.tree.update_matrix_world(rig.root, true);
    };
    bind(&mut rig);
    let mut unbind = rig.tree.node(id).matrix_world;
    unbind.invert();
    let clip = bfe_pose::rig::content::clip(source);
    let mut pose = bfe_pose::Pose::new(rig.bones.len(), root as i32);
    let mut table: JointMotion = Box::new([[0.; 16]; LIFT_SAMPLES]);
    let mut moves = false;
    for (k, row) in table.iter_mut().enumerate() {
        let lift = k as f64 / (LIFT_SAMPLES - 1) as f64;
        pose.clear();
        pose.add(&clip, lift * source.duration, 1.0, false);
        pose.apply_out();
        for (i, &n) in rig.bones.iter().enumerate() {
            let node = rig.tree.node_mut(n);
            if pose.w[i] > 1e-6 {
                let q = &pose.out[7 * i..];
                node.set_quaternion(q[0], q[1], q[2], q[3]);
                node.position.set(q[4], q[5], q[6]);
            } else {
                node.copy_quaternion(&rig.bind_q[i]);
                node.position = rig.bind_p[i];
            }
            // The root keeps its bind position, as the drawn craft's does
            // (flight_view `CraftRig::pose_at`).
            if i == root {
                node.position = rig.bind_p[i];
            }
        }
        rig.tree.update_matrix_world(rig.root, true);
        let mut moved = rig.tree.node(id).matrix_world;
        moved.multiply(&unbind);
        *row = moved.elements;
        moves |= row.iter().zip(Matrix4::default().elements).any(|(a, b)| (a - b).abs() > 1e-6);
    }
    moves.then_some(table)
}

/// The joint's motion at `lift`, between its two nearest samples.
fn motion_at(table: &JointMotion, lift: f64) -> Matrix4 {
    let at = lift.clamp(0., 1.) * (LIFT_SAMPLES - 1) as f64;
    let k = (at.floor() as usize).min(LIFT_SAMPLES - 2);
    let f = at - k as f64;
    Matrix4 { elements: std::array::from_fn(|i| table[k][i] + (table[k + 1][i] - table[k][i]) * f) }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "kind")]
    kind: Kind,
    #[serde(rename = "effect")]
    effect: String,
    #[serde(rename = "matrix")]
    local: [f64; 16],
    /// The bone the mount hangs from (its matrix is in the model's space at the bind pose).
    #[serde(default, rename = "joint")]
    joint: String,
    /// How that bone moves as the takeoff clip runs (see `joint_motion`).
    #[serde(skip)]
    motion: Option<JointMotion>,
    #[serde(skip)]
    group: Option<usize>,
    #[serde(skip)]
    demand: Demand,
    #[serde(skip)]
    needs_motion: bool,
    /// Whether the mount's effect keeps burning (an emitter without a particle
    /// limit) rather than burning out after its bursts (`lasting`).
    #[serde(skip)]
    lasts: bool,
    #[serde(default)]
    start_percent: f64,
    #[serde(default)]
    stop_percent: f64,
    #[serde(default = "one")]
    effect_scale: f64,
    #[serde(default)]
    inherit_velocity: f64,
    #[serde(default)]
    effect_min_scale: f64,
    #[serde(default = "one")]
    effect_max_scale: f64,
    #[serde(default)]
    effect_scale_start: f64,
    /// ContrailEffectMinSpeed; the game's class default is 1.1, and a contrail
    /// whose value is under 0.5 is never drawn.
    #[serde(default = "contrail_min_speed")]
    effect_min_speed: f64,
}
fn contrail_min_speed() -> f64 {
    1.1
}
impl Mount {
    fn for_source(&self, source: Source) -> bool {
        !matches!((source, &self.kind),
            (Source::Engine, Kind::Damage) | (Source::Hull, Kind::Thrust | Kind::Contrail | Kind::Plume | Kind::Boost | Kind::Deck | Kind::Lift | Kind::Idle | Kind::Wake))
    }
}
fn one() -> f64 {
    1.
}

/// What the Enhanced exhaust is made from: a craft class whose any of these an enabled mod changed
/// keeps its own exhaust alone (bfe_content::mods_changes).
const EXHAUST_LOOK: &[&str] = &[
    "base", "ThrustEffect", "ThrustAttachPoint", "ThrustAttachOffset", "ThrustEffectMinScale", "ThrustEffectMaxScale",
    "ThrustEffectScaleStart", "ContrailEffect", "ContrailAttachPoint", "ContrailAttachOffset",
    "ContrailEffectMinScale", "ContrailEffectMaxScale", "ContrailEffectScaleStart", "ContrailEffectMinSpeed",
    "MinSpeed", "MaxSpeed", "BoostSpeed",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Class {
    mounts: Vec<Mount>,
    min_speed: f64,
    max_speed: f64,
    #[serde(default)]
    boost_speed: f64,
    max_health: f64,
    /// An enabled mod changed the craft's own exhaust: the Enhanced kinds, made from it, step aside.
    #[serde(skip)]
    classic: bool,
}
impl Class {
    /// A damage effect burns while the health fraction is below its start and,
    /// for a positive stop, at or above its stop, each with a ten-thousandth of
    /// slack, and while the body has health left (the 2005 game's comparisons).
    /// Whether the body has been damaged at all is the caller's: see `Body::damaged`.
    fn scale(&self, m: &Mount, health: f64, speed: f64, thrust: bool, surface: Surface) -> Option<f64> {
        if matches!(m.kind, Kind::Damage) {
            const SLACK: f64 = 1e-4;
            let fraction = health / self.max_health;
            let stop = m.stop_percent / 100.;
            // A stop that small is read as two ten-thousandths.
            let stop = if stop > 0. && stop <= 2. * SLACK { 2. * SLACK } else { stop };
            return (self.max_health > 0.
                && health > SLACK
                && fraction < m.start_percent / 100. + SLACK
                && (stop <= 0. || fraction >= stop - SLACK))
                .then_some(m.effect_scale);
        }
        if matches!(m.kind, Kind::Deck) {
            return (surface.deck > 0.).then_some(1.);
        }
        if matches!(m.kind, Kind::Lift) {
            return (surface.lifting && surface.deck > 0.).then_some(0.6 + 0.4 * surface.deck.min(1.));
        }
        if matches!(m.kind, Kind::Idle) {
            return surface.idle.then_some(1.);
        }
        if matches!(m.kind, Kind::Wake) {
            return thrust.then_some(1.);
        }
        if matches!(m.kind, Kind::Thrust | Kind::Plume) && !thrust {
            return None;
        }
        if matches!(m.kind, Kind::Contrail | Kind::Boost) {
            // The 2005 game's contrails: only a mount whose ContrailEffectMinSpeed
            // is at least 0.5, only past MaxSpeed and a tenth of the way on to
            // BoostSpeed, scaled from EffectMinScale to EffectMaxScale up to
            // BoostSpeed (one and a half times that start without a boost).
            if m.effect_min_speed < 0.5 {
                return None;
            }
            let start = self.max_speed + (self.boost_speed - self.max_speed) * 0.1;
            let top = if self.boost_speed > start { self.boost_speed } else { start * 1.5 };
            if speed < start || top <= start {
                return None;
            }
            let f = ((speed - start) / (top - start)).clamp(0., 1.);
            let scale = m.effect_min_scale + (m.effect_max_scale - m.effect_min_scale) * f;
            return (scale > 0.).then_some(scale);
        }
        // The ramp starts its share of the way from MinSpeed to MaxSpeed and
        // runs on to the larger of MaxSpeed and BoostSpeed; only its bottom
        // is clamped.
        let max_speed = if self.max_speed == 0. { 1. } else { self.max_speed };
        let top_speed = max_speed.max(self.boost_speed);
        let start = self.min_speed + (max_speed - self.min_speed) * m.effect_scale_start;
        let f = if top_speed > start {
            ((speed - start) / (top_speed - start)).max(0.)
        } else {
            0.
        };
        let scale = m.effect_min_scale + (m.effect_max_scale - m.effect_min_scale) * f;
        (scale > 0.).then_some(scale)
    }
}

/// A guided remote's engine (a steered rocket), read from its own class record:
/// its flame (`ThrustEffect*`) and its contrail (`ContrailEffect*`) are scaled by
/// its airspeed with the same rule as a craft's mounts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::online) struct RemoteEngine {
    min_speed: f64,
    max_speed: f64,
    boost_speed: f64,
    /// EffectMinScale, EffectMaxScale, EffectScaleStart.
    thrust: [f64; 3],
    /// The same, then EffectMinSpeed.
    contrail: [f64; 4],
}

impl RemoteEngine {
    pub(in crate::online) fn read(def: &Value) -> Self {
        let n = |key: &str, default: f64| {
            def.get(key)
                .and_then(|v| v.as_f64().or_else(|| v.as_str()?.split_whitespace().next()?.parse().ok()))
                .filter(|v: &f64| v.is_finite())
                .unwrap_or(default)
        };
        Self {
            min_speed: n("MinSpeed", 0.),
            max_speed: n("MaxSpeed", 0.),
            boost_speed: n("BoostSpeed", 0.),
            thrust: [n("ThrustEffectMinScale", 0.), n("ThrustEffectMaxScale", 1.), n("ThrustEffectScaleStart", 0.)],
            contrail: [
                n("ContrailEffectMinScale", 0.),
                n("ContrailEffectMaxScale", 1.),
                n("ContrailEffectScaleStart", 0.),
                n("ContrailEffectMinSpeed", 1.1),
            ],
        }
    }

    /// The flame's and the contrail's scale at `speed`; None where the rule shows none.
    pub(in crate::online) fn scales(&self, speed: f64) -> (Option<f64>, Option<f64>) {
        let class = Class { mounts: Vec::new(), min_speed: self.min_speed, max_speed: self.max_speed, boost_speed: self.boost_speed, max_health: 1., classic: false };
        let mount = |kind, [min, max, start, min_speed]: [f64; 4]| Mount {
            kind,
            effect: String::new(),
            local: [0.; 16],
            joint: String::new(),
            motion: None,
            group: None,
            demand: Demand::default(),
            needs_motion: false,
            lasts: false,
            start_percent: 0.,
            stop_percent: 0.,
            effect_scale: 1.,
            inherit_velocity: 0.,
            effect_min_scale: min,
            effect_max_scale: max,
            effect_scale_start: start,
            effect_min_speed: min_speed,
        };
        let [min, max, start] = self.thrust;
        (
            class.scale(&mount(Kind::Thrust, [min, max, start, 0.]), 1., speed, true, Surface::default()),
            class.scale(&mount(Kind::Contrail, self.contrail), 1., speed, true, Surface::default()),
        )
    }
}

fn parse_speed(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) if n.is_finite() && *n > 0. => Some(*n),
        Value::String(s) => s
            .split_whitespace()
            .next()
            .and_then(|tok| tok.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n > 0.),
        _ => None,
    }
}

/// Whether an effect keeps burning until it is stopped: one of its emitters has
/// no particle limit (`MaxParticles` below zero). One whose every emitter has a
/// limit burns out after its bursts (a spark spray).
fn lasting(content: &bfe_presentation::Content, group: usize) -> bool {
    content.groups.get(group).is_some_and(|emitters| {
        emitters.iter().any(|&i| content.definitions.get(i).is_some_and(|d| d.max_particles.iter().all(|v| *v < 0.)))
    })
}

fn boost_speed_for(battle: &BattleContent, class_name: &str) -> Option<f64> {
    let mut found = None;
    for side in &battle.content.battle.sides {
        let Some(units) = side.units.as_object() else {
            continue;
        };
        for (name, def) in units.entries() {
            if !name.eq_ignore_ascii_case(class_name) {
                continue;
            }
            if let Some(props) = def.get("properties") {
                if let Some(obj) = props.as_object() {
                    for (k, v) in obj.entries() {
                        if k.eq_ignore_ascii_case("BoostSpeed") {
                            if let Some(s) = parse_speed(v) {
                                found = Some(s);
                            }
                        }
                    }
                } else if let Some(arr) = props.as_array() {
                    for pair in arr {
                        let (Some(k), Some(v)) = (pair.at(0).and_then(Value::as_str), pair.at(1))
                        else {
                            continue;
                        };
                        if k.eq_ignore_ascii_case("BoostSpeed") {
                            if let Some(s) = parse_speed(v) {
                                found = Some(s);
                            }
                        }
                    }
                }
            }
            if let Some(sections) = def.get("vehicleSections").and_then(Value::as_array) {
                for sec in sections {
                    if !sec
                        .get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.eq_ignore_ascii_case("chassis"))
                    {
                        continue;
                    }
                    if let Some(arr) = sec.get("properties").and_then(Value::as_array) {
                        for pair in arr {
                            let (Some(k), Some(v)) =
                                (pair.at(0).and_then(Value::as_str), pair.at(1))
                            else {
                                continue;
                            };
                            if k.eq_ignore_ascii_case("BoostSpeed") {
                                if let Some(s) = parse_speed(v) {
                                    found = Some(s);
                                }
                            }
                        }
                    }
                }
            }
            if found.is_some() {
                return found;
            }
        }
    }
    found
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Vehicle,
    Building,
    Recorded,
    Engine,
    Hull,
}
const OBSERVED: [Source; 3] = [Source::Recorded, Source::Engine, Source::Hull];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Life {
    generation: u32,
    retired: bool,
}

fn newer(generation: u32, previous: u32) -> bool {
    let distance = generation.wrapping_sub(previous);
    distance != 0 && distance < (1 << 31)
}

struct Body {
    source: Source,
    prev: MountObservation,
    next: MountObservation,
    alive: bool,
    view: ViewState,
    /// The tick of this life's earliest observation whose health differs
    /// from the one before it (minus infinity for a life first seen damaged).
    changed: Option<f64>,
}
impl Body {
    /// Whether the health of this life has changed: the 2005 game looks at a
    /// body's damage effects again at every change, also back at full health.
    /// Before any change a band that reaches full health shows only an effect
    /// that lasts (a shield generator's intact tank and beam, an engine room's
    /// steam): one that burns out (a console's spark burst) went off when the
    /// mission was built, before anyone could see it, so it stays out.
    fn damaged(&self, tick: f64) -> bool {
        self.changed.is_some_and(|at| tick >= at)
    }
    fn first_seen(s: &MountObservation, full: f64) -> Option<f64> {
        (s.health < full).then_some(f64::NEG_INFINITY)
    }
    fn moving(&self, tick: f64) -> bool {
        let (a, b) = (&self.prev, &self.next);
        let interval = b.tick - a.tick;
        // A repeated display frame may precede the next fixed-step publication.
        // Keep the last moving pose through up to a quarter second of jitter.
        // A newer stationary pose stops the strip immediately.
        interval > 0. && tick <= b.tick + interval.max(15.)
            && (a.position != b.position
                || (a.rotation != b.rotation && a.rotation != b.rotation.map(|n| -n)))
    }

    fn at(&self, tick: f64) -> (Matrix4, [f64; 3], f64, bool, Surface, f64) {
        let (a, b) = (&self.prev, &self.next);
        let t = if b.tick > a.tick {
            ((tick - a.tick) / (b.tick - a.tick)).clamp(0., 1.)
        } else {
            1.
        };
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        let pos = std::array::from_fn::<_, 3, _>(|i| lerp(a.position[i], b.position[i]));
        let vel = std::array::from_fn(|i| lerp(a.velocity[i], b.velocity[i]));
        let mut rot = [0.; 4];
        Quaternion::slerp_flat(&mut rot, 0, &a.rotation, 0, &b.rotation, 0, t);
        let mut matrix = Matrix4::default();
        matrix.compose(
            &Vector3::new(pos[0], pos[1], pos[2]),
            &Quaternion::new(rot[0], rot[1], rot[2], rot[3]),
            &Vector3::new(1., 1., 1.),
        );
        let state = if t < 1. { a } else { b };
        (matrix, vel, state.health, state.thrusting, Surface { deck: state.deck, lifting: state.lifting, lift: state.lift, idle: state.idle }, state.ground)
    }
}

struct ViewState {
    inside: bool,
    sockets: usize,
    rate: Option<f64>,
}

struct Live {
    handle: u32,
    seen: bool,
    plays: Plays,
}

pub(super) struct Mounts {
    classes: Vec<(String, Class)>,
    class_ids: HashMap<u32, MountClass>,
    vehicles: Vec<Option<MountClass>>,
    placed: Vec<Option<MountObservation>>,
    bodies: Vec<Body>,
    body_index: HashMap<(Source, u64), usize>,
    // External pose, throttle and hull publications share the same life for an owner.
    lives: HashMap<u64, Life>,
    retired: VecDeque<(u64, u32)>,
    // Only sockets with live particles occupy an entry, irrespective of the class size.
    live: HashMap<(Source, u64, u32, MountClass, usize), Live>,
    ranked: Vec<Ranked>,
    scratch: Vec<Ranked>,
    budget: usize,
    lens: Lens,
    /// Seconds of display time, for how long a burnt-out effect rests.
    clock: f64,
    pub(super) refused: u32,
    /// Enhanced exhaust adds the speed-reactive plume and boost flare.
    pub(super) enhanced: bool,
}
impl Mounts {
    pub fn new(
        pack: &Value,
        registry: &[String],
        groups: &[(String, usize)],
        battle: &BattleContent,
        content: &bfe_presentation::Content,
    ) -> Result<Self, String> {
        let mut classes = Vec::new();
        if let Some(map) = pack.get("mounts").and_then(Value::as_object) {
            for (name, data) in map.entries() {
                let mut class: Class = match serde_json::from_value(authored_json(data)) {
                    Ok(class) => class,
                    Err(e) => {
                        eprintln!("Skipping mission effect mounts for {name}: {e}");
                        continue;
                    }
                };
                if class.boost_speed <= 0. {
                    class.boost_speed = boost_speed_for(battle, name).unwrap_or(0.);
                }
                let rig = battle.craft_rigs.iter().find(|r| r.class.eq_ignore_ascii_case(name));
                for m in &mut class.mounts {
                    if let Some(rig) = rig.filter(|_| !matches!(m.joint.to_ascii_lowercase().as_str(), "" | "dummyroot" | "dummy_root")) {
                        m.motion = joint_motion(rig, &m.joint);
                    }
                    m.group = group(groups, &m.effect);
                    if let Some(group) = m.group {
                        m.demand = Demand::of(content, group);
                        m.lasts = lasting(content, group);
                        // A stationary socket cannot span a strip between identical births.
                        m.needs_motion = matches!(m.kind, Kind::Contrail)
                            && m.inherit_velocity == 0.
                            && content.groups[group].iter().all(|&i| {
                                let d = &content.definitions[i];
                                let sp = &d.spawner;
                                d.geometry.r#type == "trail" && d.register_step
                                    && sp.position_scale == [0.; 2] && sp.velocity_scale == [0.; 2]
                                    && sp.inherit_velocity == [0.; 2]
                                    && sp.offset.iter().all(|v| v[0] == v[1])
                                    && d.transformer.position.iter().all(|k| k.r#move.is_none()
                                        && k.reach.is_none() && k.accelerate.is_none())
                            });
                    }
                }
                let changes = &battle.mod_changes;
                class.classic = changes.class_look("entc", name, EXHAUST_LOOK)
                    || class.mounts.iter().any(|m| matches!(m.kind, Kind::Thrust | Kind::Contrail) && changes.effect(&m.effect));
                if class.classic {
                    crate::online::mod_look("craft exhaust", name);
                }
                classes.push((name.to_string(), class));
            }
        }
        let lookup = |name: &str| {
            classes
                .iter()
                .position(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(MountClass)
        };
        let vehicles = std::iter::once(None)
            .chain(registry.iter().map(|n| lookup(n)))
            .collect();
        let instances = battle
            .content
            .battle
            .props
            .as_ref()
            .and_then(|p| p.get("instances"));
        let placed = bfe_sim::world::admit::rows::props::live_sources(&battle.content.battle)
            .into_iter()
            .enumerate()
            .map(|(id, index)| {
                let data = instances?.at(index)?;
                let class = lookup(data.get("class")?.as_str()?)?;
                let vals = data.get("matrix")?.as_array()?;
                if vals.len() != 16 {
                    return None;
                }
                let mut m = Matrix4::default();
                for (d, v) in m.elements.iter_mut().zip(vals) {
                    *d = v.as_f64()?;
                }
                let (mut pos, mut rot, mut scale) = (
                    Vector3::default(),
                    Quaternion::default(),
                    Vector3::default(),
                );
                m.decompose(&mut pos, &mut rot, &mut scale);
                Some(MountObservation {
                    owner: id as u64,
                    generation: 0,
                    class,
                    tick: 0.,
                    position: [pos.x, pos.y, pos.z],
                    rotation: [rot.x, rot.y, rot.z, rot.w],
                    velocity: [0.; 3],
                    health: classes[class.0].1.max_health,
                    thrusting: false,
                    deck: 0.,
                    lifting: false,
                    ground: f64::INFINITY,
                    lift: 1.,
                    idle: false,
                })
            })
            .collect();
        Ok(Self {
            refused: 0,
            enhanced: false,
            class_ids: classes
                .iter()
                .enumerate()
                .map(|(i, (name, _))| (bfe_content::zero_hash::fnv1a(name), MountClass(i)))
                .collect(),
            classes,
            vehicles,
            placed,
            bodies: Vec::with_capacity(net_limits::RECORDS),
            body_index: HashMap::with_capacity(net_limits::RECORDS * 2),
            lives: HashMap::with_capacity(net_limits::RECORDS * 2),
            retired: VecDeque::with_capacity(net_limits::RECORDS),
            live: HashMap::with_capacity(MOUNT_LIMIT * 2),
            ranked: Vec::with_capacity(net_limits::RECORDS),
            scratch: Vec::with_capacity(net_limits::RECORDS),
            budget: super::particle_limit(pack) * 3 / 4,
            lens: Lens::default(),
            clock: 0.,
        })
    }
    pub fn camera(&mut self, values: &[f64]) {
        self.lens.update(values);
    }
    pub fn class(&self, name: &str) -> Option<MountClass> {
        self.classes
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(MountClass)
    }
    pub fn observe(&mut self, s: MountObservation) {
        self.push(Source::Recorded, s);
    }
    pub fn retire(&mut self, owner: u64, generation: u32) {
        if let Some(life) = self.lives.get(&owner) {
            if life.generation == generation && life.retired
                || life.generation != generation && !newer(generation, life.generation)
            {
                return;
            }
        }
        self.remove_observed(owner);
        // Keep a bounded replay window after despawn. Active owners never age out.
        if self.retired.len() == self.retired.capacity() {
            if let Some((id, old)) = self.retired.pop_front() {
                if self.lives.get(&id)
                    == Some(&Life {
                        generation: old,
                        retired: true,
                    })
                {
                    self.lives.remove(&id);
                }
            }
        }
        self.retired.push_back((owner, generation));
        self.lives.insert(
            owner,
            Life {
                generation,
                retired: true,
            },
        );
    }
    fn remove_observed(&mut self, owner: u64) {
        for source in OBSERVED {
            if let Some(&i) = self.body_index.get(&(source, owner)) {
                self.remove(i);
            }
        }
    }
    pub(super) fn engine(&mut self, body: super::EffectBody, thrusting: bool) -> bool {
        let Some(&class) = self.class_ids.get(&body.class) else {
            return false;
        };
        self.push(Source::Engine, body.sample(class, 0., thrusting))
    }
    pub(super) fn damage(&mut self, body: super::EffectBody, fraction: f64) -> bool {
        self.hull(Source::Hull, body, false, fraction)
    }
    /// A craft where the display draws it this frame, at the display's own tick.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ship_drawn(&mut self, body: super::EffectBody, tick: f64, thrusting: bool, deck: f64, lifting: bool, ground: f64, lift: f64, idle: bool, fraction: f64) -> bool {
        let Some(&class) = self.class_ids.get(&body.class).filter(|_| fraction.is_finite()) else {
            return false;
        };
        let health = fraction.clamp(0., 1.) * self.classes[class.0].1.max_health;
        self.push(Source::Recorded, MountObservation { tick, deck, lifting, ground, lift, idle, ..body.sample(class, health, thrusting) })
    }
    fn hull(
        &mut self,
        source: Source,
        body: super::EffectBody,
        thrusting: bool,
        fraction: f64,
    ) -> bool {
        if !fraction.is_finite() {
            return false;
        }
        let Some(&class) = self.class_ids.get(&body.class) else {
            return false;
        };
        let health = fraction.clamp(0., 1.) * self.classes[class.0].1.max_health;
        self.push(source, body.sample(class, health, thrusting))
    }
    fn remove(&mut self, i: usize) {
        let body = self.bodies.swap_remove(i);
        self.body_index.remove(&(body.source, body.next.owner));
        if let Some(moved) = self.bodies.get(i) {
            self.body_index.insert((moved.source, moved.next.owner), i);
        }
    }
    fn push(&mut self, source: Source, s: MountObservation) -> bool {
        if s.class.0 >= self.classes.len()
            || !s.tick.is_finite()
            || !s.health.is_finite()
            || !s
                .position
                .iter()
                .chain(&s.rotation)
                .chain(&s.velocity)
                .all(|x| x.is_finite())
        {
            return false;
        }
        let full = self.classes[s.class.0].1.max_health;
        let observed = OBSERVED.contains(&source);
        let next = Life {
            generation: s.generation,
            retired: false,
        };
        if observed {
            if let Some(&current) = self.lives.get(&s.owner) {
                if current != next {
                    if !newer(s.generation, current.generation) {
                        return false;
                    }
                    self.remove_observed(s.owner);
                }
            }
        }
        if let Some(&i) = self.body_index.get(&(source, s.owner)) {
            let body = &mut self.bodies[i];
            body.alive = true;
            if body.next.generation != s.generation && !newer(s.generation, body.next.generation)
                || body.next.generation == s.generation && s.tick < body.next.tick
            {
                return false;
            }
            if body.next.generation != s.generation || body.next.class != s.class {
                body.view = ViewState { inside: false, sockets: 0, rate: None };
                body.prev = s;
                body.next = s;
                body.changed = Body::first_seen(&s, full);
            } else if s.tick >= body.next.tick {
                if body.changed.is_none() && s.health != body.next.health {
                    body.changed = Some(s.tick);
                }
                if s.tick > body.next.tick {
                    body.prev = body.next;
                }
                body.next = s;
            }
        } else if self.bodies.len() < self.bodies.capacity() {
            self.body_index.insert((source, s.owner), self.bodies.len());
            self.bodies.push(Body {
                source,
                prev: s,
                next: s,
                alive: true,
                view: ViewState { inside: false, sockets: 0, rate: None },
                changed: Body::first_seen(&s, full),
            });
        } else {
            self.refused = self.refused.saturating_add(1);
            return false;
        }
        if observed {
            self.lives.insert(s.owner, next);
        }
        true
    }
    pub fn frame(&mut self, receiver: &Receiver, tick: f64, effects: &mut Spawner) {
        let dt = effects.owner.input[bfe_presentation::layout::frame::DT].max(0.);
        self.clock += dt;
        for b in &mut self.bodies {
            b.alive = b.source != Source::Vehicle;
        }
        for row in receiver
            .active()
            .filter(|r| r[r::KIND] == kind::VEHICLE as f64 && r[r::DEAD] == 0.)
        {
            let Some(class) = self
                .vehicles
                .get(row[r::CLASS_ID] as usize)
                .copied()
                .flatten()
            else {
                continue;
            };
            self.push(
                Source::Vehicle,
                MountObservation {
                    class,
                    owner: row[r::ID] as u64,
                    generation: row[r::GENERATION] as u32,
                    tick: row[r::TICK],
                    position: std::array::from_fn(|i| row[r::POSITION + i]),
                    rotation: std::array::from_fn(|i| row[r::QUATERNION + i]),
                    velocity: std::array::from_fn(|i| row[r::VELOCITY + i]),
                    health: row[r::HEALTH],
                    thrusting: (1. ..=3.).contains(&row[r::STATE]),
                    deck: 0.,
                    lifting: false,
                    ground: f64::INFINITY,
                    lift: 1.,
                    idle: false,
                },
            );
        }
        for field in receiver
            .publications
            .iter()
            .filter(|f| f.row[r::KIND] == kind::SUMMARY as f64 && f.row[r::SCHEMA] == 7.)
        {
            type State<'a> = (
                usize,
                &'a str,
                Option<f64>,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
                serde::de::IgnoredAny,
            );
            let Ok(state) = serde_json::from_slice::<State>(&field.bytes[..field.length]) else {
                continue;
            };
            let Some(mut sample) = self.placed.get(state.0).copied().flatten() else {
                continue;
            };
            let Some(health) = state.2 else {
                continue;
            };
            sample.health = if state.1 == "built" { health } else { 0. };
            sample.tick = field.row[r::TICK];
            self.push(Source::Building, sample);
        }
        for i in (0..self.bodies.len()).rev() {
            if !self.bodies[i].alive {
                self.remove(i);
            }
        }
        for v in self.live.values_mut() {
            v.seen = false;
        }
        self.ranked.clear();
        for (index, body) in self.bodies.iter_mut().enumerate() {
            let (root, velocity, health, thrusting, surface, _) = body.at(tick);
            let speed = velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
            let at = [root.elements[12], root.elements[13], root.elements[14]];
            let (inside, distance) = self.lens.rank(at, body.view.inside);
            body.view.inside = inside;
            let mut row = Ranked::new(index, body.source, &body.next, inside, distance);
            row.previous = body.view.sockets;
            body.view.sockets = 0;
            let class = &self.classes[body.next.class.0].1;
            let moving = body.moving(tick);
            let damaged = body.damaged(tick);
            for m in &class.mounts {
                if (!m.needs_motion || moving) && m.for_source(body.source) && m.group.is_some()
                    && (damaged || !matches!(m.kind, Kind::Damage) || m.lasts)
                    && m.kind.enabled(self.enhanced && !class.classic)
                    && class.scale(m, health, speed, thrusting, surface).is_some() {
                    row.demand += m.demand.0;
                    row.sockets += 1;
                }
            }
            if row.sockets > 0 { self.ranked.push(row); }
        }
        population::distribute(&mut self.ranked, &mut self.scratch, self.budget, MOUNT_LIMIT);
        let blend = -(-dt / 0.18).exp_m1();
        for row in &mut self.ranked {
            let body = &mut self.bodies[row.index];
            body.view.sockets = row.sockets;
            let rate = body.view.rate.get_or_insert(row.rate);
            *rate += (row.rate - *rate) * blend;
            row.rate = *rate;
        }
        // A new fleet or a change of throttle can raise demand immediately.
        let charged: f64 = self.ranked.iter().map(|r| r.rate * r.demand).sum();
        let normalize = (self.budget as f64 / charged).min(1.);
        for row in &mut self.ranked {
            if row.sockets == 0 { continue; }
            row.rate *= normalize;
            let body = &self.bodies[row.index];
            let s = &body.next;
            let class = &self.classes[s.class.0].1;
            let (root, velocity, health, thrusting, surface, ground) = body.at(tick);
            let speed = velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
            let mut sockets = row.sockets;
            let moving = body.moving(tick);
            let damaged = body.damaged(tick);
            for (i, m) in class.mounts.iter().enumerate() {
                if sockets == 0 { break; }
                if (m.needs_motion && !moving) || !m.for_source(body.source) { continue; }
                if !damaged && matches!(m.kind, Kind::Damage) && !m.lasts { continue; }
                if !m.kind.enabled(self.enhanced && !class.classic) { continue; }
                let Some(group) = m.group else { continue };
                let Some(scale) = class.scale(m, health, speed, thrusting, surface) else { continue };
                sockets -= 1;
                let key = (body.source, s.owner, s.generation, s.class, i);
                let mut local = Matrix4::default();
                local.elements = m.local;
                if let Some(motion) = &m.motion {
                    let mut moved = motion_at(motion, surface.lift);
                    moved.multiply(&local);
                    local = moved;
                }
                let mut matrix = root;
                matrix.multiply(&local);
                let (mut pos, mut rot, mut scl) = (
                    Vector3::default(),
                    Quaternion::default(),
                    Vector3::default(),
                );
                matrix.decompose(&mut pos, &mut rot, &mut scl);
                // The deck effect lies on the surface under its nozzle, upright in
                // the world, so its smoke spreads along the floor at any height.
                let (at, turn) = if matches!(m.kind, Kind::Deck) {
                    ([pos.x, root.elements[13] - ground + 0.3, pos.z], [0., 0., 0., 1.])
                } else {
                    ([pos.x, pos.y, pos.z], [rot.x, rot.y, rot.z, rot.w])
                };
                let mut current = None;
                if let Some(v) = self.live.get_mut(&key) {
                    if effects.playing(v.handle) {
                        v.seen = true;
                        current = Some(v.handle);
                    } else if !v.plays.may_restart(self.clock, row.rate) {
                        // A burnt-out effect (a spark's few bursts) plays again after a
                        // rest that keeps its mean population at its rate.
                        v.seen = true;
                        continue;
                    }
                }
                let handle = if let Some(handle) = current {
                    handle
                } else {
                    let Some(handle) = effects.start_turned(
                        group,
                        at,
                        velocity,
                        turn,
                        (s.owner as u32).wrapping_add(i as u32),
                    ) else {
                        self.refused = self.refused.saturating_add(1);
                        continue;
                    };
                    self.live.insert(key, Live { handle, seen: true, plays: Plays::started(self.clock) });
                    handle
                };
                // The deck effect thins as the craft climbs away from the surface.
                let rate = if matches!(m.kind, Kind::Deck) { row.rate * surface.deck.min(1.) } else { row.rate };
                effects.mount_rate(handle, rate, dt);
                effects.scale(handle, scale, m.inherit_velocity);
                effects.sync(handle, at, Some(turn), Some(velocity));
            }
        }
        self.live
            .retain(|_, v| v.seen || !effects.try_stop(v.handle));
    }
    pub(super) fn active_emitters(&self) -> [usize; 4] {
        let mut counts = [0; 4];
        for &(source, _, _, class, index) in self.live.keys() {
            let mount = &self.classes[class.0].1.mounts[index];
            let category = match mount.kind {
                Kind::Thrust | Kind::Plume | Kind::Boost | Kind::Deck | Kind::Lift | Kind::Idle | Kind::Wake => 0,
                Kind::Contrail => 1,
                Kind::Damage if source == Source::Building => 3,
                Kind::Damage => 2,
            };
            counts[category] += 1;
        }
        counts
    }

    pub fn reset(&mut self, effects: &mut Spawner) {
        for (_, v) in self.live.drain() {
            effects.stop(v.handle);
        }
        self.lives.clear();
        self.retired.clear();
        self.body_index.clear();
        self.bodies.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Mounts {
        let class: Class =
            serde_json::from_str(r#"{"minSpeed":3,"maxSpeed":21,"maxHealth":81,"mounts":[]}"#)
                .unwrap();
        Mounts {
            classes: vec![("loom".into(), class)],
            class_ids: [(7, MountClass(0))].into(),
            vehicles: vec![],
            placed: vec![],
            bodies: Vec::with_capacity(8),
            body_index: HashMap::with_capacity(16),
            lives: HashMap::with_capacity(16),
            retired: VecDeque::with_capacity(8),
            live: HashMap::new(),
            ranked: Vec::with_capacity(8),
            scratch: Vec::with_capacity(8),
            budget: 24,
            lens: Lens::default(),
            clock: 0.,
            refused: 0,
            enhanced: false,
        }
    }
    #[test]
    fn independent_thrust_and_damage_samples_survive_slot_reuse() {
        let mut mounts = fixture();
        let a = super::super::EffectBody {
            class: 7,
            owner: 24,
            generation: 5,
            tick: 7,
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            velocity: [0.; 3],
        };
        let b = super::super::EffectBody { owner: 9, ..a };
        assert!(mounts.engine(a, true) && mounts.damage(a, 0.75) && mounts.engine(b, false));
        assert_eq!(
            mounts.bodies[mounts.body_index[&(Source::Hull, a.owner)]]
                .next
                .health,
            60.75
        );
        mounts.retire(a.owner, 4);
        assert_eq!(mounts.bodies.len(), 3);
        mounts.retire(a.owner, 5);
        assert_eq!(mounts.bodies.len(), 1);
        assert_eq!(
            mounts.bodies[mounts.body_index[&(Source::Engine, b.owner)]]
                .next
                .owner,
            9
        );
        assert!(mounts.engine(super::super::EffectBody { generation: 6, ..b }, true));
        assert_eq!(mounts.bodies[0].prev.generation, 6);
        assert!(!mounts.damage(b, f64::NAN));
    }
    #[test]
    fn late_lives_cannot_reposition_or_orphan_the_current_mounts() {
        let mut mounts = fixture();
        for old in [5, u32::MAX] {
            let current = super::super::EffectBody {
                class: 7,
                owner: 24,
                generation: old.wrapping_add(1),
                tick: 100,
                position: [3., 2., 1.],
                rotation: [0., 0., 0., 1.],
                velocity: [0.; 3],
            };
            let late = super::super::EffectBody {
                generation: old,
                tick: 90,
                position: [-900., 0., 0.],
                ..current
            };
            assert!(mounts.engine(late, true));
            assert!(mounts.damage(late, 0.2));
            assert!(mounts.engine(current, true));
            assert!(!mounts.damage(late, 0.2)); // Hull has not published the new life yet.
            assert!(mounts.damage(current, 0.8));
            assert!(!mounts.engine(late, false));
            assert!(!mounts.damage(super::super::EffectBody { tick: 101, ..late }, 0.2));
            let ambiguous = super::super::EffectBody {
                generation: current.generation.wrapping_add(1 << 31),
                ..current
            };
            assert!(!mounts.engine(ambiguous, true));
            mounts.retire(current.owner, old);
            assert_eq!(mounts.bodies.len(), 2);
            assert!(mounts
                .bodies
                .iter()
                .all(|b| b.next.position == current.position));
            assert_eq!(
                mounts.bodies[mounts.body_index[&(Source::Hull, 24)]]
                    .next
                    .health,
                81. * 0.8
            );
            mounts.retire(current.owner, current.generation);
            assert!(mounts.bodies.is_empty());
            assert!(!mounts.engine(current, true));
            assert!(!mounts.damage(late, 0.2));
            mounts = fixture();
        }
    }
    fn band(start: f64, stop: f64) -> Mount {
        serde_json::from_value(serde_json::json!({
            "kind":"damage","effect":"crackle","matrix":vec![0.; 16],
            "StartPercent":start, "StopPercent":stop, "EffectScale":1.3
        }))
        .unwrap()
    }
    #[test]
    fn an_effect_bound_to_a_health_band_is_off_above_it() {
        let class: Class =
            serde_json::from_str(r#"{"minSpeed":0,"maxSpeed":0,"maxHealth":250,"mounts":[]}"#)
                .unwrap();
        let m = band(40., 16.);
        for (health, shown) in [
            (250., false),
            (112.5, false),
            (100.03, false),
            (100., true),
            (70., true),
            (40., true),
            (39.9, false),
            (0., false),
        ] {
            assert_eq!(class.scale(&m, health, 0., false, Surface::default()).is_some(), shown, "{health}");
        }
        // Without a stop the effect lasts while any health is left.
        let open = band(30., 0.);
        assert!(class.scale(&open, 0.5, 0., false, Surface::default()).is_some());
        assert!(class.scale(&open, 0., 0., false, Surface::default()).is_none());
    }
    // An invented rig: a root and a wing 2 m out whose takeoff clip turns it 30
    // degrees about z. A nozzle mounted 1 m further out on the wing (in the model
    // space at the bind pose) follows the wing: on the deck it is where the matrix
    // says, in flight it has turned with the wing; a root-mounted one never moves.
    #[test]
    fn a_nozzle_on_a_moving_joint_follows_the_takeoff_clip() {
        let mut data = Vec::new();
        for degrees in [0.0_f64, 15.0, 30.0] {
            let half = degrees.to_radians() / 2.0;
            data.extend([0.0, 0.0, half.sin() as f32, half.cos() as f32, 2.0, 0.0, 0.0]);
        }
        let floats: std::rc::Rc<[f32]> = data.into();
        let end = floats.len();
        let rig = bfe_content::content::CraftRig {
            class: "skiff".into(),
            model: "skiff".into(),
            bones: bfe_content::json::parse(r#"[{"name":"dummyroot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"wing","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,2,0,0,1]}]"#).unwrap(),
            parts: Vec::new(),
            takeoff: Some(bfe_content::clips::Clip {
                name: "takeoff".into(), fps: 30.0, frames: bfe_content::Value::Number(3.0), tracks: vec![1.0],
                floats, start: 0, end, duration: 2.0 / 30.0, root_motion: false, stride: 0.0, speed: 0.0,
            }),
        };
        assert!(joint_motion(&rig, "dummyroot").is_none());
        let motion = joint_motion(&rig, "WING").expect("the wing moves");
        let nozzle = |lift: f64| {
            let mut at = motion_at(&motion, lift);
            let mut mount = Matrix4::default();
            mount.make_translation(3.0, 0.0, 0.0);
            at.multiply(&mount);
            [at.elements[12], at.elements[13]]
        };
        let [x, y] = nozzle(0.0);
        assert!((x - 3.0).abs() < 1e-6 && y.abs() < 1e-6, "deck: {x} {y}");
        let [x, y] = nozzle(1.0);
        let turned = 30.0_f64.to_radians();
        assert!((x - (2.0 + turned.cos())).abs() < 1e-5 && (y - turned.sin()).abs() < 1e-5, "flight: {x} {y}");
    }

    // An invented class at full health from its first sight: a lasting glow and a
    // five-spark burst, both in bands that reach full health. The glow burns from
    // the start; the burst, spent unseen when the mission was built, waits for the
    // first change of health.
    #[test]
    fn at_full_health_a_lasting_glow_burns_from_the_start_and_a_burst_waits_for_a_hit() {
        use bfe_presentation::{layout::frame, Limits, Presentation};
        let emitter = |burst: u32, maximum: i32, delay: f64| {
            let color = serde_json::json!({"channels": [[5,5],[7,7],[9,9],[255,255]]});
            serde_json::json!({
                "startDelay":[0,0], "burstDelay":[delay,delay], "burstCount":[burst,burst],
                "maxParticles":[maximum,maximum], "size":[1,1], "color":color, "registerStep":true,
                "spawner":{"shape":"box","box":[[0,0],[0,0],[0,0]],"positionScale":[0,0],
                    "velocityScale":[0,0],"offset":[[0,0],[0,0],[0,0]],"inheritVelocity":[0,0],
                    "size":[1,1],"color":color,"fadeInTime":0,"startRotation":[0,0],"rotationVelocity":[0,0]},
                "transformer":{"lifetime":0.25}, "geometry":{"type":"particle","blend":"add"},
                "child":0, "gpu":false
            })
        };
        let content = serde_json::from_value(serde_json::json!({
            "definitions": [emitter(1, -1, 0.05), emitter(5, 5, 0.01)], "groups": [[], [0], [1]]
        })).unwrap();
        let mut fx = crate::online::effects::Spawner::new(Presentation::new(content,
            Limits { effects: 64, emitters: 64, particles: 128, commands: 64, events: 1024 }));
        fx.enable_mounts();
        fx.owner.input[frame::VERSION] = bfe_presentation::layout::VERSION as f64;
        fx.owner.input[frame::PRESENT] = 1.;
        fx.owner.input[frame::DT] = 1. / 60.;
        let mut class: Class = serde_json::from_value(serde_json::json!({
            "minSpeed":0,"maxSpeed":0,"maxHealth":90,"mounts":[
                {"kind":"damage","effect":"glow","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"StartPercent":100,"StopPercent":70},
                {"kind":"damage","effect":"burst","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"StartPercent":100,"StopPercent":60}]
        })).unwrap();
        for (i, m) in class.mounts.iter_mut().enumerate() {
            m.group = Some(i + 1);
            m.demand = population::Demand::of(fx.owner.content(), i + 1);
            m.lasts = lasting(fx.owner.content(), i + 1);
        }
        assert!(class.mounts[0].lasts && !class.mounts[1].lasts);
        let mut mounts = fixture();
        mounts.classes[0].1 = class;
        let receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        let body = super::super::EffectBody {
            class: 7, owner: 3, generation: 1, tick: 0,
            position: [0.; 3], rotation: [0., 0., 0., 1.], velocity: [0.; 3],
        };
        let mut handles: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
        let run = |mounts: &mut Mounts, fx: &mut crate::online::effects::Spawner, handles: &mut [Vec<u32>; 2], ticks: std::ops::Range<u32>, health: f64| {
            for tick in ticks {
                fx.owner.input[frame::FRAME] = tick as f64;
                fx.owner.input[frame::COMMANDS] = 0.;
                assert!(mounts.damage(super::super::EffectBody { tick, ..body }, health));
                fx.begin_mount_frame();
                mounts.frame(&receiver, tick as f64, fx.mount_player().unwrap());
                fx.frame();
                for (key, live) in &mounts.live {
                    if !handles[key.4].contains(&live.handle) { handles[key.4].push(live.handle); }
                }
            }
        };
        run(&mut mounts, &mut fx, &mut handles, 0..180, 1.);
        let live = |mounts: &Mounts, index: usize| mounts.live.keys().any(|key| key.4 == index);
        assert_eq!(handles[0].len(), 1, "the glow starts once");
        assert!(live(&mounts, 0), "the glow still burns three seconds on");
        assert!(handles[1].is_empty(), "the burst never plays at full health");
        // A hit: the bands decide again and the burst plays.
        run(&mut mounts, &mut fx, &mut handles, 180..200, 0.95);
        assert!(!handles[1].is_empty(), "a hit plays the burst");
    }

    #[test]
    fn a_band_reaching_full_health_waits_for_the_first_change_of_health() {
        let class: Class = serde_json::from_value(serde_json::json!({
            "minSpeed":0,"maxSpeed":0,"maxHealth":90,
            "mounts":[{"kind":"damage","effect":"crackle","matrix":vec![0.; 16],
                "StartPercent":100,"StopPercent":70,"EffectScale":1.3}]
        }))
        .unwrap();
        let mut mounts = fixture();
        mounts.classes[0].1 = class;
        let at = |tick, generation| super::super::EffectBody {
            class: 7,
            owner: 3,
            generation,
            tick,
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            velocity: [0.; 3],
        };
        let shown = |mounts: &Mounts, tick: f64| {
            let body = &mounts.bodies[mounts.body_index[&(Source::Hull, 3)]];
            let class = &mounts.classes[0].1;
            body.damaged(tick) && class.scale(&class.mounts[0], body.at(tick).2, 0., false, Surface::default()).is_some()
        };
        assert!(mounts.damage(at(10, 1), 1.));
        assert!(mounts.damage(at(11, 1), 1.));
        // The band covers full health, but nothing has changed yet.
        assert!(!shown(&mounts, 11.));
        assert!(mounts.damage(at(20, 1), 0.8));
        assert!(!shown(&mounts, 19.5));
        assert!(shown(&mounts, 20.));
        assert!(mounts.damage(at(30, 1), 0.5));
        assert!(!shown(&mounts, 30.));
        // Mended back to full: the game looks again and the band holds.
        assert!(mounts.damage(at(40, 1), 1.));
        assert!(shown(&mounts, 40.));
        // A new life starts undamaged, and one first seen damaged shows at once.
        assert!(mounts.damage(at(50, 2), 1.));
        assert!(!shown(&mounts, 50.));
        assert!(mounts.damage(at(60, 3), 0.9));
        assert!(shown(&mounts, 60.));
    }
    #[test]
    fn a_guided_remotes_flame_and_contrail_scale_with_its_airspeed() {
        let rocket = RemoteEngine::read(&bfe_content::json::parse(
            r#"{"MinSpeed": "20", "MaxSpeed": "26", "BoostSpeed": "60", "ThrustEffectMinScale": "0.3",
                "ThrustEffectMaxScale": "0.9", "ContrailEffectMinScale": "0.0", "ContrailEffectMaxScale": "0.4"}"#,
        ).unwrap());
        let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
        let (flame, trail) = rocket.scales(20.);
        assert!(close(flame, 0.3), "the flame's smallest at its slowest");
        assert_eq!(trail, None, "no contrail at its slowest");
        let (flame, trail) = rocket.scales(40.);
        // The flame ramps from MinSpeed; the contrail follows the game's rule (only past MaxSpeed
        // and a tenth of the way on to BoostSpeed, here 29.4, whole at BoostSpeed).
        assert!(close(flame, 0.6) && close(trail, 0.4 * (40. - 29.4) / (60. - 29.4)), "half way to its boost speed");
        let (flame, trail) = rocket.scales(60.);
        assert!(close(flame, 0.9) && close(trail, 0.4), "the largest at its boost speed");
    }

    #[test]
    fn contrails_follow_speed_while_a_ship_coasts() {
        let class: Class =
            serde_json::from_str(r#"{"minSpeed":1,"maxSpeed":11,"maxHealth":9,"mounts":[]}"#)
                .unwrap();
        let m: Mount = serde_json::from_value(serde_json::json!({
            "kind":"contrail","effect":"ribbon","matrix":vec![0.; 16],
            "EffectMinSpeed":4., "EffectMinScale":0.2, "EffectMaxScale":1.2
        }))
        .unwrap();
        // No boost: the contrail starts at MaxSpeed less a tenth of itself
        // (9.9) and is whole at one and a half times that.
        assert_eq!(class.scale(&m, 8., 3., false, Surface::default()), None);
        assert_eq!(class.scale(&m, 8., 9.8, false, Surface::default()), None);
        assert!((class.scale(&m, 8., 12.375, false, Surface::default()).unwrap() - 0.7).abs() < 1e-9);
        assert!((class.scale(&m, 8., 20., false, Surface::default()).unwrap() - 1.2).abs() < 1e-9);
        // A contrail whose ContrailEffectMinSpeed is under 0.5 is never drawn.
        let off: Mount = serde_json::from_value(serde_json::json!({
            "kind":"contrail","effect":"ribbon","matrix":vec![0.; 16],
            "EffectMinSpeed":0., "EffectMinScale":1.2, "EffectMaxScale":1.8
        }))
        .unwrap();
        assert_eq!(class.scale(&off, 8., 20., false, Surface::default()), None);
    }
    #[test]
    fn thrust_and_contrail_scale_across_boost_speed_without_early_saturation() {
        let class: Class = serde_json::from_str(
            r#"{"minSpeed":20,"maxSpeed":80,"boostSpeed":140,"maxHealth":50,"mounts":[]}"#,
        )
        .unwrap();
        let thrust: Mount = serde_json::from_value(serde_json::json!({
            "kind":"thrust","effect":"plume","matrix":vec![0.; 16],
            "EffectMinScale":0.4, "EffectMaxScale":1.6, "EffectScaleStart":0.5
        }))
        .unwrap();
        let contrail: Mount = serde_json::from_value(serde_json::json!({
            "kind":"contrail","effect":"ribbon","matrix":vec![0.; 16],
            "EffectMinScale":0.2, "EffectMaxScale":1.4
        }))
        .unwrap();
        // Scale start = 20 + (80 - 20) * 0.5 = 50, from MaxSpeed; the ramp runs
        // on to BoostSpeed (140) and is not clamped above it.
        assert!((class.scale(&thrust, 50., 40., true, Surface::default()).unwrap() - 0.4).abs() < 1e-9);
        assert!((class.scale(&thrust, 50., 50., true, Surface::default()).unwrap() - 0.4).abs() < 1e-9);
        assert!((class.scale(&thrust, 50., 80., true, Surface::default()).unwrap() - 0.8).abs() < 1e-9);
        assert!((class.scale(&thrust, 50., 110., true, Surface::default()).unwrap() - 1.2).abs() < 1e-9);
        assert!((class.scale(&thrust, 50., 140., true, Surface::default()).unwrap() - 1.6).abs() < 1e-9);
        assert!((class.scale(&thrust, 50., 170., true, Surface::default()).unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(class.scale(&thrust, 50., 110., false, Surface::default()), None);
        // The contrail (no ContrailEffectMinSpeed: the class default 1.1) shows
        // only past MaxSpeed and a tenth of the way to BoostSpeed (86), growing
        // to its full scale at BoostSpeed.
        assert_eq!(class.scale(&contrail, 50., 80., true, Surface::default()), None);
        assert_eq!(class.scale(&contrail, 50., 85., true, Surface::default()), None);
        assert!((class.scale(&contrail, 50., 113., true, Surface::default()).unwrap() - 0.8).abs() < 1e-9);
        assert!((class.scale(&contrail, 50., 140., true, Surface::default()).unwrap() - 1.4).abs() < 1e-9);
    }
    // Invented craft class: the Enhanced plume burns as its thrust does, the boost
    // flare by the contrail rule, the deck effect while the surface is near, the lift
    // blast only while taking off or landing, the idle shimmer only at rest with a
    // pilot, the wake whenever the thrust burns.
    #[test]
    fn enhanced_exhaust_shows_plume_and_boost_only() {
        let class: Class = serde_json::from_str(r#"{"minSpeed":20,"maxSpeed":60,"boostSpeed":100,"maxHealth":50,"mounts":[
            {"kind":"plume","effect":"p","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"EffectMinScale":0.4,"EffectMaxScale":1.6},
            {"kind":"boost","effect":"b","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1],"EffectMinScale":0.7,"EffectMaxScale":1.3},
            {"kind":"deck","effect":"d","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"kind":"lift","effect":"l","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"kind":"idle","effect":"i","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"kind":"wake","effect":"w","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#).unwrap();
        let [plume, boost, deck, lift, idle, wake] = [&class.mounts[0], &class.mounts[1], &class.mounts[2], &class.mounts[3], &class.mounts[4], &class.mounts[5]];
        // Every generated kind burns with Enhanced exhaust and none with Classic.
        assert!(class.mounts.iter().all(|m| m.kind.enabled(true) && !m.kind.enabled(false)));
        assert_eq!(class.scale(plume, 50., 0., false, Surface::default()), None);
        assert!((class.scale(plume, 50., 0., true, Surface::default()).unwrap() - 0.4).abs() < 1e-9);
        assert!((class.scale(plume, 50., 100., true, Surface::default()).unwrap() - 1.6).abs() < 1e-9);
        assert_eq!(class.scale(boost, 50., 60., true, Surface::default()), None);
        assert!((class.scale(boost, 50., 100., true, Surface::default()).unwrap() - 1.3).abs() < 1e-9);
        let low = |deck: f64, lifting: bool| Surface { deck, lifting, lift: 1., idle: false };
        assert_eq!(class.scale(deck, 50., 0., true, low(0., true)), None);
        assert_eq!(class.scale(deck, 50., 0., true, low(0.4, false)), Some(1.));
        assert_eq!(class.scale(lift, 50., 0., true, low(0.4, false)), None);
        assert!((class.scale(lift, 50., 0., true, low(1., true)).unwrap() - 1.).abs() < 1e-9);
        assert_eq!(class.scale(idle, 50., 0., false, low(1., true)), None);
        assert_eq!(class.scale(idle, 50., 0., false, Surface { idle: true, ..Surface::default() }), Some(1.));
        // The wake keeps its size at any speed and goes out with the thrust.
        assert_eq!(class.scale(wake, 50., 0., true, Surface::default()), Some(1.));
        assert_eq!(class.scale(wake, 50., 100., true, Surface::default()), Some(1.));
        assert_eq!(class.scale(wake, 50., 100., false, Surface::default()), None);
    }

    #[test]
    fn samples_follow_fractional_display_time_and_gate_damage_at_the_observed_tick() {
        let a = MountObservation {
            owner: 7,
            generation: 4,
            class: MountClass(0),
            tick: 17.,
            position: [4., 0., 0.],
            velocity: [1., 2., 3.],
            rotation: [0., 0., 0., 1.],
            health: 32.,
            thrusting: true,
            deck: 0.,
            lifting: false,
            ground: f64::INFINITY,
            lift: 1.,
            idle: false,
        };
        let b = MountObservation {
            tick: 19.,
            position: [12., 0., 0.],
            health: 13.,
            ..a
        };
        let body = Body {
            source: Source::Recorded,
            prev: a,
            next: b,
            alive: true,
            view: ViewState { inside: false, sockets: 0, rate: None },
            changed: None,
        };
        assert_eq!(body.at(17.75).0.elements[12], 7.);
        assert_eq!(body.at(18.99).2, 32.);
        assert_eq!(body.at(19.).2, 13.);
        assert!(body.moving(17.75));
        for tick in [19., 19.42, 20.83, 25., 34.] {
            assert!(body.moving(tick));
        }
        assert!(!body.moving(34.1));
        let mut parked = Body { prev: body.next, ..body };
        parked.next.tick += 1.;
        parked.next.velocity = [12., 0., 0.];
        parked.next.rotation = parked.next.rotation.map(|n| -n);
        assert!(!parked.moving(parked.next.tick));
    }
}
