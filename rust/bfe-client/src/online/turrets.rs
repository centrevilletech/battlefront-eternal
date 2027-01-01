//! Armed buildings retain the shared prop tree and Turret.present owner.
//! Packet callbacks name buildings; a frame publishes all drums, guns and
//! rider sources together, preserving the authored bind and parent turns.
use super::receiver::Receiver;
use super::hull_effects::{Body, ClassFx, Frame, HullEffects};
use crate::local::flight_view::OwnSpaceOverride;
use crate::render_bridge::Bridge;
use bfe_content_native::{placed::{Placements, PosedBounds}, BattleContent};
use bfe_presentation::{
    layout::{prop_frame as f, scene_node as n, turret_presentation_input as t, VERSION},
    network_layout::{net_kind as k, net_record as r},
    props::Props,
    scene::{Input, Node},
    turrets::{BarrelInput, Descriptor},
};
use bfe_render::instances as draw;
use three::{Matrix4, Quaternion, Vector3};
use std::sync::Arc;
use bfe_content::vehicle_swbf2::KickingBarrel;
use bfe_sim::{seats::turrets::{clear_muzzle, TurretSide}, units::shapes::{arr, v3}};

/// The sight on a fixed gun. The client takes a fresh copy when the gunner
/// changes. Neither the soldier's arsenal nor a pending command owns this lens.
#[derive(Clone, Copy)]
pub(super) struct Zoom {
    min: f64,
    max: f64,
    rate: f64,
    pub factor: f64,
}

impl Zoom {
    pub fn read(family: bfe_family::GameFamily, building: &bfe_content::Value) -> Option<Self> {
        use bfe_content::odf::num;
        if family != bfe_family::GameFamily::Swbf2 {
            return None;
        }
        let gun = building.get("weapon")?;
        let min = num(gun.get("ZoomMin"), 1.);
        let max = gun.get("ZoomMax").map_or(min, |v| num(Some(v), 0.));
        let rate = gun.get("ZoomRate").map_or(0., |v| num(Some(v), -1.));
        (min > 1. && max >= min && rate >= 0.).then_some(Self { min, max, rate, factor: 1. })
    }

    pub fn step(&mut self, toggle: bool, closer: bool, farther: bool) {
        if toggle {
            self.factor = if self.factor == 1. {
                self.min
            } else if self.rate == 0. && self.factor < self.max {
                // As for a foot weapon, a zero rate gives discrete steps.
                self.max
            } else {
                1.
            };
        }
        // The power grows by a share of itself, so it changes as fast at 8x as at 2x.
        if self.factor > 1. && closer != farther && self.rate > 0. {
            let share = self.rate * crate::host::STEP;
            self.factor = (self.factor * if closer { 1. + share } else { 1. - share }).clamp(self.min, self.max);
        }
    }

    pub fn look(self, look: &mut crate::generated_input::ClientLook) {
        look.x /= self.factor;
        look.y /= self.factor;
    }

    /// Class-speed turrets add the digital turn to the stick, then clamp.
    /// Send that same sum at sight speed on the existing fractional axes.
    /// A server using the old servo only understands the original turn keys.
    pub fn rates(self, command: &mut crate::generated_input::ClientCommand, flight: &mut crate::generated_input::ClientFlightCommand) {
        use crate::generated_input::ClientHeld;
        if self.factor == 1. {
            return;
        }
        let right = 1 << ClientHeld::TurnRight as u8;
        let left = 1 << ClientHeld::TurnLeft as u8;
        let key = f64::from(command.held & right != 0) - f64::from(command.held & left != 0);
        command.held &= !(right | left);
        flight.pad_axes[0] = (key + flight.pad_axes[0]).clamp(-1., 1.) / self.factor;
        flight.pad_axes[1] /= self.factor;
    }

    /// A ship gun's keys turn it by the tick: at sight speed they are the same
    /// turn as movement of the mouse. The key that worked the sight is not the soldier's.
    pub fn chair(self, command: &mut crate::generated_input::ClientCommand, look: &mut crate::generated_input::ClientLook) {
        use crate::generated_input::{ClientAction, ClientHeld};
        command.actions &= !(1 << ClientAction::Zoom as u8);
        let (right, left) = (1 << ClientHeld::TurnRight as u8, 1 << ClientHeld::TurnLeft as u8);
        if self.factor == 1. || command.held & (right | left) == 0 || command.mouse_scale <= 0. {
            return;
        }
        let key = f64::from(command.held & right != 0) - f64::from(command.held & left != 0);
        command.held &= !(right | left);
        look.x += key * crate::host::STEP * 2048. / (command.mouse_scale * self.factor);
    }
}

/// A turret's aim (yaw, pitch and the gun's own two angles) as the last few
/// snapshots gave it. The drum and gun are drawn between those samples on
/// the playout clock, as soldiers and vehicles are: taken straight from the
/// newest snapshot they turned in steps, 20 a second from a server.
#[derive(Clone, Copy, Default)]
struct AimHistory {
    life: (f64, f64),
    ticks: [f64; AimHistory::SAMPLES],
    aims: [[f64; 4]; AimHistory::SAMPLES],
    // Samples held, oldest first.
    len: usize,
}
impl AimHistory {
    // The playout clock can run ten ticks behind the newest snapshot after a hitch, and Instant
    // Action hears one a tick.
    const SAMPLES: usize = 16;
    /// The aim heard at `tick`, for the turret's life `life` (another life starts afresh).
    fn push(&mut self, life: (f64, f64), tick: f64, aim: [f64; 4]) {
        if self.life != life || self.len != 0 && tick < self.ticks[self.len - 1] {
            self.len = 0;
        }
        self.life = life;
        if self.len != 0 && self.ticks[self.len - 1] == tick {
            self.aims[self.len - 1] = aim;
            return;
        }
        if self.len == Self::SAMPLES {
            self.ticks.copy_within(1.., 0);
            self.aims.copy_within(1.., 0);
            self.len -= 1;
        }
        self.ticks[self.len] = tick;
        self.aims[self.len] = aim;
        self.len += 1;
    }
    /// The aim at `tick`: between the two samples around it, each angle
    /// along its shorter arc; the nearest sample outside what was heard.
    fn sample(&self, tick: f64) -> Option<[f64; 4]> {
        let ticks = &self.ticks[..self.len];
        let after = ticks.iter().position(|t| *t > tick).unwrap_or(self.len);
        if after == 0 || after == self.len {
            return self.len.checked_sub(1).map(|last| self.aims[if after == 0 { 0 } else { last }]);
        }
        let (a, b) = (self.aims[after - 1], self.aims[after]);
        let f = (tick - ticks[after - 1]) / (ticks[after] - ticks[after - 1]);
        Some(std::array::from_fn(|k| {
            let turn = b[k] - a[k];
            a[k] + turn.sin().atan2(turn.cos()) * f
        }))
    }
}
struct Part {
    row: [f64; draw::REC_STRIDE],
    culled: PosedBounds,
    node: usize,
    enclosed: bool,
}
impl Part {
    /// Use the same pose for the draw call and its culling sphere.
    fn drawn(&self, world: &[f64], skin: &[f32]) -> [f64; draw::REC_STRIDE] {
        let mut inverse = Matrix4::default();
        inverse.elements.copy_from_slice(world);
        inverse.invert();
        let mut row = self.row;
        row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(world);
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
        self.culled.place(skin, &mut row);
        row
    }
}
#[derive(Clone, Copy, Debug)]
pub struct TurretMuzzle {
    pub origin: [f64; 3],
    /// Where its barrel begins, when the muzzle is a length along one.
    pub base: Option<[f64; 3]>,
    pub basis: [[f64; 3]; 3],
    pub root_basis: [[f64; 3]; 3],
}
fn normalize_axis(v: [f64; 3], fallback: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len.is_finite() && len > 1e-9 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        fallback
    }
}
fn basis_columns(m: &[f64]) -> [[f64; 3]; 3] {
    [
        normalize_axis([m[0], m[1], m[2]], [1., 0., 0.]),
        normalize_axis([m[4], m[5], m[6]], [0., 1., 0.]),
        normalize_axis([m[8], m[9], m[10]], [0., 0., 1.]),
    ]
}
/// The world's constructor supplies both the barrel order for numbered
/// markers and the gun's bind, camera, slew rates and stops.
fn mounted_solver(
    instance: &bfe_content::Value,
    model: &bfe_content::Value,
    swbf2: bool,
    bones: &[usize],
    muzzles: &mut Vec<usize>,
    lengths: &mut Vec<f64>,
) -> Option<Box<TurretSide>> {
    let geometry = bfe_sim::world::admit::bodies::turret_geometry(instance, model, 0, swbf2).ok()?;
    // Barrels the world fires from by their length are the muzzles here too.
    lengths.clone_from(&geometry.settings.fire_lengths);
    if muzzles.is_empty() || !lengths.is_empty() {
        muzzles.clear();
        muzzles.extend(geometry.settings.fire_points.iter().filter_map(|&i| bones.get(i as usize).copied()));
    }
    geometry.settings.gun?;
    Some(Box::new(bfe_sim::battle::turrets::side(geometry.state, &geometry.settings)))
}

/// Rebuild the gun from the same correction and pending time as its drum.
/// The aim origin includes the chase camera's eye-plane projection.
fn preview_gun(
    gun: &mut TurretSide,
    [yaw, pitch]: [f64; 2],
    baseline: [f64; 2],
    seconds: f64,
    first_person: bool,
    cast: impl FnOnce(Vector3, Vector3) -> Vector3,
) -> Vector3 {
    gun.yaw = yaw;
    gun.pitch = pitch;
    [gun.gun_yaw, gun.gun_pitch] = baseline;
    gun.present();
    let eye = gun.aim_origin(first_person, yaw, pitch);
    let target = cast(eye, gun.view_direction(yaw, pitch));
    gun.pose(seconds, Some(&target));
    target
}

/// A turret without an articulated gun still needs the gunner's eye and
/// view ray. Use the same pivot, up and eye offset as the camera.
fn gunner_eye(camera: &[f64], input: &[f64]) -> ([f64; 3], [f64; 3]) {
    use bfe_presentation::layout::camera_frame as cf;
    let vector = |at: usize| Vector3::new(camera[at], camera[at + 1], camera[at + 2]);
    let mut root = Matrix4::default();
    root.elements.copy_from_slice(&camera[cf::TURRET_ROOT..cf::TURRET_ROOT + 16]);
    let mut pivot = vector(cf::TURRET_PIVOT);
    pivot.apply_matrix4(&root);
    let mut up = vector(cf::TURRET_UP);
    up.transform_direction(&root);
    let yaw = camera[cf::TURRET_FACING] + input[t::YAW];
    let pitch = input[t::PITCH];
    let direction = Vector3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos());
    let mut eye = vector(cf::TURRET_EYE);
    eye.apply_quaternion(&bfe_presentation::cameras::math::look_basis(direction, up)).add(&pivot);
    ([eye.x, eye.y, eye.z], [direction.x, direction.y, direction.z])
}

/// A gun whose weapon names no picture takes the game's plain scope.
fn scope_picture(building: &bfe_content::Value) -> Arc<str> {
    let name = building.get("weapon").and_then(|w| w.get("ScopeTexture")).and_then(bfe_content::Value::as_str);
    name.filter(|name| !name.is_empty()).unwrap_or(bfe_battle_ui::battle2::PLAIN_SCOPE).to_ascii_lowercase().into()
}

// The simulation fires the placed weapon, which can come from the side roster.
// Its class takes precedence over a different weapon that supplied the muzzles.
fn recoil_weapon<'a>(building: &'a bfe_content::Value, muzzle_weapon: &'a str) -> &'a str {
    building
        .get("weapon")
        .and_then(|weapon| weapon.get("class"))
        .and_then(bfe_content::Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(muzzle_weapon)
}

/// Find the furthest barrel vertex near the bore in the model's rest pose.
/// Return its distance along the aim, or None if the bore misses the model.
fn mouth(mark: Vector3, aim: Vector3, metal: impl Iterator<Item = Vector3>) -> Option<f64> {
    const BORE: f64 = 0.3;
    metal
        .filter_map(|mut at| {
            at.sub(&mark);
            let along = at.dot(&aim);
            at.add_scaled_vector(&aim, -along);
            (at.length_sq() <= BORE * BORE).then_some(along)
        })
        .reduce(f64::max)
}

#[derive(Clone, Copy)]
pub(super) struct FlashGun {
    index: usize,
    identity: (u32, u32),
    barrel: usize,
}

/// Whether `node` is `carrier` or hangs from it.
fn carries(nodes: &[Node], carrier: usize, mut node: usize) -> bool {
    while node != carrier {
        let Ok(parent) = usize::try_from(nodes[node].parent) else {
            return false;
        };
        node = parent;
    }
    true
}

/// The barrels a gun's class kicks, as the pose owner takes them, and the one
/// each of its muzzles kicks: the barrel the class ties to that fire point,
/// else, of the barrels it ties to none, the one that carries it, else a lone
/// barrel under a lone muzzle. A barrel tied to another fire point, or to one
/// the model lacks, never kicks for this one.
fn link_barrels(
    authored: &[KickingBarrel],
    muzzles: &[usize],
    nodes: &[Node],
    find: impl Fn(&str) -> Option<usize>,
) -> (Vec<BarrelInput>, Vec<Option<usize>>) {
    // The outer option: whether the class names a fire point for the barrel.
    let found: Vec<(usize, Option<Option<usize>>, f64)> = authored
        .iter()
        .filter_map(|b| {
            let named = b.fire_point.as_deref().map(&find);
            Some((find(&b.node)?, named, b.recoil))
        })
        .collect();
    let lone = (muzzles.len() == 1 && found.len() == 1 && found[0].1.is_none()).then_some(0);
    let kicks = muzzles
        .iter()
        .map(|&muzzle| {
            found
                .iter()
                .position(|b| b.1 == Some(Some(muzzle)))
                .or_else(|| {
                    found
                        .iter()
                        .position(|b| b.1.is_none() && carries(nodes, b.0, muzzle))
                })
                .or(lone)
        })
        .collect();
    (
        found
            .iter()
            .map(|b| BarrelInput {
                node: b.0 as i32,
                recoil: b.2,
            })
            .collect(),
        kicks,
    )
}

/// A replicated shot waiting for the playout clock to reach its tick.
#[derive(Clone, Copy)]
struct PendingKick {
    position: Option<[f64; 3]>,
    tick: f64,
}
const PENDING_KICKS: usize = 32;

/// The skin matrices of a gun as its nodes were last published.
fn update_skin(owner: &Props, turret: &mut Turret) {
    for (i, node) in turret.bones.iter().enumerate() {
        let at = turret.start + node * n::STRIDE + n::WORLD;
        let mut world = Matrix4::default();
        world.elements.copy_from_slice(&owner.nodes[at..at + 16]);
        let mut skin = Matrix4::default();
        skin.multiply_matrices(&world, &turret.inverses[i]);
        for (k, v) in skin.elements.iter().enumerate() {
            turret.skin[i * 16 + k] = *v as f32;
        }
    }
}

struct Turret {
    class_hash: u32,
    // Its place among the live buildings, which records name it by.
    building: Option<usize>,
    instance: usize,
    start: usize,
    bones: Vec<usize>,
    muzzles: Vec<usize>,
    /// How far along its node each muzzle lies: a barrel's length, or 0 at a
    /// fire marker, which gives the tip itself. Empty in the 2004 game.
    lengths: Vec<f64>,
    /// How far along the aim from each muzzle's node its gun's drawn mouth lies.
    mouths: Vec<Option<f64>>,
    aim_node: usize,
    solver: Option<Box<TurretSide>>,
    root_node: usize,
    inverses: Vec<Matrix4>,
    skin: Vec<f32>,
    parts: Vec<Part>,
    id: f64,
    generation: f64,
    shown: bool,
    space_live: bool,
    health: f64,
    node_count: usize,
    effects: Option<ClassFx>,
    body: Body,
    pub clip: Option<String>,
    pub nine: bool,
    camera: Vec<f64>,
    zoom: Option<Zoom>,
    /// The picture round its sight.
    scope: Arc<str>,
    aim: super::seat_view::View,
    heard: AimHistory,
    // The barrel each muzzle kicks, the shots ahead of the playout clock, and
    // the muzzle to take next when a shot says no position.
    kicks: Vec<Option<usize>>,
    pending_kicks: Vec<PendingKick>,
    next_muzzle: usize,
}
impl Turret {
    fn has_kicks(&self) -> bool {
        self.kicks.iter().any(Option::is_some)
    }
}
pub struct Turrets {
    pub owner: Box<Props>,
    rows: Vec<Turret>,
    pub visible: usize,
    pub hidden: Option<usize>,
    /// The hidden gun is out of sight altogether: its gunner looks through its sight.
    pub sighted: bool,
    preview: Box<bfe_presentation::network::preview::Phase>,
    /// The boltEffects setting: a gun flashes at its drawn mouth, not where
    /// the class puts its muzzle, which can hang well ahead of the barrel.
    pub enhanced_flashes: bool,
    /// The aim of the turret the player mans as this frame shows it (the minimap's heading).
    pub gunner_yaw: Option<f64>,
    gunner_target: Option<(usize, Vector3)>,
    /// The turret the player mans, when the battle turns it by its class speeds: its top speed over
    /// its mouse gain (`seat_view::View::mouse_speed_share`), for the Mouse Turn Assist.
    pub gunner_share: Option<f64>,
    // Only guns with shots ahead of the playout clock need another look.
    pending: Vec<usize>,
    by_building: Vec<Option<usize>>,
    epoch: f64,
    mounted_feedback: super::mounted_feedback::MountedFeedback,
}

/// Whether the battle turns 2005 turrets by their class speeds: online when the match's record
/// table names `TURRET_AIM`, and in Instant Action whenever this build runs a 2005 battle.
pub(crate) fn rule_on(receiver: &Receiver) -> bool {
    match &receiver.swbf2_plan {
        Some(plan) => matches!(
            plan.of(bfe_sim::wire::revisions::TURRET_AIM),
            bfe_sim::wire::revisions::Use::Revision(_)
        ),
        None => receiver.control_family == bfe_family::GameFamily::Swbf2,
    }
}
/// The turret the player mans, as a frame shows it: the drum's yaw and pitch in the turret's own
/// frame (what its rig and its camera are given; both add the turret's facing themselves), and
/// the world yaw the gunner looks along, which is that yaw plus the facing (the minimap's heading).
/// `values` are the mounted checkpoint's yaw, pitch and their two rates: the baseline every
/// pending command, and then the look no command has yet, is replayed on. `rule` is a 2005
/// turret's turn by class speeds, with what its gunner asked that it has not turned yet: only
/// when the server runs that rule (its match names the turret aim record); otherwise the servo
/// is predicted, as the server turns it. `zoom` is the gunner's.
#[allow(clippy::too_many_arguments)]
fn gunner_shown(
    preview: &mut bfe_presentation::network::preview::Phase,
    view: &super::seat_view::View,
    facing: f64,
    turret: (f64, f64),
    values: &[f64],
    rule: Option<[f64; 2]>,
    zoom: f64,
    history: &super::replay::History,
) -> ([f64; 2], f64) {
    use bfe_presentation::network_layout::{net_preview_frame as p, net_preview_output as o};
    let a = &mut preview.frame;
    a.fill(0.);
    a[p::ENABLED] = 1.;
    a[p::PREDICTED] = 1.;
    a[p::SCALE] = 1.;
    a[p::ZOOM] = if zoom.is_finite() && zoom > 0. { zoom } else { 1. };
    a[p::TURRET_ACTIVE] = 1.;
    a[p::TURRET_ID] = turret.0;
    a[p::TURRET_GENERATION] = turret.1;
    a[p::TURRET_YAW] = values[0];
    a[p::TURRET_PITCH] = values[1];
    a[p::YAW_VEL] = values[2];
    a[p::PITCH_VEL] = values[3];
    view.preview(a, true);
    // The commands, then the look no command has yet, at the input clock's
    // fraction of the tick that look will drive.
    match rule {
        Some([ask_yaw, ask_pitch]) => {
            a[p::ASK_YAW] = ask_yaw;
            a[p::ASK_PITCH] = ask_pitch;
            history.preview_ahead(preview);
        }
        None => {
            a[p::SLEW] = 0.;
            history.preview(preview);
        }
    }
    preview.present();
    let shown = [preview.output[o::SHOWN_YAW], preview.output[o::SHOWN_PITCH]];
    (shown, facing + shown[0])
}
pub(super) fn copy_nodes(tree: &three::TransformTree, node: three::NodeId, parent: i32, out: &mut Vec<Node>, ids: &mut [usize]) {
    let id = out.len();
    ids[node as usize] = id;
    let n = tree.node(node);
    out.push(Node {
        parent,
        pose: [
            n.position.x,
            n.position.y,
            n.position.z,
            n.quaternion.x,
            n.quaternion.y,
            n.quaternion.z,
            n.quaternion.w,
            n.scale.x,
            n.scale.y,
            n.scale.z,
        ],
        matrix: n.matrix.elements,
        auto: n.matrix_auto_update,
        skinned: false,
    });
    for child in &n.children {
        copy_nodes(tree, *child, id as i32, out, ids);
    }
}
impl Turrets {
    /// The armed buildings, one a loading step at a time.
    pub async fn new(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], effects: &[(String,usize)], class_base: usize) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let placed = bfe_content_native::placed::admit_turrets(content)?;
        let props = content.content.battle.props.as_ref();
        let mut owner = Box::new(Props::new());
        let mut rows = Vec::new();
        // A turret record names its building by its place in
        // LiveObjects.buildings: traps, power-up stations,
        // armed buildings and command posts whose model exists, in order.
        // That is not its place in props.json wherever a door or an
        // animated prop comes first (Cloud City).
        let buildings = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle);
        for (instance, desc) in
            props.and_then(|p| p.get("instances")).and_then(bfe_content::Value::as_array).unwrap_or(&[]).iter().enumerate()
        {
            if desc.get("base").and_then(bfe_content::Value::as_str) != Some("armedbuilding") {
                continue;
            }
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            let model = desc.get("model").and_then(bfe_content::Value::as_str).ok_or("turret has no model")?;
            let rig = props.and_then(|p| p.get("models")).and_then(|models| models.get(model)).ok_or("turret has no rig")?;
            let def = bfe_pose::rig::content::hull_records(&bfe_content::Value::Null, rig, &[], vec![], false);
            let mut hull = bfe_pose::rig::hull::HullRig::try_new(&def)?;
            // Inverses are captured in the unplaced bind frame. Reusing a
            // placed inverse would erase the attached skin's world rounding.
            let inverses = hull
                .bones
                .iter()
                .chain(std::iter::once(&hull.static_bone))
                .map(|id| {
                    let mut m = hull.tree.node(*id).matrix_world;
                    m.invert();
                    m
                })
                .collect::<Vec<_>>();
            let matrix: Vec<f64> =
                desc.get("matrix").and_then(bfe_content::Value::as_array).unwrap_or(&[]).iter().map(|n| n.as_f64().unwrap_or(0.)).collect();
            if matrix.len() != 16 {
                return Err("invalid turret placement".into());
            }
            let root = hull.root;
            hull.tree.node_mut(root).matrix.elements.copy_from_slice(&matrix);
            hull.tree.node_mut(root).matrix_auto_update = false;
            hull.tree.update_matrix_world(root, true);
            let settings = desc.get("settings");
            let text = |key: &str| settings.and_then(|s| s.get(key)).and_then(bfe_content::Value::as_str).unwrap_or("");
            let bone = |name: &str| hull.by_name.get(&name.to_lowercase()).map(|i| hull.bones[i]);
            let drum = bone(text("TurretNodeName"));
            let gun = bone(text("AimerNodeName"));
            let seat = bone(text("PilotPosition")).unwrap_or(root);
            let mut root_turn = Quaternion::default();
            hull.tree.get_world_quaternion(root, &mut root_turn);
            root_turn.invert();
            let mut up = Vector3::new(0., 1., 0.);
            if let Some(drum) = drum {
                let mut turn = Quaternion::default();
                hull.tree.get_world_quaternion(drum, &mut turn);
                let mut local = root_turn;
                local.multiply(&turn);
                up.apply_quaternion(&local).normalize();
            }
            let parent_turn = drum.and_then(|drum| hull.tree.node(drum).parent).map(|parent| {
                let mut turn = Quaternion::default();
                hull.tree.get_world_quaternion(parent, &mut turn);
                let mut local = root_turn;
                local.multiply(&turn);
                local.invert();
                [local.x, local.y, local.z, local.w]
            });
            let gun_bind = gun.map(|gun| {
                let q = hull.tree.node(gun).quaternion;
                [q.x, q.y, q.z, q.w]
            });
            let mut ids = vec![usize::MAX; hull.tree.nodes.len()];
            let mut nodes = Vec::new();
            copy_nodes(&hull.tree, root, -1, &mut nodes, &mut ids);
            let node_count = nodes.len();
            let mut names = vec![String::new(); node_count];
            for (index, bone) in def.bones.iter().enumerate() {
                names[ids[hull.bones[index] as usize]] = bone.name.clone();
            }
            let effects = ClassFx::parse(class_base + instance, desc, names,
                |name| effects.iter().find(|(n,_)| n == name).map(|(_,id)| *id));
            let bones = hull.bones.iter().chain(std::iter::once(&hull.static_bone)).map(|id| ids[*id as usize]).collect::<Vec<_>>();
            let class_name = desc.get("class").and_then(bfe_content::Value::as_str).unwrap_or("");
            let weapon_name = text("WeaponName");
            let mut muzzles = Vec::new();
            let mut muzzle_weapon = weapon_name;
            if let Some(vp) = content
                .content
                .battle
                .swbf2
                .as_ref()
                .and_then(|s| s.map_admission.vehicle_pack.as_ref())
            {
                if let Some(cls) = vp.class(class_name) {
                    let weapon = cls
                        .seats
                        .iter()
                        .flat_map(|seat| seat.weapons.iter())
                        .find(|w| !weapon_name.is_empty() && w.class.eq_ignore_ascii_case(weapon_name) && !w.fire_points.is_empty())
                        .or_else(|| {
                            cls.seats
                                .iter()
                                .flat_map(|seat| seat.weapons.iter())
                                .find(|w| !w.fire_points.is_empty())
                        });
                    if let Some(w) = weapon {
                        for &pt_idx in &w.fire_points {
                            if let Some(pt) = cls.points.get(pt_idx) {
                                let name = pt.name.as_deref().unwrap_or(pt.value.as_str());
                                if let Some(b) = bone(name) {
                                    muzzles.push(ids[b as usize]);
                                }
                            }
                        }
                        if !muzzles.is_empty() {
                            muzzle_weapon = &w.class;
                        }
                    }
                }
            }
            if muzzles.is_empty() {
                if let Some(fp) = settings.and_then(|s| s.get("FirePointName")) {
                    if let Some(name) = fp.as_str() {
                        if let Some(b) = bone(name) {
                            muzzles.push(ids[b as usize]);
                        }
                    } else if let Some(arr) = fp.as_array() {
                        for v in arr {
                            if let Some(name) = v.as_str() {
                                if let Some(b) = bone(name) {
                                    muzzles.push(ids[b as usize]);
                                }
                            }
                        }
                    }
                }
            }
            if muzzles.is_empty() {
                if let Some(b) = bone("hp_fire") {
                    muzzles.push(ids[b as usize]);
                }
            }
            let mut lengths = Vec::new();
            let solver = if gun.is_some() || (muzzles.is_empty() && drum.is_some()) {
                mounted_solver(desc, rig, content.family == bfe_family::GameFamily::Swbf2, &bones, &mut muzzles, &mut lengths)
            } else { None };
            let (barrels, kicks) = if content.family == bfe_family::GameFamily::Swbf2 {
                let class = content
                    .content
                    .battle
                    .map_data
                    .get("classes")
                    .and_then(|c| {
                        c.get(class_name)
                            .or_else(|| c.get(&class_name.to_ascii_lowercase()))
                    });
                let properties =
                    bfe_content::map::read_property_pairs(class.and_then(|c| c.get("properties")));
                let fired = recoil_weapon(desc, muzzle_weapon);
                let authored = bfe_content::vehicle_swbf2::kicking_barrels(&properties, fired);
                let find = |name: &str| bone(name).map(|id| ids[id as usize]);
                lengths.resize(muzzles.len(), 0.);
                link_barrels(&authored, &muzzles, &nodes, find)
            } else {
                Default::default()
            };
            let aim_node = ids[gun.or(drum).unwrap_or(root) as usize];
            // The metal that turns with the gun, in the unplaced bind frame its vertices keep.
            let turns = |joint: u16| bones.get(usize::from(joint)).is_some_and(|&bone| carries(&nodes, aim_node, bone));
            let bind = |node: usize| {
                let mut m = inverses[bones.iter().position(|bone| *bone == node)?];
                m.invert();
                Some(m)
            };
            let mouths = muzzles.iter().zip(&lengths).map(|(&muzzle, &length)| {
                // A named marker is already the author's choice of flash position.
                if length == 0. { return None; }
                let mut mark = Vector3::default();
                mark.set_from_matrix_position(&bind(muzzle)?);
                let aim = v3(basis_columns(&bind(aim_node)?.elements)[2]);
                let parts = placed.parts.iter().filter(|part| part.instance == instance);
                mouth(mark, aim, parts.flat_map(|part| part.positions.as_chunks::<3>().0.iter().zip(part.joints.as_chunks::<4>().0))
                    .filter(|(_, joints)| turns(joints[0]))
                    .map(|(at, _)| v3(at.map(f64::from))))
            }).collect();
            let root_node = ids[root as usize];
            let anim = settings
                .and_then(|s| s.get("Pilot9Pose"))
                .filter(|v| v.truthy())
                .or_else(|| settings.and_then(|s| s.get("PilotAnimation")))
                .and_then(bfe_content::Value::as_str);
            let clip = anim.map(|name| format!("human_{}", name.to_lowercase()));
            let nine = settings.and_then(|s| s.get("Pilot9Pose")).is_some_and(bfe_content::Value::truthy);
            let number = |key: &str, default: f64| bfe_content::odf::num(settings.and_then(|s| s.get(key)), default);
            let start = owner.add_turret(Descriptor {
                scene: Input { nodes, bones: bones.clone(), parent: None },
                seat: ids[seat as usize] as i32,
                source_shown: clip.is_some(),
                turn_rate: number("MaxTurnSpeed", 2.),
                drum: drum.map_or(-1, |id| ids[id as usize] as i32),
                gun: gun.map_or(-1, |id| ids[id as usize] as i32),
                parent_turn,
                gun_bind,
                up: [up.x, up.y, up.z],
                yaw_factor: number("YawTurnFactor", 1.),
                pitch_factor: number("PitchTurnFactor", 1.),
                barrels,
            });
            let parts = placed
                .parts
                .iter()
                .filter(|p| p.instance == instance)
                .map(|p| {
                    let attachment = p.attachment.as_ref().and_then(|name| bone(name));
                    let node = ids[attachment.unwrap_or(root) as usize];
                    let mut parent = attachment;
                    let mut enclosed = drum.is_none() && gun.is_none();
                    while let Some(id) = parent {
                        if Some(id) == drum || Some(id) == gun { enclosed = true; break; }
                        parent = hull.tree.node(id).parent;
                    }
                    (p, node, enclosed)
                })
                .collect::<Vec<_>>();
            let mut recipes = Vec::new();
            for (part, node, enclosed) in parts {
                let part = bfe_content_native::placed::Part {
                    instance: part.instance,
                    attachment: part.attachment.clone(),
                    model: part.model.clone(),
                    source: part.source,
                    colours: part.colours.clone(),
                    geometry_key: part.geometry_key.clone(),
                    matrix: part.matrix,
                    positions: part.positions.clone(),
                    normals: part.normals.clone(),
                    uv: part.uv.clone(),
                    index: part.index.clone(),
                    joints: part.joints.clone(),
                    weights: part.weights.clone(),
                    bones: part.bones.clone(),
                    bind_inverse: part.bind_inverse,
                    center: part.center,
                    radius: part.radius,
                };
                let admission = crate::static_scene::moving_props(bridge, content, textures, Placements { parts: vec![part], deferred: 0 }, shadow_cascades)?;
                for (row, culled) in admission.records.into_iter().zip(admission.bounds) {
                    recipes.push(Part { row, culled, node, enclosed });
                }
            }
            // Camera owns obstruction and easing. Resource admission supplies
            // the same bind-frame pivot, up and authored view as Turret.
            use bfe_presentation::layout::camera_frame as cf;
            let mut camera = vec![0.; cf::STRIDE];
            camera[cf::TURRET_ROOT..cf::TURRET_ROOT + 16].copy_from_slice(&matrix);
            if let Some(bounds) = rig.get("box") {
                for corner in 0..2 {
                    for axis in 0..3 {
                        camera[cf::TURRET_BOUNDS + corner * 3 + axis] = bounds.at(corner).and_then(|v| v.at(axis)).and_then(bfe_content::Value::as_f64).ok_or("invalid turret camera bounds")?;
                    }
                }
                camera[cf::TURRET_HAS_BOUNDS] = 1.;
            }
            let mut pivot = Vector3::default();
            if let Some(drum) = drum {
                hull.tree.get_world_position(drum, &mut pivot);
                let mut inverse = hull.tree.node(root).matrix_world;
                inverse.invert();
                pivot.apply_matrix4(&inverse);
            } else if let Some(v) = settings.and_then(|s| s.get("MountPos").or_else(|| s.get("f2aa4a90"))) {
                let text = bfe_content::odf::to_text(Some(v));
                let xyz: Vec<_> = text.split_whitespace().filter_map(|n| n.parse::<f64>().ok()).collect();
                if xyz.len() >= 3 {
                    pivot.set(xyz[0], xyz[1], xyz[2]);
                }
            }
            camera[cf::TURRET_PIVOT..cf::TURRET_PIVOT + 3].copy_from_slice(&[pivot.x, pivot.y, pivot.z]);
            camera[cf::TURRET_UP..cf::TURRET_UP + 3].copy_from_slice(&[up.x, up.y, up.z]);
            camera[cf::TURRET_FACING] = matrix[8].atan2(matrix[10]);
            let view = bfe_pose::rig::construction::turret_view(settings);
            for (at, key, count) in [
                (cf::TURRET_EYE, "eye", 3),
                (cf::TURRET_CENTER, "center", 3),
                (cf::TURRET_OFFSET, "offset", 3),
                (cf::TURRET_RATES, "moveTension", 6),
            ] {
                for k in 0..count {
                    camera[at + k] = view[key][k].as_f64().unwrap_or(0.);
                }
            }
            for (at, key) in
                [(cf::TURRET_FIRST, "firstFov"), (cf::TURRET_THIRD, "thirdFov"), (cf::TURRET_TILT, "tilt"), (cf::TURRET_AIM, "aimTension")]
            {
                camera[at] = view[key].as_f64().unwrap_or(0.);
            }
            rows.push(Turret {
                class_hash: audio_control::swbf2::zero_hash(class_name),
                instance,
                building: buildings.iter().position(|source| *source == instance),
                start,
                bones,
                muzzles,
                lengths,
                mouths,
                aim_node,
                solver,
                root_node,
                skin: vec![0.; inverses.len() * 16],
                inverses,
                parts: recipes,
                id: -1.,
                generation: 0.,
                shown: true,
                space_live: false,
                health: number("MaxHealth",1000.),
                node_count,
                effects,
                body: Body::default(),
                clip,
                nine,
                camera,
                zoom: Zoom::read(content.family, desc),
                scope: scope_picture(desc),
                aim: {
                    // A 2005 turret turns by its class speeds (seats::turrets::Slew), as the world does.
                    let mut aim = super::seat_view::View::new(&view);
                    if content.family == bfe_family::GameFamily::Swbf2 {
                        aim.slew = Some(bfe_content::odf::swbf2_turret_turn(settings));
                    }
                    aim
                },
                heard: AimHistory::default(),
                kicks,
                pending_kicks: Vec::with_capacity(PENDING_KICKS),
                next_muzzle: 0,
            });
        }
        let mut by_building = vec![None; buildings.len()];
        for (index, turret) in rows.iter().enumerate() {
            if let Some(building) = turret.building {
                by_building[building] = Some(index);
            }
        }
        Ok(Self {
            pending: Vec::with_capacity(rows.iter().filter(|row| row.has_kicks()).count()),
            by_building,
            owner,
            rows,
            visible: 0,
            hidden: None,
            sighted: false,
            preview: Box::default(),
            enhanced_flashes: true,
            gunner_yaw: None,
            gunner_target: None,
            gunner_share: None,
            epoch: 0.,
            mounted_feedback: Default::default(),
        })
    }
    pub(crate) fn cockpit_class(&self, id: u32, generation: u32) -> Option<u32> {
        self.source(id as f64, generation as f64).map(|i| self.rows[i].class_hash)
    }

    pub fn source(&self, id: f64, generation: f64) -> Option<usize> {
        self.rows.iter().position(|t| t.id == id && t.generation == generation && t.shown)
    }
    /// Where a fixed gun points as drawn, manned or not.
    pub(super) fn barrel_direction(&self, mount: (u32, u32)) -> Option<[f64; 3]> {
        let turret = &self.rows[self.source(mount.0.into(), mount.1.into())?];
        let at = turret.start + turret.aim_node * n::STRIDE + n::WORLD;
        Some(basis_columns(&self.owner.nodes[at..at + 16])[2])
    }
    pub fn rider(&self, index: usize) -> Option<(&str, bool)> {
        let t = self.rows.get(index)?;
        Some((t.clip.as_deref().unwrap_or("human_minigun_9pose"), t.nine))
    }
    pub fn muzzle_pose(&self, building: usize, barrel: Option<usize>) -> Option<TurretMuzzle> {
        let index = self
            .rows
            .iter()
            .position(|t| t.building == Some(building) && t.shown)?;
        self.muzzle(index, barrel)
    }
    /// Where the player's own round leaves the gun and along what, as the
    /// world fires it. `blocked` casts from a point along a direction.
    pub fn gun_pose(
        &mut self, gun: super::replay::MountedGun, blocked: impl FnOnce(&Vector3, &Vector3, f64) -> bool,
    ) -> Option<([f64; 3], [f64; 3])> {
        if gun.kind != k::TURRET || gun.seat != 0 || gun.slot != 0 {
            return None;
        }
        let index = self.source(gun.identity.0.into(), gun.identity.1.into())?;
        let turret = &self.rows[index];
        let mut muzzle = self.muzzle(index, Some(gun.barrel))?;
        if turret.aim_node == turret.root_node {
            let (eye, direction) = gunner_eye(&turret.camera, &self.owner.turret_input[index * t::STRIDE..]);
            return Some((if turret.muzzles.is_empty() { eye } else { muzzle.origin }, direction));
        }
        // Fire markers can carry a decorative rotation. As in Turret.muzzle,
        // the gun's own +Z, including its bind turn, gives the direction.
        let at = turret.start + turret.aim_node * n::STRIDE + n::WORLD;
        let mut direction = v3(basis_columns(&self.owner.nodes[at..at + 16])[2]);
        if let Some((_, target)) = self.gunner_target.filter(|(i, _)| *i == index) {
            let turret = &mut self.rows[index];
            if let Some(base) = muzzle.base {
                muzzle.origin = arr(&clear_muzzle(v3(base), v3(muzzle.origin), &target, blocked));
            }
            turret.solver.as_mut()?.fire_direction(&v3(muzzle.origin), &target, &mut direction);
        } else if muzzle.base.is_some() {
            // Without the gunner's sight we cannot tell whether a near target needs
            // the base. Wait for the server's shot.
            return None;
        }
        (direction.length_sq() > 1e-8).then_some((muzzle.origin, arr(&direction)))
    }
    /// Where a round leaves the gun: its fire point with every barrel at rest,
    /// since a kick is drawn only.
    fn muzzle(&self, index: usize, barrel: Option<usize>) -> Option<TurretMuzzle> {
        let turret = self.rows.get(index)?;
        let (node, length) = if !turret.muzzles.is_empty() {
            let barrel = barrel.unwrap_or(0) % turret.muzzles.len();
            (turret.muzzles[barrel], turret.lengths.get(barrel).copied().unwrap_or(0.))
        } else {
            (turret.aim_node, 0.)
        };
        let at = turret.start + node * n::STRIDE + n::WORLD;
        let m = &self.owner.nodes[at..at + 16];
        let root_at = turret.start + turret.root_node * n::STRIDE + n::WORLD;
        let r = &self.owner.nodes[root_at..root_at + 16];
        let mut origin = [m[12], m[13], m[14]];
        if let Some(offset) = self.owner.turret_rest_offset(index, node) {
            for (at, by) in origin.iter_mut().zip(offset) {
                *at += by;
            }
        }
        let base = (length != 0.).then_some(origin);
        for (at, along) in origin.iter_mut().zip(&m[8..11]) {
            *at += along * length;
        }
        Some(TurretMuzzle {
            origin,
            base,
            basis: basis_columns(m),
            root_basis: basis_columns(r),
        })
    }
    /// Resolve the seat once. Keep the chosen barrel even as the gun turns
    /// or its operator moves to another seat before the flash fades.
    pub(super) fn flash_gun(&self, receiver: &Receiver, owner: (u32, u32), from: [f64; 3]) -> Option<FlashGun> {
        let (id, generation, _) = if owner == (receiver.own.id as u32, receiver.own.generation as u32) {
            receiver.own.mount.filter(|_| receiver.own.mount_kind == k::TURRET)?
        } else {
            let actor = receiver.record(k::SOLDIER, owner.0.into(), owner.1.into())?;
            let lease = super::receiver::seat_lease(actor)?;
            if receiver.record(k::VEHICLE, lease.0.into(), lease.1.into()).is_some() {
                return None;
            }
            lease
        };
        let row = receiver.record(k::TURRET, id.into(), generation.into())?;
        let index = (*self.by_building.get(row[r::BUILDING] as usize)?)?;
        let turret = &self.rows[index];
        if turret.lengths.is_empty() || !turret.shown || (turret.id, turret.generation) != (id.into(), generation.into()) {
            return None;
        }
        Some(FlashGun { index, identity: (id, generation), barrel: self.fired_muzzle(index, Some(from)) })
    }

    pub(super) fn flash_pose(&self, gun: FlashGun) -> Option<([f64; 3], [f64; 3])> {
        let turret = self.rows.get(gun.index)?;
        if !turret.shown || (turret.id, turret.generation) != (gun.identity.0.into(), gun.identity.1.into()) {
            return None;
        }
        let node = turret.muzzles[gun.barrel];
        let at = turret.start + node * n::STRIDE + n::WORLD;
        let m = &self.owner.nodes[at..at + 16];
        let aim = turret.start + turret.aim_node * n::STRIDE + n::WORLD;
        let direction = basis_columns(&self.owner.nodes[aim..aim + 16])[2];
        let (along, reach) = match turret.mouths[gun.barrel].filter(|_| self.enhanced_flashes) {
            Some(mouth) => (direction, mouth),
            None => ([m[8], m[9], m[10]], turret.lengths[gun.barrel]),
        };
        Some((std::array::from_fn(|i| m[12 + i] + along[i] * reach), direction))
    }

    fn kicking_gun(&self, receiver: &Receiver, id: f64, generation: f64) -> Option<usize> {
        let row = receiver.record(k::TURRET, id, generation)?;
        let index = (*self.by_building.get(row[r::BUILDING] as usize)?)?;
        let gun = &self.rows[index];
        (gun.shown && gun.has_kicks()).then_some(index)
    }
    fn receive_shots(&mut self, receiver: &Receiver) {
        if self.pending.capacity() == 0 {
            return;
        }
        for field in receiver.publications.iter() {
            let Some(shot) = super::mounted_feedback::MountedShot::read(field) else {
                continue;
            };
            let (id, generation) = (f64::from(shot.mount_id), f64::from(shot.mount_generation));
            // Hulls draw their own guns' kicks.
            if receiver.record(k::VEHICLE, id, generation).is_some() {
                continue;
            }
            let tick = field.row[r::TICK];
            let own = f64::from(shot.owner_id) == receiver.own.id
                && f64::from(shot.owner_generation) == receiver.own.generation;
            let seat = (shot.mount_id, shot.mount_generation, shot.seat);
            if own
                && self.mounted_feedback.claim(
                    shot.owner_generation,
                    seat,
                    shot.weapon_id,
                    shot.channel,
                    tick,
                )
            {
                continue;
            }
            let Some(index) = self.kicking_gun(receiver, id, generation) else {
                continue;
            };
            let pending = &mut self.rows[index].pending_kicks;
            if pending.is_empty() {
                self.pending.push(index);
            }
            if pending.len() == PENDING_KICKS {
                pending.remove(0);
            }
            pending.push(PendingKick {
                position: shot.position,
                tick,
            });
        }
    }

    /// Kick the barrel of every shot the playout clock has reached.
    fn apply_kicks(&mut self, tick: f64) {
        let mut cursor = 0;
        while cursor < self.pending.len() {
            let index = self.pending[cursor];
            while let Some(due) = self.rows[index]
                .pending_kicks
                .iter()
                .position(|shot| shot.tick <= tick)
            {
                let shot = self.rows[index].pending_kicks.remove(due);
                if self.rows[index].kicks.len() > 1 && shot.position.is_some() {
                    self.pose_at(index, shot.tick);
                }
                let muzzle = self.fired_muzzle(index, shot.position);
                let turret = &mut self.rows[index];
                turret.next_muzzle = muzzle + 1;
                if let Some(barrel) = turret.kicks[muzzle] {
                    self.owner.kick_turret(index, barrel, shot.tick / 60.);
                }
            }
            if self.rows[index].pending_kicks.is_empty() {
                self.pending.swap_remove(cursor);
            } else {
                cursor += 1;
            }
        }
    }

    /// Pose a gun as it aimed at `tick`, for the muzzle a shot then left: the
    /// nodes still hold the frame before, or nothing yet. The frame poses it
    /// for drawing afterwards.
    fn pose_at(&mut self, index: usize, tick: f64) {
        let turret = &self.rows[index];
        let mut input = [0.; t::STRIDE];
        input.copy_from_slice(&self.owner.turret_input[index * t::STRIDE..][..t::STRIDE]);
        // A capital ship's gun is aimed by its own snapshots, not by these.
        if let Some(aim) = turret.heard.sample(tick).filter(|_| !turret.space_live) {
            input[t::YAW] = aim[0];
            input[t::PITCH] = aim[1];
            input[t::GUN_YAW] = aim[2];
            input[t::GUN_PITCH] = aim[3];
        }
        self.owner.pose_turret(index, &input, tick / 60.);
    }

    /// The muzzle a shot left: the nearest to where it did, else the next in turn.
    fn fired_muzzle(&self, index: usize, position: Option<[f64; 3]>) -> usize {
        let turret = &self.rows[index];
        let count = turret.kicks.len();
        let Some(from) = position.filter(|_| count > 1) else {
            return turret.next_muzzle % count;
        };
        let away = |muzzle: usize| {
            self.muzzle(index, Some(muzzle)).map_or(f64::INFINITY, |m| {
                m.origin
                    .iter()
                    .zip(from)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f64>()
            })
        };
        (0..count)
            .min_by(|&a, &b| away(a).total_cmp(&away(b)))
            .unwrap_or(0)
    }

    /// Record a locally predicted shot so the player's own gun recoils at once,
    /// and remember it to suppress the returning server copy.
    pub(super) fn kick_predicted(
        &mut self,
        gun: super::replay::MountedGun,
        receiver: &Receiver,
        weapon_id: usize,
        channel: usize,
        shot_tick: f64,
        shown_tick: f64,
    ) -> Option<usize> {
        if gun.kind != k::TURRET || gun.seat != 0 || gun.slot != 0 {
            return None;
        }
        let index = self.kicking_gun(receiver, gun.identity.0.into(), gun.identity.1.into())?;
        let turret = &mut self.rows[index];
        let muzzle = gun.barrel.checked_rem(turret.kicks.len())?;
        let barrel = turret.kicks[muzzle]?;
        turret.next_muzzle = muzzle + 1;
        let seat = (gun.identity.0, gun.identity.1, gun.seat);
        self.mounted_feedback
            .remember(receiver.own.generation as u32, seat, weapon_id, channel, shot_tick);
        self.owner.kick_turret(index, barrel, shown_tick / 60.);
        Some(index)
    }

    /// Draw a gun kicked by local prediction again, after the frame posed it.
    pub(super) fn refresh_recoil(&mut self, index: usize, shown_tick: f64) {
        self.owner.recoil_turret(index, shown_tick / 60.);
        if let Some(turret) = self.rows.get_mut(index).filter(|t| t.shown) {
            update_skin(&self.owner, turret);
        }
    }

    pub(super) fn frame(
        &mut self, receiver: &Receiver, own: Option<&OwnSpaceOverride>, tick: f64, dt: f64,
        effects: &mut HullEffects, sight: &super::replicas::MountedSight<'_>,
    ) {
        let history = sight.input;
        self.gunner_yaw = None;
        self.gunner_target = None;
        self.gunner_share = None;
        let slew_on = rule_on(receiver);
        if self.epoch != receiver.epoch {
            self.epoch = receiver.epoch;
            self.mounted_feedback = Default::default();
            self.pending.clear();
            for (index, turret) in self.rows.iter_mut().enumerate() {
                turret.pending_kicks.clear();
                turret.next_muzzle = 0;
                turret.heard = AimHistory::default();
                self.owner.settle_turret(index);
            }
        }
        for row in receiver.active().filter(|r| r[r::KIND] == k::TURRET as f64) {
            if let Some(&Some(index)) = self.by_building.get(row[r::BUILDING] as usize) {
                let turret = &mut self.rows[index];
                if (turret.id, turret.generation) != (row[r::ID], row[r::GENERATION])
                    || turret.shown != (row[r::STATE] == 1.)
                {
                    if !turret.pending_kicks.is_empty() {
                        self.pending.retain(|&i| i != index);
                        turret.pending_kicks.clear();
                    }
                    turret.heard = AimHistory::default();
                    turret.next_muzzle = 0;
                    self.owner.settle_turret(index);
                }
                turret.id = row[r::ID];
                turret.generation = row[r::GENERATION];
                turret.shown = row[r::STATE] == 1.;
                turret.health = row[r::HEALTH];
                let aim = [row[r::YAW], row[r::PITCH], row[r::GUN_YAW], row[r::GUN_PITCH]];
                // Stamped with the newest snapshot's tick: an unchanged turret is not sent again,
                // so its record's own tick is older than what is known of it.
                turret.heard.push((turret.id, turret.generation), receiver.clock.heard(), aim);
                let aim = turret.heard.sample(receiver.clock.shown).unwrap_or(aim);
                let input = &mut self.owner.turret_input[index * t::STRIDE..][..t::STRIDE];
                input[t::YAW] = aim[0];
                input[t::PITCH] = aim[1];
                input[t::GUN_YAW] = aim[2];
                input[t::GUN_PITCH] = aim[3];
                input[t::YAW_RATE] = 0.;
            }
        }
        if let Some((space, alpha, states)) = receiver.space.as_ref().and_then(|h| h.sample_with_guns(receiver.clock.shown)) {
            for (i, turret) in self.rows.iter_mut().enumerate() {
                if let Some(matrix) = space.placement(turret.instance, alpha) { self.owner.place_turret(i, matrix); }
                let Some(building) = turret.building else { continue };
                let Ok(index) = space.turrets.binary_search_by_key(&building, |t| t.building) else { continue };
                let aim = &space.turrets[index];
                turret.space_live = true;
                let state = states.get(index).filter(|s| s.building == building).unwrap_or(aim);
                turret.shown = state.alive;
                if let Some(health) = state.health {
                    turret.health = f64::from(health);
                }
                let [yaw, pitch] = match own {
                    // The gun the player works follows his aim, which is ahead of the snapshots.
                    Some(OwnSpaceOverride::Chair { chair, turret_aim }) if chair.building == building => *turret_aim,
                    _ => std::array::from_fn(|k| {
                        let delta = aim.current[k] - aim.previous[k];
                        aim.previous[k] + alpha * delta.sin().atan2(delta.cos())
                    }),
                };
                let input = &mut self.owner.turret_input[i*t::STRIDE..][..t::STRIDE];
                input[t::YAW] = yaw;
                input[t::PITCH] = 0.;
                input[t::GUN_YAW] = 0.;
                input[t::GUN_PITCH] = pitch;
            }
        }
        // A gunner's exact mounted checkpoint, rather than the delayed
        // remote drum sample, is the baseline for every pending command.
        if let Ok(Some(mount)) = bfe_sim::prediction::corrections::own_mounted(&receiver.checkpoint[..receiver.checkpoint_length]) {
            if mount.mode == 3 {
                if let Some(index) = self.source(mount.id as f64, mount.generation as f64) {
                    let turret = &mut self.rows[index];
                    let facing = turret.camera[bfe_presentation::layout::camera_frame::TURRET_FACING];
                    let (shown, heading) = {
                        let rule = turret.aim.slew.filter(|_| slew_on).map(|_| {
                            receiver.own.turret_ask
                                .filter(|&(ask_tick, id, _)| ask_tick == receiver.own.tick && id == mount.id)
                                .map_or([0.; 2], |(_, _, ask)| ask)
                        });
                        // Keep the world's combat zoom here. The gun's sight
                        // already scaled each command before it entered history.
                        gunner_shown(&mut self.preview, &turret.aim, facing, (mount.id as f64, mount.generation as f64), &mount.values[..mount.value_count],
                            rule, receiver.own.zoom, history)
                    };
                    let input = &mut self.owner.turret_input[index * t::STRIDE..][..t::STRIDE];
                    input[t::YAW] = shown[0];
                    input[t::PITCH] = shown[1];
                    self.gunner_yaw = Some(heading);
                    self.gunner_share = turret.aim.mouse_speed_share().filter(|_| slew_on);
                    let baseline = [mount.values[4], mount.values[5]];
                    let angles = if let Some(gun) = turret.solver.as_mut() {
                        use bfe_presentation::network_layout::net_preview_frame as p;
                        let ticks = self.preview.frame[p::COMMANDS] + history.loose.alpha.clamp(0., 1.);
                        let target = preview_gun(gun, shown, baseline, ticks / 60., sight.first_person, |eye, dir| sight.point(eye, dir));
                        self.gunner_target = Some((index, target));
                        [gun.gun_yaw, gun.gun_pitch]
                    } else {
                        baseline
                    };
                    [input[t::GUN_YAW], input[t::GUN_PITCH]] = angles;
                }
            }
        }
        self.receive_shots(receiver);
        self.apply_kicks(tick);
        self.owner.input[f::VERSION] = VERSION as f64;
        self.owner.input[f::DT] = dt;
        self.owner.input[f::TICK] = tick;
        self.owner.frame();
        self.visible = 0;
        for turret in &mut self.rows {
            if let Some(fx) = &turret.effects {
                if turret.id >= 0. || turret.space_live {
                    effects.hull(fx, &mut turret.body, Frame {
                        key: (1u64 << 49) | turret.building.unwrap_or(0) as u64,
                        generation: turret.generation as u32,
                        state: if turret.shown { 0 } else { 2 }, dying: 0., health: turret.health,
                        thrusting: false, velocity: [0.;3], water: None,
                        nodes: Some((&self.owner.nodes[turret.start..turret.start+turret.node_count*n::STRIDE], n::STRIDE, n::WORLD)),
                    },dt);
                }
            }
            if !turret.shown {
                continue;
            }
            self.visible += 1;
            update_skin(&self.owner, turret);
        }
    }
    pub fn camera(&self, id: f64, generation: f64, x: &mut [f64]) -> Option<usize> {
        let index = self.source(id, generation)?;
        self.seat_camera(index, id, x);
        Some(index)
    }
    /// The gun a chair works, where it is placed now, aimed as it is drawn.
    pub fn chair_camera(&self, index: usize, x: &mut [f64]) {
        use bfe_presentation::layout::camera_frame as f;
        // Apart from the numbered records' ids.
        self.seat_camera(index, -2. - index as f64, x);
        let turret = &self.rows[index];
        let at = turret.start + turret.root_node * n::STRIDE + n::WORLD;
        x[f::TURRET_ROOT..f::TURRET_ROOT + 16].copy_from_slice(&self.owner.nodes[at..at + 16]);
        // A gun hangs under a ship as well as standing on it: its aim is its mounting's.
        let mut root = [0.; 16];
        root.copy_from_slice(&self.owner.nodes[at..at + 16]);
        let input = &self.owner.turret_input[index * t::STRIDE..];
        let along = bfe_sim::space::local::terminal::chair_aim_direction([input[t::YAW], input[t::GUN_PITCH]], &root);
        x[f::TURRET_CANONICAL_DIRECTION] = 1.;
        x[f::TURRET_DIRECTION..f::TURRET_DIRECTION + 3].copy_from_slice(&along);
    }
    pub fn building(&self, building: usize) -> Option<usize> {
        self.rows.iter().position(|t| t.building == Some(building))
    }
    fn seat_camera(&self, index: usize, id: f64, x: &mut [f64]) {
        use bfe_presentation::layout::camera_frame as f;
        let turret = &self.rows[index];
        x[f::TURRET_ACTIVE] = 1.;
        x[f::TURRET_ID] = id;
        for (at, count) in [
            (f::TURRET_ROOT, 16),
            (f::TURRET_PIVOT, 3),
            (f::TURRET_UP, 3),
            (f::TURRET_EYE, 3),
            (f::TURRET_CENTER, 3),
            (f::TURRET_OFFSET, 3),
            (f::TURRET_RATES, 6),
            (f::TURRET_BOUNDS, 6),
        ] {
            x[at..at + count].copy_from_slice(&turret.camera[at..at + count]);
        }
        for at in [f::TURRET_FACING, f::TURRET_FIRST, f::TURRET_THIRD, f::TURRET_TILT, f::TURRET_AIM, f::TURRET_HAS_BOUNDS] {
            x[at] = turret.camera[at];
        }
        let input = &self.owner.turret_input[index * t::STRIDE..];
        x[f::TURRET_YAW] = input[t::YAW];
        x[f::TURRET_PITCH] = input[t::PITCH];
    }
    /// The view a gun's class forces and its class.
    pub fn seat_view(&self, index: usize) -> (u8, u32) {
        (self.rows[index].aim.force_mode, self.rows[index].class_hash)
    }
    pub fn scope(&self, index: usize) -> &Arc<str> {
        &self.rows[index].scope
    }
    pub fn scope_names(&self) -> impl Iterator<Item = &str> {
        self.rows.iter().filter(|t| t.zoom.is_some()).map(|t| &*t.scope)
    }
    /// The sight of the gun a chair works.
    pub(super) fn chair_zoom(&self, index: usize, receiver: &Receiver) -> Option<Zoom> {
        self.rows[index].zoom.filter(|_| receiver.own.alive && self.rows[index].shown)
    }
    pub(super) fn zoom(&self, index: usize, receiver: &Receiver) -> Option<Zoom> {
        let turret = &self.rows[index];
        let sight = turret.zoom?;
        // A retained rig can outlive the last record for that building.
        let row = receiver.record(k::TURRET, turret.id, turret.generation)?;
        (receiver.own.alive && receiver.own.remote.is_none() && !receiver.space_mounted()
            && row[r::STATE] == 1. && row[r::BUILDING] == turret.building? as f64).then_some(sight)
    }
    // Shadow storage covers the largest admitted rig, including models that
    // have not appeared in a snapshot yet.
    pub fn max_bones(&self) -> usize {
        self.rows.iter().map(|turret| turret.inverses.len()).max().unwrap_or(1)
    }
    pub fn record_budget(&self) -> usize {
        let all: usize = self.rows.iter().filter(|t| t.shown).map(|t| t.parts.len()).sum();
        all - self.hidden_shadow_budget().0
    }
    /// Enclosed parts are published only in the shadow suffix.
    pub fn hidden_shadow_budget(&self) -> (usize, usize) {
        self.hidden
            .and_then(|index| self.rows.get(index))
            .filter(|t| t.shown)
            .map_or((0, 0), |t| {
                let parts = t.parts.iter().filter(|p| self.sighted || p.enclosed).count();
                (parts, parts * t.inverses.len())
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
        for (index, t) in self.rows.iter().enumerate() {
            if !t.shown {
                continue;
            }
            for (part_index,part) in t.parts.iter().enumerate() {
                if (self.hidden == Some(index) && (self.sighted || part.enclosed)) != hidden { continue; }
                let count = t.inverses.len();
                if records == draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(1);
                    continue;
                }
                if bones + count > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                    continue;
                }
                let at = t.start + part.node * n::STRIDE + n::WORLD;
                let world = &self.owner.nodes[at..at + 16];
                let mut row = part.drawn(world, &t.skin);
                row[draw::REC_MOTION_ID] = motion_id(t.id, index);
                row[draw::REC_MOTION_GENERATION] = t.generation;
                row[draw::REC_MOTION_PART] = part_index as f64;
                row[draw::REC_BONES] = count as f64;
                row[draw::REC_BONE_AT] = bones as f64;
                bridge.r.core.bones[bones * 16..(bones + count) * 16].copy_from_slice(&t.skin);
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
                bones += count;
            }
        }
        (records, bones)
    }
}

// A space placement can be presented solely from the interpolated space
// snapshot. Its ordinary entity id stays -1 until a network row arrives.
// The roster slot is stable for the whole map even when draw rows compact.
fn motion_id(id: f64, slot: usize) -> f64 {
    if id < 0. {
        // Namespace 6 follows building looks (5). Switching to namespace 4
        // when a network id arrives also starts a new motion history.
        25_769_803_776. + slot as f64
    } else {
        17_179_869_184. + id
    }
}

#[cfg(test)]
mod gunner_tests {
    use super::gunner_shown;
    use crate::online::{replay::History, seat_view::View};
    use bfe_presentation::network::preview::Phase;

    #[test]
    fn fixed_and_stepped_turret_sights_ignore_directional_holds() {
        for (gun, steps) in [
            (r#"{"weapon":{"ZoomMin":2.25}}"#, &[2.25, 1.][..]),
            (r#"{"weapon":{"ZoomMin":2.25,"ZoomMax":5,"ZoomRate":0}}"#, &[2.25, 5., 1.][..]),
        ] {
            let building = bfe_content::json::parse(gun).unwrap();
            let mut zoom = super::Zoom::read(bfe_family::GameFamily::Swbf2, &building).unwrap();
            for &expected in steps {
                zoom.step(true, false, false);
                zoom.step(false, true, false);
                assert_eq!(zoom.factor, expected);
            }
        }
    }

    /// Every gun a player can work in the stock battles named magnifies through its own
    /// scope, on the ground and aboard ship, but the mortar, which has no sight.
    #[test]
    #[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
    fn prepared_player_guns_have_their_stock_sights() {
        use bfe_content::{odf::{num, to_text}, Value};
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("prepared 2005 content folder"));
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let maps = std::env::var("BFE_TEST_MAPS").unwrap_or_else(|_| "end1:gcw:con,hot1:gcw:con,kas2:cw:con,spa1:gcw:ass,spa6:cw:ass".into());
        for pick in maps.split(',') {
            let [map, era, mode] = <[&str; 3]>::try_from(pick.split(':').collect::<Vec<_>>()).unwrap();
            let query = format!("?map={map}&era={era}&mode={mode}&seed=1");
            let content = crate::scene::Scene::online_content_swbf2(&root, map, &query, textures, None).unwrap();
            let rows = content.content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array).unwrap();
            let mut seen = std::collections::BTreeMap::new();
            for desc in rows.iter().filter(|d| d.get("base").and_then(Value::as_str) == Some("armedbuilding")) {
                let class = desc.get("class").and_then(Value::as_str).unwrap_or("");
                let settings = desc.get("settings");
                let pilot = to_text(settings.and_then(|s| s.get("PilotType")));
                if pilot.eq_ignore_ascii_case("self") { continue; }
                // A capital ship's own parts are armed buildings without a gun.
                let Some(gun) = desc.get("weapon") else { continue };
                let rate = num(gun.get("ZoomRate"), 0.);
                let sight = super::Zoom::read(bfe_family::GameFamily::Swbf2, desc).map(|z| (z.min, z.max, z.rate));
                assert_eq!(sight.is_some(), !class.contains("mortar") || class.contains("lasermortar"), "{map} {class}: {gun:?}");
                assert!(sight.is_none_or(|(min, max, r)| min >= 2. && max > min && r == rate && r > 0.), "{map} {class} {sight:?}");
                assert_eq!(&*super::scope_picture(desc), "weapon_scope4", "{map} {class}");
                *seen.entry((class.to_owned(), pilot, format!("{sight:?}"))).or_insert(0) += 1;
            }
            eprintln!("{map}: {seen:#?}");
            assert!(!seen.is_empty(), "{map} has a gun to work");
        }
    }

    #[test]
    fn unnumbered_space_placements_do_not_share_history_with_hulls_or_each_other() {
        use super::motion_id;
        let a = motion_id(-1., 0);
        let b = motion_id(-1., 1);
        assert_eq!(a, 6. * 4_294_967_296.);
        assert_eq!(b, a + 1.);
        assert_ne!(b, motion_id(1., 1));
        assert_eq!(motion_id(1., 0), motion_id(1., 7));
    }

    // A turret that faces south-west (2.2 rad from +Z) with its drum 0.3 rad off centre: the
    // rig gets the drum's own angle, the minimap the direction the gunner really looks in.
    #[test]
    fn a_gunners_heading_is_the_turrets_facing_plus_its_drum() {
        let view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.5, 0.5], "turnRate": 2., "filter": 10.}));
        let mut preview = Phase::new();
        let (shown, heading) = gunner_shown(&mut preview, &view, 2.2, (14., 2.), &[0.3, 0.1, 0., 0., 0., 0.], None, 1., &History::default());
        assert!((shown[0] - 0.3).abs() < 1e-12 && (shown[1] - 0.1).abs() < 1e-12, "{shown:?}");
        assert!((heading - 2.5).abs() < 1e-12, "{heading}");
    }

    #[test]
    fn a_fine_mouse_move_uses_the_final_turn_speed_on_both_axes() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use crate::input::TurnAssist;
        use bfe_sim::seats::turrets::{Slew, TurretDesc, TurretSide};

        let class = bfe_content::json::parse(r#"{"MaxTurnSpeed":3.8,"TurnRate":1.5,"PitchRate":1.0}"#).unwrap();
        let mut view = View::new(&bfe_pose::rig::construction::turret_view(Some(&class)));
        view.slew = Some(bfe_content::odf::swbf2_turret_turn(Some(&class)));
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        for assist in [false, true] {
            for factor in [1., 8.] {
                let mut look = ClientLook { x: -1., y: 1. };
                TurnAssist::default().step(&mut look, 1., view.mouse_speed_share().map(|share| (assist, share)));
                super::Zoom { min: 2., max: 8., rate: 1., factor }.look(&mut look);
                let mut world = TurretSide { alive: true, desc: TurretDesc {
                    turn_rate: 3.8, pitch_limits: [-0.35, 0.52],
                    slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1., yaw_ramp: 10., pitch_ramp: 10. }), ..Default::default()
                }, ..Default::default() };
                world.ask_by([-look.x * 60. / 2048., -look.y * 60. / 2048.], 1., 1. / 60.);
                world.steer(1. / 60., 0., 0., 1.);
                let mut history = History::default();
                history.push(&command, &look, &ClientFlightCommand::default(), 1., 1., 1.);
                history.loose.alpha = 1.;
                let (shown, _) = gunner_shown(&mut Phase::new(), &view, 0., (4., 1.), &[0.; 6], Some([0.; 2]), 1., &history);
                let expected = 1.5 / (2048. * factor);
                for [yaw, pitch] in [shown, [world.yaw, world.pitch]] {
                    assert!((yaw - expected).abs() < 1e-12 && (pitch + expected).abs() < 1e-12, "{yaw} {pitch} vs ±{expected}");
                }
            }
        }
    }

    // A 2005 turret's gunner: the preview replays his pending mouse commands by the world's own
    // rule (the mouse asks for an angle, the turret turns to it at its class speeds), so the
    // preview ends where the world's turret will be, and the aim still asked travels with it.
    #[test]
    fn a_2005_gunners_preview_turns_as_the_world_turns_the_turret() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use bfe_presentation::network_layout::net_preview_output as o;
        use bfe_sim::seats::turrets::{Slew, TurretDesc, TurretSide};
        let mut view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.}));
        view.slew = Some([1.5, 1.0, 10., 10.]);
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let looks = [-100., -100., -100., -100., 0., 0., 0., 0., 0., 0., 0., 0.];
        let mut history = History::default();
        for (n, x) in looks.iter().enumerate() {
            history.push(&command, &ClientLook { x: *x, y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64 + 1.);
        }
        let mut preview = Phase::new();
        gunner_shown(&mut preview, &view, 0., (14., 2.), &[0.2, 0., 0., 0., 0., 0.], Some([0.05, 0.]), 1., &history);
        let mut world = TurretSide { yaw: 0.2, ask_yaw: 0.05, alive: true, desc: TurretDesc { turn_rate: 3.8, filter: 10., pitch_limits: [-0.35, 0.52],
            slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: 10., pitch_ramp: 10. }), ..Default::default() }, ..Default::default() };
        // The commands (a 2005 turret takes no loose step: its drawn aim is its last tick unwound).
        for x in looks {
            assert!(world.ask_by([-x * 60. / 2048., 0.], 1., 1. / 60.));
            world.steer(1. / 60., 0., 0., 1.);
        }
        assert!((preview.output[o::TURRET_YAW] - world.yaw).abs() < 1e-12, "{} {}", preview.output[o::TURRET_YAW], world.yaw);
        // Twelve ticks are not enough to reach the asked 0.05 + 4 x 100 x 3.8 / 2048 rad at 1.5 rad/s.
        assert!(world.ask_yaw > 0.1, "{}", world.ask_yaw);
    }

    // The sender skips every second command of a held stick, and a correction comes every third
    // tick: every other one covers the tick of a command the server never names. The gun is drawn
    // at one speed all the same, and a mouse turn sent that way loses none of its counts.
    #[test]
    fn a_gun_turns_evenly_when_a_correction_covers_a_command_that_was_not_sent() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use bfe_presentation::network_layout::{net_preview_command as c, net_preview_frame as p};
        use bfe_sim::seats::turrets::{Slew, TurretDesc, TurretSide};
        const LEAD: i32 = 8;
        let mut view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.}));
        view.slew = Some([1.5, 1.0, 10., 10.]);
        for (stick, mouse) in [(0.6, 0.), (0., -40.)] {
            let mut world = TurretSide { alive: true, desc: TurretDesc { turn_rate: 3.8, filter: 10., pitch_limits: [-0.35, 0.52],
                slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1., yaw_ramp: 10., pitch_ramp: 10. }), ..Default::default() }, ..Default::default() };
            let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
            let (flight, look) = (ClientFlightCommand { pad_axes: [stick, 0., 0., 0.], ..Default::default() }, ClientLook { x: mouse, y: 0. });
            let (mut history, mut preview) = (History::default(), Phase::new());
            let (mut values, mut ask, mut shown) = ([0.; 6], [0.; 2], Vec::new());
            for tick in 1..=60 {
                history.push(&command, &look, &flight, f64::from(tick), 1., f64::from(tick));
                let served = tick - LEAD;
                if served > 0 {
                    // An even command brings the look of the one before it, which was not sent.
                    if served % 2 == 0 { world.ask_by([-2. * mouse * 60. / 2048., 0.], 1., 1. / 60.); }
                    world.steer(1. / 60., if served > 1 { -stick } else { 0. }, 0., 1.);
                    if served % 3 == 0 {
                        history.acknowledge(f64::from(served / 2 * 2));
                        history.corrected_tick = f64::from(served);
                        values = [world.yaw, world.pitch, world.yaw_vel, world.pitch_vel, 0., 0.];
                        ask = [world.ask_yaw, world.ask_pitch];
                    }
                }
                history.loose.alpha = 1.;
                shown.push(gunner_shown(&mut preview, &view, 0., (14., 2.), &values, Some(ask), 1., &history).0[0]);
                let looks: f64 = (0..preview.frame[p::COMMANDS] as usize).map(|n| preview.commands[n * c::STRIDE + c::LOOK_COUNT]).sum();
                assert_eq!(looks, f64::from(tick - (served.max(0) / 3 * 3) / 2 * 2), "tick {tick}");
            }
            let steps: Vec<f64> = shown[30..].windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert!(steps.iter().all(|step| (step - steps[0]).abs() < 1e-9 && *step != 0.), "stick {stick}, mouse {mouse}: {steps:?}");
        }
    }

    // A new client on a server that does not name the turret aim record: the server still turns
    // 2005 turrets by the older servo, so the gunner's preview predicts that servo, not the
    // class speeds.
    #[test]
    fn on_an_older_server_a_2005_gunners_preview_predicts_the_servo() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use bfe_presentation::network_layout::net_preview_output as o;
        use bfe_sim::seats::turrets::{TurretDesc, TurretSide};
        let mut view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.}));
        view.slew = Some([1.5, 1.0, 10., 10.]);
        let command = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let looks = [-100., -100., -100., -100., 0., 0., 0., 0.];
        let mut history = History::default();
        for (n, x) in looks.iter().enumerate() {
            history.push(&command, &ClientLook { x: *x, y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64 + 1.);
        }
        let mut preview = Phase::new();
        gunner_shown(&mut preview, &view, 0., (14., 2.), &[0.2, 0., 0., 0., 0., 0.], None, 1., &history);
        let mut servo = TurretSide { yaw: 0.2, alive: true, desc: TurretDesc { turn_rate: 3.8, filter: 10., pitch_limits: [-0.35, 0.52],
            ..Default::default() }, ..Default::default() };
        for x in looks {
            servo.steer(1. / 60., -x * 60. / 2048., 0., 1.);
        }
        // The look no command has yet (none here) takes the servo one step further.
        servo.steer(1. / 60., 0., 0., 1.);
        assert!((preview.output[o::TURRET_YAW] - servo.yaw).abs() < 1e-9, "{} {}", preview.output[o::TURRET_YAW], servo.yaw);
    }

    // Rule selection across online (new server vs old server), Instant Action 2005 and 2004.
    #[test]
    fn class_speed_rule_runs_on_new_servers_and_instant_action_only() {
        use super::{rule_on, Receiver};
        use bfe_family::GameFamily;
        use bfe_sim::wire::revisions::{plan, Entry, Supports, Table, SUPPORTS, TURRET_AIM, WRITES};
        // 2004: off.
        let mut r = Receiver::new(serde_json::Value::Null);
        r.control_family = GameFamily::Swbf1;
        assert!(!rule_on(&r));
        // 2005 Instant Action (no network plan): on.
        r.control_family = GameFamily::Swbf2;
        assert!(rule_on(&r));
        // Online 2005 new server (names TURRET_AIM): on.
        r.swbf2_plan = Some(plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap());
        assert!(rule_on(&r));
        // Online 2005 old server (omits TURRET_AIM): off (predicts old servo).
        let old: Vec<Entry> = WRITES.iter().copied().filter(|e| e.kind != TURRET_AIM).collect();
        r.swbf2_plan = Some(plan(&Table::of(&old), &Supports::of(SUPPORTS)).unwrap());
        assert!(!rule_on(&r));
    }

    // Yaw limits are a line in the gunner's view too: wide (>180 deg), narrow and back-facing
    // wrapped arcs clamp without wrapping, ease smoothly onto stops at fractional alpha, and
    // never spin 360 degrees when a wrapped turret's yaw arrives negative.
    #[test]
    fn limited_yaw_arcs_turn_on_their_line_in_the_gunners_view() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use bfe_sim::seats::turrets::{Slew, TurretDesc, TurretSide};
        const DEG: f64 = std::f64::consts::PI / 180.;
        let cmd = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };

        // 1. Wide arc (-120..+120 deg): from -110 deg, flick +200 deg right (negative look.x turns yaw up).
        // Speed 3.0 rad/s crosses the whole 200 deg (> 180 deg) inside one replay window without wrapping.
        let mut wide = View::new(&serde_json::json!({
            "turret": {}, "yawLimits": [-120. * DEG, 120. * DEG], "wrapYaw": false,
            "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.
        }));
        wide.slew = Some([3.0, 1.0, 20., 10.]);
        let mut history = History::default();
        history.loose.alpha = 1.;
        let flick_counts = 200. * DEG * 2048. / 3.8;
        let mut world = TurretSide { yaw: -110. * DEG, alive: true, desc: TurretDesc {
            turn_rate: 3.8, filter: 10., yaw_limits: Some([-120. * DEG, 120. * DEG]), wrap_yaw: false,
            pitch_limits: [-0.35, 0.52], slew: Some(Slew { yaw_speed: 3.0, pitch_speed: 1.0, yaw_ramp: 20., pitch_ramp: 10. }), ..Default::default()
        }, ..Default::default() };
        let mut left = flick_counts;
        let mut seq = 1.;
        while left > 0. {
            let step = left.min(16. * 2048. / 60.);
            history.push(&cmd, &ClientLook { x: -step, y: 0. }, &ClientFlightCommand::default(), seq, 1., seq);
            world.ask_by([step * 60. / 2048., 0.], 1., 1. / 60.);
            world.steer(1. / 60., 0., 0., 1.);
            left -= step;
            seq += 1.;
        }
        for _ in 0..100 {
            history.push(&cmd, &ClientLook::default(), &ClientFlightCommand::default(), seq, 1., seq);
            world.steer(1. / 60., 0., 0., 1.);
            seq += 1.;
        }
        let mut preview = Phase::new();
        let (shown, heading) = gunner_shown(&mut preview, &wide, 0.5, (1., 1.), &[-110. * DEG, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &history);
        assert!((world.yaw - 90. * DEG).abs() < 1e-6, "world at {} deg", world.yaw / DEG);
        assert!((shown[0] - 90. * DEG).abs() < 1e-6 && (shown[0] - world.yaw).abs() < 1e-9, "wide arc shown {} vs world {}", shown[0] / DEG, world.yaw / DEG);
        assert!((heading - (0.5 + shown[0])).abs() < 1e-12);

        // 2. Narrow arc (-90..+90 deg): pushed hard past +90 deg from +86 deg stays on +90 deg and eases smoothly at fractional alpha.
        let mut narrow = View::new(&serde_json::json!({
            "turret": {}, "yawLimits": [-90. * DEG, 90. * DEG], "wrapYaw": false,
            "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.
        }));
        narrow.slew = Some([1.5, 1.0, 10., 10.]);
        let mut h = History::default();
        for n in 1..=15 {
            h.push(&cmd, &ClientLook { x: -500., y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64);
        }
        // Check easing onto the stop on a single tick that reaches +90 deg from +89.3 deg.
        let mut ease = History::default();
        ease.push(&cmd, &ClientLook { x: -500., y: 0. }, &ClientFlightCommand::default(), 1., 1., 1.);
        let mut prev_y = -999.;
        for alpha in [0., 0.25, 0.5, 0.75, 1.] {
            ease.loose.alpha = alpha;
            let (s, _) = gunner_shown(&mut preview, &narrow, 0., (2., 1.), &[89.3 * DEG, 0., 1.5, 0., 0., 0.], Some([0.5, 0.]), 1., &ease);
            assert!(s[0] >= prev_y - 1e-12 && s[0] <= 90. * DEG + 1e-12, "alpha {alpha}: {} deg (prev {} deg)", s[0] / DEG, prev_y / DEG);
            if alpha == 0. { assert!((s[0] - 89.3 * DEG).abs() < 1e-9, "alpha 0 snapped to {} deg", s[0] / DEG); }
            if alpha == 1. { assert!((s[0] - 90. * DEG).abs() < 1e-9, "alpha 1 at {} deg", s[0] / DEG); }
            prev_y = s[0];
        }
        h.loose.alpha = 1.;
        let (s, _) = gunner_shown(&mut preview, &narrow, 0., (2., 1.), &[86. * DEG, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &h);
        assert!((s[0] - 90. * DEG).abs() < 1e-9, "narrow arc flipped to {} deg", s[0] / DEG);

        // 3. Back-facing wrapped arc (120..240 deg, wrapYaw = true): reaches both stops and handles negative wire yaw (-150 deg == +210 deg) smoothly.
        let mut back = View::new(&serde_json::json!({
            "turret": {}, "yawLimits": [120. * DEG, 240. * DEG], "wrapYaw": true,
            "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.
        }));
        back.slew = Some([1.5, 1.0, 10., 10.]);
        let mut hb = History::default();
        for n in 1..=25 {
            hb.push(&cmd, &ClientLook { x: -500., y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64);
        }
        hb.loose.alpha = 1.;
        let (s_hi, _) = gunner_shown(&mut preview, &back, 0., (3., 1.), &[230. * DEG, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &hb);
        assert!((s_hi[0] - 240. * DEG).abs() < 1e-9, "back arc hi at {} deg", s_hi[0] / DEG);
        let mut hlo = History::default();
        for n in 1..=25 {
            hlo.push(&cmd, &ClientLook { x: 500., y: 0. }, &ClientFlightCommand::default(), n as f64, 1., n as f64);
        }
        hlo.loose.alpha = 1.;
        let (s_lo, _) = gunner_shown(&mut preview, &back, 0., (3., 1.), &[130. * DEG, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &hlo);
        assert!((s_lo[0] - 120. * DEG).abs() < 1e-9, "back arc lo at {} deg", s_lo[0] / DEG);
        // Single command starting from negative wrapped wire yaw (-150 deg == 210 deg) at alpha = 0.5 must stay near 210 deg, never spin 360 deg.
        let mut hwrap = History::default();
        hwrap.push(&cmd, &ClientLook { x: -200., y: 0. }, &ClientFlightCommand::default(), 1., 1., 1.);
        hwrap.loose.alpha = 0.5;
        let (s_mid, _) = gunner_shown(&mut preview, &back, 0., (3., 1.), &[-150. * DEG, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &hwrap);
        assert!((s_mid[0] - 210. * DEG).abs() < 2. * DEG, "wrapped negative yaw jumped to {} deg", s_mid[0] / DEG);
    }

    // End-to-end controller stick (at 220% sensitivity), keyboard turn keys, zoom, mouse scale and
    // invert: the gunner's preview matches the world's turret and stops within the class ramp.
    #[test]
    fn controller_stick_turn_keys_and_zoom_match_world_in_gunners_view() {
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
        use crate::input::BattleInput;
        use bfe_family::GameFamily::Swbf2;
        use bfe_interface::hotkeys::ControlContext;
        use bfe_sim::seats::turrets::{Slew, TurretDesc, TurretSide};
        let mut view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.}));
        view.slew = Some([1.5, 1.0, 10., 10.]);

        // 1. Controller right stick at 220% sensitivity: hold 60 ticks, release 15 ticks.
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, ControlContext::Turret);
        input.controller.rate_turret = true;
        input.controller.tuning.sensitivity = 220;
        let mut history = History::default();
        let mut world = TurretSide { alive: true, desc: TurretDesc {
            turn_rate: 3.8, filter: 10., pitch_limits: [-0.35, 0.52],
            slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: 10., pitch_ramp: 10. }), ..Default::default()
        }, ..Default::default() };
        for tick in 1..=75u32 {
            input.controller.axes = if tick <= 60 { [0., 0., 1., 0.] } else { [0.; 4] };
            let ((cmd, look, flight, _), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_eq!((look.x, look.y), (0., 0.));
            history.push(&cmd, &look, &flight, f64::from(tick), 1., f64::from(tick));
            world.steer(1. / 60., -flight.pad_axes[0], -flight.pad_axes[1], 1.);
        }
        assert_eq!((world.ask_yaw, world.yaw_vel), (0., 0.), "stick must stop within ramp with nothing banked");
        history.loose.alpha = 1.;
        let mut preview = Phase::new();
        let (shown, _) = gunner_shown(&mut preview, &view, 0., (4., 1.), &[0., 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &history);
        assert!((shown[0] - world.yaw).abs() < 1e-12, "stick shown {} vs world {}", shown[0], world.yaw);

        // 2. Keyboard TurnRight (NumpadMultiply) held 40 ticks then released 15 ticks.
        let mut hk = History::default();
        let mut wk = TurretSide { alive: true, desc: world.desc.clone(), ..Default::default() };
        for tick in 1..=55u32 {
            let held = if tick <= 40 { 1 << ClientHeld::TurnRight as u32 } else { 0 };
            let cmd = ClientCommand { held, mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
            hk.push(&cmd, &ClientLook::default(), &ClientFlightCommand::default(), f64::from(tick), 1., f64::from(tick));
            wk.steer(1. / 60., if tick <= 40 { -1. } else { 0. }, 0., 1.);
        }
        assert_eq!((wk.ask_yaw, wk.yaw_vel), (0., 0.));
        hk.loose.alpha = 1.;
        let (shown_k, _) = gunner_shown(&mut preview, &view, 0., (5., 1.), &[0., 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &hk);
        assert!((shown_k[0] - wk.yaw).abs() < 1e-12, "turn key shown {} vs world {}", shown_k[0], wk.yaw);

        // 3. Zoom 2.0 + mouse_scale 1.5 + invert true + turn_rate 0 fallback.
        let mut zview = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 0., "filter": 10.}));
        zview.slew = Some([1.5, 1.0, 10., 10.]);
        let mut hz = History::default();
        let zcmd = ClientCommand { mouse_scale: 1.5, has_mouse_scale: true, invert: Some(true), ..Default::default() };
        let mut wz = TurretSide { alive: true, desc: TurretDesc { turn_rate: 0., ..world.desc.clone() }, ..Default::default() };
        for tick in 1..=20u32 {
            let look = if tick <= 4 { ClientLook { x: -80., y: 60. } } else { ClientLook::default() };
            hz.push(&zcmd, &look, &ClientFlightCommand::default(), f64::from(tick), 1., f64::from(tick));
            wz.ask_by([-look.x * 1.5 * 60. / 2048., look.y * 1.5 * 60. / 2048.], 2., 1. / 60.);
            wz.steer(1. / 60., 0., 0., 2.);
        }
        hz.loose.alpha = 1.;
        let (shown_z, _) = gunner_shown(&mut preview, &zview, 0., (6., 1.), &[0., 0., 0., 0., 0., 0.], Some([0., 0.]), 2., &hz);
        assert!((shown_z[0] - wz.yaw).abs() < 1e-12 && (shown_z[1] - wz.pitch).abs() < 1e-12, "{shown_z:?} vs [{}, {}]", wz.yaw, wz.pitch);
    }

    // Because TURRET_AIM travels inside the gunner's own BNO1 datagram at that correction's tick,
    // dropped, duplicated and reordered BNO1 datagrams never mix one tick's ask with another
    // tick's checkpoint, and the gunner's predicted stop matches the server's stop.
    #[test]
    fn gunners_predicted_stop_matches_server_under_loss_and_reordering() {
        use super::super::receiver::Receiver;
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
        use bfe_presentation::network::preview::Phase;
        use bfe_sim::{
            combat::defs::WeaponDefs,
            gen::{Posture, Soldier, Unit, UnitBody, WireField, WireOwn, WireStoreName, WireStoreSetup},
            movement::soldier::swbf2::{ControlSpeed, State as Swbf2State, Tuning},
            seats::turrets::{Slew, TurretDesc, TurretSide},
            store::Strings,
            wire::{
                codec::own_datagram,
                revisions::{plan, Checks, Supports, Table, SUPPORTS, WRITES},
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
        let body_schema = cap.foot_swbf2(&body, &Swbf2State::new(&tuning), [false; 2], None).unwrap();
        let mut unit = Unit { class_name: class, team: 1., alive: true, generation: 1., soldier: body, ..Default::default() };
        unit.combat.health = 100.;

        let new_plan = plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.network.borrow_mut().check_records(Box::new(Checks::new(new_plan.clone(), vec![None, Some(tuning)])));
        (receiver.registry, receiver.welcomed, receiver.swbf2_plan) = (true, true, Some(new_plan));

        let mut view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.}));
        view.slew = Some([1.5, 1.0, 10., 10.]);
        let mut world = TurretSide {
            alive: true,
            desc: TurretDesc {
                pitch_limits: [-0.35, 0.52], turn_rate: 3.8, filter: 10.,
                slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: 10., pitch_ramp: 10. }),
                ..Default::default()
            },
            ..Default::default()
        };
        let cmd = ClientCommand { mouse_scale: 1., has_mouse_scale: true, invert: Some(false), ..Default::default() };
        let flight = ClientFlightCommand::default();
        let mut history = super::super::replay::History::default();
        let mut packets: Vec<(u32, Vec<u8>)> = Vec::new();

        // 90 ticks: strong mouse flick on ticks 4..10, then hold still until settled.
        for tick in 1..=90u32 {
            let look = if (4..=10).contains(&tick) { ClientLook { x: -120., y: 20. } } else { ClientLook::default() };
            history.push(&cmd, &look, &flight, f64::from(tick), 1., f64::from(tick));
            if look.x != 0. || look.y != 0. {
                world.ask_by([-look.x * 60. / 2048., -look.y * 60. / 2048.], 1., 1. / 60.);
            }
            world.steer(1. / 60., 0., 0., 1.);
            if tick % 3 == 0 {
                let aim = [world.yaw, world.pitch, world.yaw_vel, world.pitch_vel, world.gun_yaw, world.gun_pitch];
                cap.mount(3, 5., 1., 0., &aim, 0, &[], &defs).unwrap();
                cap.envelope(&unit, body_schema, (0., 0.), 1., 1., &maps, &defs, &facts, None).unwrap();
                let mut ask_bytes = Vec::new();
                turret_aim::encode_safe([world.ask_yaw, world.ask_pitch], &mut ask_bytes);
                let field = WireField { id: 5., schema: turret_aim::SCHEMA, generation: f64::from(tick), payload: ask_bytes };
                let pkt = own_datagram(&WireOwn {
                    epoch: 1., tick: f64::from(tick), interval: 3., baseline_tick: 0., ack_input: f64::from(tick), own_parts: 1.,
                    correction: Some(WireField { id: 7., generation: 1., schema: 11., payload: cap.payload.value.clone() }),
                    summaries: Some(vec![field]),
                    ..Default::default()
                })
                .unwrap();
                packets.push((tick, pkt));
            }
        }
        assert_eq!((world.ask_yaw, world.yaw_vel), (0., 0.), "server turret must settle before tick 90");

        // Deliver under loss (drop ticks 9, 15, 24, 33), reordering (18 before 12, 30 before 27,
        // 60 before 54), and duplicates (18 twice), checking gunner_shown after each arrival.
        let schedule: &[u32] = &[3, 6, 18, 12, 18, 21, 30, 27, 36, 45, 60, 54, 90];
        let mut preview = Phase::new();
        history.loose.alpha = 1.;
        for &deliver_tick in schedule {
            let (_, pkt) = packets.iter().find(|(t, _)| *t == deliver_tick).unwrap();
            receiver.message(false, pkt, f64::from(deliver_tick) * 1000. / 60.);
            assert_eq!(receiver.fault, None);
            history.acknowledge(receiver.ack);
            let mount = bfe_sim::prediction::corrections::own_mounted(&receiver.checkpoint[..receiver.checkpoint_length]).unwrap().unwrap();
            let ask = receiver.own.turret_ask
                .filter(|&(ask_tick, id, _)| ask_tick == receiver.own.tick && id == mount.id)
                .map(|(_, _, ask)| ask);
            assert!(ask.is_some(), "accepted BNO1 at tick {} must carry its matching ask", receiver.own.tick);
            let (shown, _) = gunner_shown(&mut preview, &view, 0., (5., 1.), &mount.values[..mount.value_count], ask, 1., &history);
            assert!((shown[0] - world.yaw).abs() < 1e-9, "after deliver {deliver_tick} (own tick {}): shown {} vs server stop {}",
                receiver.own.tick, shown[0], world.yaw);
        }
    }

    // F9: on a back-facing yaw arc (wrap_yaw = true), a turret whose wire yaw arrived negative
    // wraps TURRET_PREVIEW_YAW into [-pi, pi] rather than emitting a 2*pi offset.
    #[test]
    fn back_facing_arc_preview_offset_wraps_a_negative_wire_yaw() {
        use bfe_presentation::{network::preview::Phase, network_layout::net_preview_output as o};
        use std::f64::consts::{PI, TAU};
        let mut view = View::new(&serde_json::json!({
            "turret": {}, "yawLimits": [120.0_f64.to_radians(), 240.0_f64.to_radians()], "wrapYaw": true,
            "pitchLimits": [-0.35, 0.52], "turnRate": 3.8, "filter": 10.
        }));
        view.slew = Some([1.5, 1.0, 10., 10.]);
        let mut history = super::super::replay::History::default();
        history.loose.alpha = 1.;
        let mut preview = Phase::new();
        let neg_wire_yaw = 4.0 - TAU; // equivalent to 4.0 rad inside [120 deg, 240 deg]
        let (shown, _) = gunner_shown(&mut preview, &view, 0., (9., 1.), &[neg_wire_yaw, 0., 0., 0., 0., 0.], Some([0., 0.]), 1., &history);
        assert!(preview.output[o::TURRET_PREVIEW_YAW].abs() < PI, "offset carried a full turn: {}", preview.output[o::TURRET_PREVIEW_YAW]);
        assert!((shown[0] - 4.0).abs() < 1e-12, "shown yaw off arc line: {}", shown[0]);
    }
}

#[cfg(test)]
mod aim_history_tests {
    use super::AimHistory;
    use std::f64::consts::PI;

    #[test]
    fn mounted_turret_preview_updates_yaw_and_pitch_before_the_round_leaves() {
        let matrix = three::Matrix4::default().elements;
        let parse = |v: serde_json::Value| bfe_content::json::parse(&v.to_string()).unwrap();
        let instance = parse(serde_json::json!({
            "matrix": matrix,
            "settings": {"AimerNodeName":"gun", "AimerYawRate":2., "AimerPitchRate":1.}
        }));
        let model = parse(serde_json::json!({"bones":[
            {"name":"gun", "parent":-1, "local":matrix}
        ]}));
        let mut gun = super::mounted_solver(&instance, &model, true, &[1], &mut vec![], &mut vec![]).unwrap();
        let cast = |mut eye: three::Vector3, dir: three::Vector3| {
            eye.add_scaled_vector(&dir, 12.);
            eye
        };
        let aim = [0.2, 0.16];
        super::preview_gun(&mut gun, aim, [0.; 2], 0.05, true, cast);
        assert!((gun.gun_yaw - 0.1).abs() < 1e-8);
        assert!((gun.gun_pitch - 0.05).abs() < 1e-8);
        let target = super::preview_gun(&mut gun, aim, [0.; 2], 0.5, true, cast);
        assert!((gun.gun_yaw - aim[0]).abs() < 1e-8);
        assert!((gun.gun_pitch - aim[1]).abs() < 1e-8);
        let mut dir = three::Vector3::default();
        gun.muzzle(false, Some(&mut dir));
        let offset = three::Vector3::new(1., 0., 0.);
        gun.fire_direction(&offset, &target, &mut dir);
        let mut hit = offset;
        hit.add_scaled_vector(&dir, (target.z - offset.z) / dir.z);
        assert!(hit.distance_to(&target) < 1e-8);
    }

    #[test]
    fn mounted_turret_finds_numbered_markers_under_the_gun_in_world_order() {
        let matrix = three::Matrix4::default().elements;
        let parse = |v: serde_json::Value| bfe_content::json::parse(&v.to_string()).unwrap();
        let instance = parse(serde_json::json!({
            "matrix": matrix,
            "settings": {"TurretNodeName":"drum", "AimerNodeName":"gun"}
        }));
        let model = parse(serde_json::json!({"bones":[
            {"name":"drum", "parent":-1, "local":matrix},
            {"name":"gun", "parent":0, "local":matrix},
            {"name":"hp_fire2", "parent":1, "local":matrix},
            {"name":"hp_gunner", "parent":1, "local":matrix},
            {"name":"hp_laser1", "parent":1, "local":matrix},
            {"name":"hp_cannon", "parent":0, "local":matrix}
        ]}));
        let barrels = parse(serde_json::json!({
            "matrix": matrix,
            "settings": {"TurretNodeName":"drum", "AimerNodeName":"gun", "barrelTips":[["hp_laser1", 2.5], ["hp_cannon", 0]]}
        }));
        // Neither a rider hardpoint nor a sibling of the gun is a barrel.
        for swbf2 in [false, true] {
            let mut muzzles = vec![];
            let gun = super::mounted_solver(&instance, &model, swbf2, &[9, 3, 7, 8, 5, 2], &mut muzzles, &mut vec![]);
            assert!(gun.is_some());
            assert_eq!(muzzles, [7, 5]);
            // The barrels the 2005 world fires from by their length replace whatever the class's pack gave.
            let (mut muzzles, mut lengths) = (vec![7], vec![]);
            super::mounted_solver(&barrels, &model, swbf2, &[9, 3, 7, 8, 5, 2], &mut muzzles, &mut lengths);
            assert_eq!((muzzles, lengths), if swbf2 { (vec![5, 2], vec![2.5, 0.]) } else { (vec![7], vec![]) });
        }
    }

    #[test]
    fn mounted_markerless_turret_uses_the_gunners_eye_and_preview_heading() {
        use bfe_presentation::layout::{camera_frame as cf, turret_presentation_input as t};
        let mut camera = vec![0.; cf::STRIDE];
        camera[cf::TURRET_ROOT..cf::TURRET_ROOT + 16].copy_from_slice(&three::Matrix4::default().elements);
        camera[cf::TURRET_ROOT + 12] = 13.;
        camera[cf::TURRET_PIVOT + 1] = 3.;
        camera[cf::TURRET_UP + 1] = 1.;
        camera[cf::TURRET_EYE + 1] = 0.5;
        camera[cf::TURRET_FACING] = PI * 0.25;
        let mut input = [0.; t::STRIDE];
        input[t::YAW] = PI * 0.25;
        let (eye, direction) = super::gunner_eye(&camera, &input);
        assert!((eye[0] - 13.).abs() < 1e-9 && (eye[1] - 3.5).abs() < 1e-9);
        assert!(direction[0] > 0.999 && direction[2].abs() < 1e-9);
    }

    // Snapshots three ticks apart, drawn on a clock between them.
    #[test]
    fn a_turret_aim_is_drawn_between_its_snapshots_along_the_short_arc() {
        let mut heard = AimHistory::default();
        assert_eq!(heard.sample(10.), None);
        heard.push((7., 1.), 30., [3.1, 0.2, 0., 0.]);
        // One sample: that aim, whatever the clock says.
        assert_eq!(heard.sample(12.), Some([3.1, 0.2, 0., 0.]));
        heard.push((7., 1.), 33., [-3.1, 0.5, 0.3, -0.3]);
        // Half way: through the seam at pi (the turn is 2 pi - 6.2), not back through zero.
        let half = heard.sample(31.5).unwrap();
        assert!((half[0] - (3.1 + (2. * PI - 6.2) / 2.)).abs() < 1e-12, "{}", half[0]);
        assert!((half[1] - 0.35).abs() < 1e-12 && (half[2] - 0.15).abs() < 1e-12 && (half[3] + 0.15).abs() < 1e-12);
        // A clock outside what was heard holds the nearest sample.
        assert_eq!(heard.sample(29.), Some([3.1, 0.2, 0., 0.]));
        assert_eq!(heard.sample(40.), Some([-3.1, 0.5, 0.3, -0.3]));
        // The same tick heard again replaces its sample; the history keeps the newest eight.
        heard.push((7., 1.), 33., [-3., 0.5, 0.3, -0.3]);
        assert_eq!(heard.sample(33.).unwrap()[0], -3.);
        for tick in 0..20 {
            heard.push((7., 1.), 36. + 3. * tick as f64, [tick as f64 * 0.01, 0., 0., 0.]);
        }
        assert_eq!(heard.len, AimHistory::SAMPLES);
        assert!((heard.sample(91.5).unwrap()[0] - 0.185).abs() < 1e-12);
        // Another life of the turret (rebuilt) never blends from the old one's aim.
        heard.push((7., 2.), 96., [1., 0., 0., 0.]);
        assert_eq!(heard.sample(94.), Some([1., 0., 0., 0.]));
        // Nor does a clock that went back (a new battle on the same server).
        heard.push((7., 2.), 5., [2., 0., 0., 0.]);
        assert_eq!(heard.sample(4.), Some([2., 0., 0., 0.]));
    }
}

#[cfg(test)]
mod recoil_tests {
    use super::*;
    use crate::online::hulls::recoil_tests::{push_shot, test_collision};
    use crate::online::replay::{History, MountedGun};
    use crate::online::replicas::MountedSight;

    const KEY: (u32, u32) = (5, 1);

    fn node(parent: i32, at: [f64; 3]) -> Node {
        let pose = [at[0], at[1], at[2], 0., 0., 0., 1., 1., 1., 1.];
        Node {
            parent,
            pose,
            matrix: Matrix4::default().elements,
            auto: true,
            skinned: false,
        }
    }
    // Root, drum, gun, then a barrel to each side of it carrying its fire point.
    fn rig() -> Vec<Node> {
        vec![
            node(-1, [0.; 3]),
            node(0, [0., 1., 0.]),
            node(1, [0., 0.5, 0.]),
            node(2, [-1.5, 0., 0.5]),
            node(2, [1.5, 0., 0.5]),
            node(3, [0., 0., 2.]),
            node(4, [0., 0., 2.]),
        ]
    }
    fn authored(node: &str, fire_point: Option<&str>, recoil: f64) -> KickingBarrel {
        KickingBarrel {
            node: node.into(),
            fire_point: fire_point.map(str::to_string),
            recoil,
        }
    }
    fn find(name: &str) -> Option<usize> {
        [
            "root", "drum", "gun", "barrel_l", "barrel_r", "hp_l", "hp_r",
        ]
        .iter()
        .position(|n| *n == name)
    }

    /// One twin-barrelled gun: the left barrel kicks 0.25 m, the right 0.5 m.
    fn turrets() -> Turrets {
        let barrels = [
            authored("barrel_l", Some("hp_l"), 0.25),
            authored("barrel_r", None, 0.5),
        ];
        let muzzles = vec![5, 6];
        let (barrels, kicks) = link_barrels(&barrels, &muzzles, &rig(), find);
        let mut owner = Box::new(Props::new());
        let start = owner.add_turret(Descriptor {
            scene: Input {
                nodes: rig(),
                bones: vec![3, 4],
                parent: None,
            },
            seat: 0,
            source_shown: false,
            turn_rate: 2.,
            drum: 1,
            gun: 2,
            parent_turn: Some([0., 0., 0., 1.]),
            gun_bind: Some([0., 0., 0., 1.]),
            up: [0., 1., 0.],
            yaw_factor: 1.,
            pitch_factor: 0.,
            barrels,
        });
        let row = Turret {
            class_hash: 1,
            building: Some(0),
            instance: 0,
            start,
            bones: vec![3, 4],
            muzzles,
            lengths: vec![0.; 2],
            mouths: vec![None; 2],
            aim_node: 2,
            solver: None,
            root_node: 0,
            inverses: vec![Matrix4::default(); 2],
            skin: vec![0.; 2 * 16],
            parts: Vec::new(),
            id: -1.,
            generation: 0.,
            shown: true,
            space_live: false,
            health: 100.,
            node_count: 7,
            effects: None,
            body: Body::default(),
            clip: None,
            nine: false,
            camera: vec![0.; bfe_presentation::layout::camera_frame::STRIDE],
            zoom: None,
            scope: "weapon_scope".into(),
            aim: super::super::seat_view::View::new(&serde_json::json!({})),
            heard: AimHistory::default(),
            kicks,
            pending_kicks: Vec::with_capacity(PENDING_KICKS),
            next_muzzle: 0,
        };
        Turrets {
            owner,
            rows: vec![row],
            pending: Vec::with_capacity(1),
            by_building: vec![Some(0)],
            visible: 0,
            hidden: None,
            sighted: false,
            preview: Box::default(),
            enhanced_flashes: true,
            gunner_yaw: None,
            gunner_target: None,
            gunner_share: None,
            epoch: 0.,
            mounted_feedback: Default::default(),
        }
    }

    #[test]
    fn a_muzzle_kicks_the_barrel_its_class_or_its_model_ties_it_to() {
        let kicks = |barrels: &[KickingBarrel], muzzles: &[usize]| {
            link_barrels(barrels, muzzles, &rig(), find).1
        };
        // By the model alone, whatever order the class lists them in.
        assert_eq!(
            kicks(
                &[
                    authored("barrel_r", None, 0.5),
                    authored("barrel_l", None, 0.5)
                ],
                &[5, 6]
            ),
            [Some(1), Some(0)]
        );
        // The class's own word comes first, and holds against the model's.
        assert_eq!(
            kicks(&[authored("barrel_l", Some("hp_r"), 0.5)], &[5, 6]),
            [None, Some(0)]
        );
        // Even for the only barrel and the only muzzle, or a fire point the model lacks.
        for named in ["hp_r", "missing"] {
            assert_eq!(
                kicks(&[authored("barrel_l", Some(named), 0.5)], &[5]),
                [None],
                "{named}"
            );
        }
        // A muzzle beside a barrel kicks nothing, unless the gun has only the two.
        assert_eq!(
            kicks(&[authored("barrel_l", None, 0.5)], &[5, 6]),
            [Some(0), None]
        );
        assert_eq!(kicks(&[authored("barrel_l", None, 0.5)], &[2]), [Some(0)]);
        // A barrel the model lacks, or none at all.
        assert_eq!(kicks(&[authored("missing", None, 0.5)], &[5]), [None]);
        assert_eq!(kicks(&[], &[5, 6]), [None, None]);
    }

    #[test]
    fn a_gun_without_recoil_does_not_kick_its_other_weapons_barrel() {
        let class: Vec<(String, String)> = [
            ("WeaponSection", "1"),
            ("WeaponName", "zed_main"),
            ("AimerNodeName", "gun"),
            ("BarrelNodeName", "barrel_l"),
            ("FirePointName", "hp_l"),
            ("WeaponSection", "2"),
            ("WeaponName", "zed_second"),
            ("AimerNodeName", "gun"),
            ("BarrelNodeName", "barrel_r"),
            ("BarrelRecoil", "0.5"),
            ("FirePointName", "hp_r"),
        ]
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .to_vec();
        let kicks = |weapon: &str, muzzle: usize| {
            let barrels = bfe_content::vehicle_swbf2::kicking_barrels(&class, weapon);
            link_barrels(&barrels, &[muzzle], &rig(), find).1
        };
        assert_eq!(kicks("zed_main", 5), [None]);
        assert_eq!(kicks("zed_second", 6), [Some(0)]);
        // The second weapon's barrel is tied to its own fire point alone.
        assert_eq!(kicks("zed_second", 5), [None]);
        // A side roster can supply the primary gun while the flattened
        // settings and the vehicle pack both point at the secondary.
        let placed = bfe_content::json::parse(r#"{"weapon":{"class":"zed_main"}}"#).unwrap();
        assert_eq!(kicks(recoil_weapon(&placed, "zed_second"), 6), [None]);
        assert_eq!(kicks(recoil_weapon(&bfe_content::Value::Null, "zed_second"), 6), [Some(0)]);
    }

    /// The gun's record while it aims at `yaw`.
    fn aimed(generation: u32, yaw: f64) -> [f64; r::STRIDE] {
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::TURRET as f64;
        row[r::ID] = f64::from(KEY.0);
        row[r::GENERATION] = f64::from(generation);
        row[r::STATE] = 1.;
        row[r::HEALTH] = 100.;
        row[r::YAW] = yaw;
        row[r::GUN_PITCH] = 0.3;
        row
    }
    fn shot(owner: u32, tick: f64, from: [f64; 3], receiver: &mut Receiver, serial: u32) {
        push_shot(
            receiver,
            serial,
            tick,
            serde_json::json!({
                "kind": "shot", "ownerId": owner, "ownerGeneration": 1,
                "mountId": KEY.0, "mountGeneration": KEY.1,
                "seat": 0, "channel": 0, "weaponId": 7, "position": from
            }),
        );
    }
    /// Where a round leaves the barrel of a gun drawn at `yaw`.
    fn left_from(yaw: f64, barrel: usize) -> [f64; 3] {
        let mut drawn = turrets();
        drawn.owner.turret_input[t::YAW] = yaw;
        drawn.owner.turret_input[t::GUN_PITCH] = 0.3;
        drawn.owner.input[f::VERSION] = VERSION as f64;
        drawn.owner.frame();
        drawn.muzzle(0, Some(barrel)).unwrap().origin
    }
    /// How far each barrel is drawn back.
    fn drawn_back(turrets: &Turrets) -> [f64; 2] {
        [5, 6].map(|muzzle| {
            turrets
                .owner
                .turret_rest_offset(0, muzzle)
                .map_or(0., |by| by.iter().map(|x| x * x).sum::<f64>().sqrt())
        })
    }
    fn assert_back(turrets: &Turrets, want: [f64; 2], when: &str) {
        let back = drawn_back(turrets);
        assert!(
            back.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9),
            "{when}: {back:?}, not {want:?}"
        );
    }

    #[test]
    fn a_ship_guns_life_changes_with_the_ship_while_its_aim_is_buffered() {
        use crate::local::space::{Aim, Counts, Frame};
        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut guns = turrets();
        let mut fx = HullEffects::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let counts = Counts { turrets: 1, ..Default::default() };
        receiver.space = Some(crate::local::space::History::new(counts));
        for (tick, alive) in [(3, true), (6, false), (9, true)] {
            let mut row = aimed(1, 0.7);
            row[r::STATE] = if alive { 1. } else { 2. };
            row[r::HEALTH] = if alive { 100. } else { 0. };
            receiver.set_test_row(0, row);
            let mut frame = Frame::reserved(counts);
            frame.tick = tick;
            frame.prev_tick = Some(tick - 3);
            frame.turrets.push(Aim { alive, health: Some(row[r::HEALTH] as f32), ..Default::default() });
            receiver.space.as_mut().unwrap().publish(&mut frame);
            receiver.clock.shown = f64::from(tick) - 4.;
            guns.frame(&receiver, None, receiver.clock.shown, 1. / 60., &mut fx, &sight);
            assert_eq!((guns.rows[0].shown, guns.rows[0].health), (alive, row[r::HEALTH]), "tick {tick}");
        }
    }

    #[test]
    fn a_shot_in_a_guns_first_frame_kicks_the_barrel_it_left() {
        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        for (barrel, want) in [(0, [0.25, 0.]), (1, [0., 0.5])] {
            let mut turrets = turrets();
            let mut fx = HullEffects::default();
            let mut receiver = Receiver::new(serde_json::Value::Null);
            receiver.set_test_row(0, aimed(1, 0.7));
            shot(99, 60., left_from(0.7, barrel), &mut receiver, 1);
            turrets.frame(&receiver, None, 60., 1. / 60., &mut fx, &sight);
            assert_back(&turrets, want, &format!("barrel {barrel}"));
        }
    }

    #[test]
    fn a_shot_from_a_turning_gun_kicks_the_barrel_it_left() {
        // Far enough round that the right muzzle ends up nearer to where the left one was.
        const TURNED: f64 = 2.8;
        let apart = |a: [f64; 3], b: [f64; 3]| -> f64 {
            a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
        };
        let from = left_from(TURNED, 1);
        assert!(apart(from, left_from(0., 0)) < apart(from, left_from(0., 1)));

        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut turrets = turrets();
        let mut fx = HullEffects::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut step = |turrets: &mut Turrets, receiver: &mut Receiver, yaw: f64, tick: f64| {
            receiver.clock.arrive(tick, tick / 60., 3.).unwrap();
            receiver.clock.shown = tick;
            receiver.set_test_row(0, aimed(1, yaw));
            turrets.frame(receiver, None, tick, 1. / 60., &mut fx, &sight);
            receiver.publications.clear();
        };
        step(&mut turrets, &mut receiver, 0., 60.);
        assert_back(&turrets, [0., 0.], "before it fires");
        // It turns and fires between two frames.
        shot(99, 66., from, &mut receiver, 1);
        step(&mut turrets, &mut receiver, TURNED, 66.);
        assert_back(&turrets, [0., 0.5], "turned");
        // Once more, but it has turned back by the frame that draws the shot.
        step(&mut turrets, &mut receiver, 0., 120.);
        step(&mut turrets, &mut receiver, TURNED, 126.);
        assert_back(&turrets, [0., 0.], "between shots");
        shot(99, 126., from, &mut receiver, 2);
        step(&mut turrets, &mut receiver, 0., 132.);
        assert_back(&turrets, [0., 0.3], "turned back");
        // The gun itself is drawn, and fires, at its present aim.
        let muzzle = turrets.muzzle(0, Some(1)).unwrap().origin;
        assert!(apart(muzzle, left_from(0., 1)) < 1e-18);
    }

    #[test]
    fn destruction_cancels_a_kick_and_a_queued_shot_even_when_the_building_keeps_its_id() {
        let mut turrets = turrets();
        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut fx = HullEffects::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let from = left_from(0.7, 1);
        let mut step = |guns: &mut Turrets, receiver: &mut Receiver, tick, state| {
            let mut row = aimed(1, 0.7);
            row[r::STATE] = state;
            receiver.set_test_row(0, row);
            let (_, allocations) = bfe_test_alloc::measure_thread(|| {
                guns.frame(receiver, None, tick, 1. / 60., &mut fx, &sight);
            });
            assert_eq!(allocations, 0);
            receiver.publications.clear();
        };
        step(&mut turrets, &mut receiver, 600., 1.);
        shot(99, 601., from, &mut receiver, 1);
        shot(99, 605., from, &mut receiver, 2);
        step(&mut turrets, &mut receiver, 601., 1.);
        assert_eq!(turrets.pending, [0]);
        assert_back(&turrets, [0., 0.5], "fired");
        step(&mut turrets, &mut receiver, 602., 2.);
        assert!(turrets.pending.is_empty());
        step(&mut turrets, &mut receiver, 605., 1.);
        assert_back(&turrets, [0., 0.], "rebuilt");
    }

    #[test]
    fn a_fixed_guns_barrels_recoil_for_every_client_without_moving_its_shots() {
        let mut turrets = turrets();
        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut fx = HullEffects::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.id = 10.;
        receiver.own.generation = 1.;
        let mut step =
            |turrets: &mut Turrets, receiver: &mut Receiver, generation: u32, tick: f64| {
                receiver.set_test_row(0, aimed(generation, 0.7));
                turrets.frame(receiver, None, tick, 1. / 60., &mut fx, &sight);
                receiver.publications.clear();
            };
        let gun = |barrel| MountedGun {
            kind: k::TURRET,
            identity: KEY,
            seat: 0,
            slot: 0,
            barrel,
        };
        let place = |turrets: &Turrets, barrel: usize| -> [f64; 3] {
            std::array::from_fn(|axis| f64::from(turrets.rows[0].skin[barrel * 16 + 12 + axis]))
        };

        step(&mut turrets, &mut receiver, 1, 60.);
        let rest = [place(&turrets, 0), place(&turrets, 1)];
        let aims = [
            turrets.gun_pose(gun(0), |_, _, _| false).unwrap(),
            turrets.gun_pose(gun(1), |_, _, _| false).unwrap(),
        ];
        let along = aims[0].1;
        // How far a barrel is drawn back along the gun, with its shots unmoved.
        let check = |turrets: &mut Turrets, want: [f64; 2], when: &str| {
            for barrel in 0..2 {
                let at = place(turrets, barrel);
                for axis in 0..3 {
                    let drawn = rest[barrel][axis] - want[barrel] * along[axis];
                    assert!(
                        (at[axis] - drawn).abs() < 1e-5,
                        "{when}: barrel {barrel} at {at:?}"
                    );
                }
                let (origin, direction) = turrets.gun_pose(gun(barrel), |_, _, _| false).unwrap();
                assert!(
                    origin
                        .iter()
                        .zip(aims[barrel].0)
                        .all(|(a, b)| (a - b).abs() < 1e-9),
                    "{when}: shot {barrel} moved"
                );
                assert_eq!(direction, aims[barrel].1, "{when}: aim {barrel} moved");
            }
        };

        // Another player's round, heard ahead of the clock that draws it, from the right barrel.
        shot(99, 66., aims[1].0, &mut receiver, 1);
        step(&mut turrets, &mut receiver, 1, 63.);
        check(&mut turrets, [0., 0.], "before the shot is shown");
        for (tick, back) in [(66., 0.5), (72., 0.3), (78., 0.1), (81., 0.), (90., 0.)] {
            step(&mut turrets, &mut receiver, 1, tick);
            check(&mut turrets, [0., back], &format!("tick {tick}"));
        }

        // The player's own round kicks in the frame it is predicted.
        step(&mut turrets, &mut receiver, 1, 120.);
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            assert_eq!(turrets.kick_predicted(gun(0), &receiver, 7, 0, 122., 120.), Some(0));
            turrets.refresh_recoil(0, 120.);
        });
        assert_eq!(allocations, 0);
        check(&mut turrets, [0.25, 0.], "predicted");
        // The server's copy of it would still be 0.1 m back at tick 135: it kicks nothing.
        shot(10, 126., aims[0].0, &mut receiver, 2);
        step(&mut turrets, &mut receiver, 1, 135.);
        check(&mut turrets, [0., 0.], "returned");

        // A rebuilt gun does not finish the old one's kick.
        shot(99, 150., aims[1].0, &mut receiver, 3);
        step(&mut turrets, &mut receiver, 1, 150.);
        check(&mut turrets, [0., 0.5], "last shot");
        step(&mut turrets, &mut receiver, 2, 151.);
        assert_eq!(place(&turrets, 1), rest[1]);
    }

    #[test]
    fn predicted_rounds_use_the_clear_tip_or_the_base_and_converge_on_the_sight() {
        let mut guns = turrets();
        let matrix = Matrix4::default().elements;
        let read = |v: serde_json::Value| bfe_content::json::parse(&v.to_string()).unwrap();
        let instance = read(serde_json::json!({"matrix":matrix, "settings":{"AimerNodeName":"gun"}}));
        let mut matrix = matrix;
        matrix[13] = 1.5;
        let model = read(serde_json::json!({"bones":[{"name":"gun", "parent":-1, "local":matrix}]}));
        let turret = &mut guns.rows[0];
        turret.solver = mounted_solver(&instance, &model, true, &[2], &mut vec![], &mut vec![]);
        turret.id = KEY.0.into();
        turret.generation = KEY.1.into();
        turret.muzzles[0] = 3;
        turret.lengths[0] = 2.;
        guns.owner.pose_turret(0, &[0.; t::STRIDE], 1.);
        let gun = MountedGun { kind: k::TURRET, identity: KEY, seat: 0, slot: 0, barrel: 0 };
        let muzzle = guns.muzzle(0, Some(0)).unwrap();
        let base = muzzle.base.unwrap();
        for (range, blocked, start) in [(512., false, muzzle.origin), (12., true, base), (1.5, false, base)] {
            let target = Vector3::new(0., base[1], range);
            guns.gunner_target = Some((0, target));
            let (origin, direction) = guns.gun_pose(gun, |from, _, reach| {
                assert_eq!(arr(from), base);
                assert!((reach - 2.).abs() < 1e-9);
                blocked
            }).unwrap();
            assert_eq!(origin, start);
            let mut hit = v3(origin);
            hit.add_scaled_vector(&v3(direction), (range - origin[2]) / direction[2]);
            assert!(hit.distance_to(&target) < 1e-8);
        }
    }

    #[test]
    fn a_mesh_hung_on_the_root_is_culled_where_the_turned_and_kicked_barrels_carry_it() {
        use bfe_render::math::sphere_to_world;
        let mut turrets = turrets();
        // One mesh over both barrels, 2 m along each, which the batch builder hangs on the root.
        let same = Matrix4::default().elements;
        let positions = vec![0., 0., 0., 0., 0.1, 2., 0., 0., 0., 0., 0.1, 2.];
        let mesh = bfe_content_native::placed::Part {
            instance: 0, attachment: None, model: String::new(), source: 0, geometry_key: String::new(), colours: None,
            matrix: same, positions, normals: vec![], uv: vec![], index: vec![],
            joints: [0, 0, 1, 1].iter().flat_map(|&j| [j, 0, 0, 0]).collect(), weights: [1., 0., 0., 0.].repeat(4),
            bones: vec![0.; 32], bind_inverse: same, center: [0., 0.05, 1.], radius: 1.35,
        };
        let part = Part { row: [0.; draw::REC_STRIDE], culled: PosedBounds::new(&mesh), node: 0, enclosed: false };
        for step in 0..48 {
            let now = f64::from(step);
            let mut input = [0.; t::STRIDE];
            input[t::YAW] = now * 0.8;
            input[t::GUN_PITCH] = [-0.7, 0., 0.7][step as usize % 3];
            turrets.owner.kick_turret(0, step as usize % 2, now);
            turrets.owner.pose_turret(0, &input, now);
            let turret = &mut turrets.rows[0];
            update_skin(&turrets.owner, turret);
            let root = &turrets.owner.nodes[turret.start + n::WORLD..][..16];
            let (row, allocations) = bfe_test_alloc::measure_thread(|| part.drawn(root, &turret.skin));
            assert_eq!(allocations, 0);
            let array = |at: usize| std::array::from_fn(|k| row[at + k]);
            let centre = [row[draw::REC_SPHERE], row[draw::REC_SPHERE + 1], row[draw::REC_SPHERE + 2]];
            let (centre, radius) = sphere_to_world(&array(draw::REC_WORLD), &centre, row[draw::REC_SPHERE + 3]);
            for (v, at) in mesh.positions.as_chunks::<3>().0.iter().enumerate() {
                let skin = std::array::from_fn(|k| f64::from(turret.skin[v / 2 * 16 + k]));
                let (p, _) = sphere_to_world(&skin, &at.map(f64::from), 0.);
                let away = (0..3).map(|k| (p[k] - centre[k]).powi(2)).sum::<f64>().sqrt();
                assert!(away < radius + 1e-4, "step {step}: vertex {v} is {away} from a sphere of {radius}");
            }
            assert!(radius < 2.7, "step {step}: {radius}");
        }
    }

    #[test]
    fn turret_flashes_follow_the_fired_barrel_for_the_gunner_and_an_observer() {
        let mut turrets = turrets();
        let class = [
            ("WeaponName", "main"), ("AimerNodeName", "gun"),
            ("BarrelNodeName", "barrel_l"), ("BarrelLength", "2.5"),
            ("NextBarrel", "-"), ("BarrelNodeName", "barrel_r"), ("BarrelLength", "4"),
            ("FirePointName", "hp_r"),
            ("WeaponSection", "2"), ("WeaponName", "other"),
            ("AimerNodeName", "gun"), ("BarrelNodeName", "hp_r"), ("BarrelLength", "8"),
        ].map(|(k,v)| (k.to_string(),v.to_string()));
        let authored = bfe_content::vehicle_swbf2::placed_barrels(&class, "main");
        assert_eq!(authored.lengths[0], ("barrel_l".to_string(), 2.5));
        let t = &mut turrets.rows[0];
        t.muzzles = vec![3, 6];
        t.lengths = vec![2.5, 0.];
        let (collision, world) = test_collision();
        let history = History::default();
        let sight = MountedSight::for_test(&history, &collision, world, 10, &[]);
        let mut fx = HullEffects::default();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.own.id = 10.;
        receiver.own.generation = 1.;
        receiver.own.mount_kind = k::TURRET;
        receiver.own.mount = Some((KEY.0, KEY.1, 0));
        let mut other = [0.; r::STRIDE];
        other[r::KIND] = k::SOLDIER as f64;
        other[r::ID] = 99.;
        other[r::GENERATION] = 2.;
        other[r::SEAT_PRESENT] = 1.;
        other[r::SEAT_VEHICLE_ID] = KEY.0.into();
        other[r::SEAT_VEHICLE_GENERATION] = KEY.1.into();
        receiver.set_test_row(1, other);
        receiver.set_test_row(0, aimed(1, 0.));
        turrets.frame(&receiver, None, 60., 1. / 60., &mut fx, &sight);
        let left = turrets.muzzle(0, Some(0)).unwrap().origin;
        let right = turrets.muzzle(0, Some(1)).unwrap().origin;
        let local = turrets.flash_gun(&receiver, (10, 1), left).unwrap();
        let remote = turrets.flash_gun(&receiver, (99, 2), right).unwrap();
        assert!(turrets.flash_gun(&receiver, (99, 1), right).is_none());
        receiver.own.mount_kind = k::VEHICLE;
        assert!(turrets.flash_gun(&receiver, (10, 1), left).is_none());
        for yaw in [0., 0.4, 1.2] {
            let mut input = [0.; t::STRIDE];
            input[t::YAW] = yaw;
            input[t::GUN_PITCH] = 0.3;
            turrets.owner.pose_turret(0, &input, 1.);
            assert_eq!(turrets.barrel_direction(KEY), turrets.flash_pose(local).map(|(_, dir)| dir));
            let (at, dir) = turrets.flash_pose(local).unwrap();
            // The round leaves where the flash is, at the barrel's end.
            let muzzle = turrets.muzzle(0, Some(0)).unwrap();
            let base = muzzle.base.unwrap();
            for i in 0..3 {
                assert!((at[i] - muzzle.origin[i]).abs() < 1e-9);
                assert!((at[i] - base[i] - 2.5 * dir[i]).abs() < 1e-9);
            }
            assert!((at[1] - base[1]).abs() > 0.7);
            assert_eq!(turrets.flash_pose(remote).unwrap().0, turrets.muzzle(0, Some(1)).unwrap().origin);
        }
        // Enhanced, the flash is where the drawn barrel ends, short of the class's length.
        turrets.rows[0].mouths = vec![Some(1.25), None];
        for (enhanced, reach) in [(true, 1.25), (false, 2.5)] {
            turrets.enhanced_flashes = enhanced;
            let (at, dir) = turrets.flash_pose(local).unwrap();
            let base = turrets.muzzle(0, Some(0)).unwrap().base.unwrap();
            for i in 0..3 {
                assert!((at[i] - base[i] - reach * dir[i]).abs() < 1e-9);
            }
        }
        turrets.rows[0].generation += 1.;
        assert!(turrets.flash_pose(local).is_none());
    }

    #[test]
    fn a_guns_mouth_is_the_end_of_the_metal_round_its_bore() {
        let at = |x: f64, y: f64, z: f64| Vector3::new(x, y, z);
        let metal = [at(0.1, 2., 1.5), at(-0.1, 2., 1.9), at(0., 2.1, 1.4), at(0., 2.9, 4.)];
        let ahead = mouth(at(0., 2., 1.), at(0., 0., 1.), metal.into_iter()).unwrap();
        assert!((ahead - 0.9).abs() < 1e-12);
        // A mark ahead of the barrel comes back to it.
        let back = mouth(at(0., 2., 3.), at(0., 0., 1.), metal.into_iter()).unwrap();
        assert!((back + 1.1).abs() < 1e-12);
        assert_eq!(mouth(at(5., 2., 3.), at(0., 0., 1.), metal.into_iter()), None);
    }
}
