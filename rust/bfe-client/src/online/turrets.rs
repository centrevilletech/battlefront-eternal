//! Armed buildings retain the shared prop tree and Turret.present owner.
//! Packet callbacks name buildings; a frame publishes all drums, guns and
//! rider sources together, preserving the authored bind and parent turns.
use super::receiver::Receiver;
use super::hull_effects::{Body, ClassFx, Frame, HullEffects};
use crate::render_bridge::Bridge;
use bfe_content_native::{placed::Placements, BattleContent};
use bfe_presentation::{
    layout::{prop_frame as f, scene_node as n, turret_presentation_input as t, VERSION},
    network_layout::{net_kind as k, net_record as r},
    props::Props,
    scene::{Input, Node},
    turrets::Descriptor,
};
use bfe_render::instances as draw;
use three::{Matrix4, Quaternion, Vector3};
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
    node: usize,
    enclosed: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct TurretMuzzle {
    pub origin: [f64; 3],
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
struct Turret {
    // Its place among the live buildings, which records name it by.
    building: Option<usize>,
    instance: usize,
    start: usize,
    bones: Vec<usize>,
    muzzles: Vec<usize>,
    aim_node: usize,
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
    aim: super::seat_view::View,
    heard: AimHistory,
}
pub struct Turrets {
    pub owner: Box<Props>,
    rows: Vec<Turret>,
    pub visible: usize,
    pub hidden: Option<usize>,
    preview: Box<bfe_presentation::network::preview::Phase>,
    /// The aim of the turret the player mans as this frame shows it (the minimap's heading).
    pub gunner_yaw: Option<f64>,
}
/// The turret the player mans, as a frame shows it: the drum's yaw and pitch in the turret's own
/// frame (what its rig and its camera are given; both add the turret's facing themselves), and
/// the world yaw the gunner looks along, which is that yaw plus the facing (the minimap's heading).
/// `values` are the mounted checkpoint's yaw, pitch and their two rates: the baseline every
/// pending command, and then the look no command has yet, is replayed on.
fn gunner_shown(
    preview: &mut bfe_presentation::network::preview::Phase,
    view: &super::seat_view::View,
    facing: f64,
    turret: (f64, f64),
    values: &[f64],
    history: &super::replay::History,
) -> ([f64; 2], f64) {
    use bfe_presentation::network_layout::{net_preview_frame as p, net_preview_output as o};
    let a = &mut preview.frame;
    a.fill(0.);
    a[p::ENABLED] = 1.;
    a[p::PREDICTED] = 1.;
    a[p::SCALE] = 1.;
    a[p::ZOOM] = 1.;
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
    history.preview(preview);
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
            let aim_node = ids[gun.or(drum).unwrap_or(root) as usize];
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
                for row in admission.records {
                    recipes.push(Part { row, node, enclosed });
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
            } else if let Some(v) = settings.and_then(|s| s.get("f2aa4a90")) {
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
                instance,
                building: buildings.iter().position(|source| *source == instance),
                start,
                bones,
                muzzles,
                aim_node,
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
                aim: super::seat_view::View::new(&view),
                heard: AimHistory::default(),
            });
        }
        Ok(Self { owner, rows, visible: 0, hidden: None, preview: Box::new(Default::default()), gunner_yaw: None })
    }
    pub fn source(&self, id: f64, generation: f64) -> Option<usize> {
        self.rows.iter().position(|t| t.id == id && t.generation == generation && t.shown)
    }
    pub fn rider(&self, index: usize) -> Option<(&str, bool)> {
        let t = self.rows.get(index)?;
        Some((t.clip.as_deref().unwrap_or("human_minigun_9pose"), t.nine))
    }
    pub fn muzzle_pose(&self, building: usize, barrel: Option<usize>) -> Option<TurretMuzzle> {
        let turret = self.rows.iter().find(|t| t.building == Some(building) && t.shown)?;
        let node = if !turret.muzzles.is_empty() {
            turret.muzzles[barrel.unwrap_or(0) % turret.muzzles.len()]
        } else {
            turret.aim_node
        };
        let at = turret.start + node * n::STRIDE + n::WORLD;
        let m = &self.owner.nodes[at..at + 16];
        let root_at = turret.start + turret.root_node * n::STRIDE + n::WORLD;
        let r = &self.owner.nodes[root_at..root_at + 16];
        Some(TurretMuzzle {
            origin: [m[12], m[13], m[14]],
            basis: basis_columns(m),
            root_basis: basis_columns(r),
        })
    }
    pub fn frame(&mut self, receiver: &Receiver, history: &super::replay::History, dt: f64, effects: &mut HullEffects) {
        self.gunner_yaw = None;
        for row in receiver.active().filter(|r| r[r::KIND] == k::TURRET as f64) {
            if let Some((index, turret)) = self.rows.iter_mut().enumerate().find(|(_, t)| t.building == Some(row[r::BUILDING] as usize)) {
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
        if let Some((space, alpha)) = receiver.space.as_ref().and_then(|h| h.sample(receiver.clock.shown)) {
            for (i, turret) in self.rows.iter_mut().enumerate() {
                if let Some(matrix) = space.placement(turret.instance, alpha) { self.owner.place_turret(i, matrix); }
                let Some(building) = turret.building else { continue };
                let Ok(index) = space.turrets.binary_search_by_key(&building, |t| t.building) else { continue };
                let aim = &space.turrets[index];
                turret.space_live = true;
                turret.shown = aim.alive;
                if let Some(health) = aim.health {
                    turret.health = f64::from(health);
                }
                let [yaw, pitch] = std::array::from_fn(|k| {
                    let delta = aim.current[k] - aim.previous[k];
                    aim.previous[k] + alpha * delta.sin().atan2(delta.cos())
                });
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
                    let turret = &self.rows[index];
                    let facing = turret.camera[bfe_presentation::layout::camera_frame::TURRET_FACING];
                    let (shown, heading) = gunner_shown(&mut self.preview, &turret.aim, facing, (mount.id as f64, mount.generation as f64), &mount.values, history);
                    let input = &mut self.owner.turret_input[index * t::STRIDE..][..t::STRIDE];
                    input[t::YAW] = shown[0];
                    input[t::PITCH] = shown[1];
                    self.gunner_yaw = Some(heading);
                    input[t::GUN_YAW] = mount.values[4];
                    input[t::GUN_PITCH] = mount.values[5];
                }
            }
        }
        self.owner.input[f::VERSION] = VERSION as f64;
        self.owner.input[f::DT] = dt;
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
            for (i, node) in turret.bones.iter().enumerate() {
                let at = turret.start + node * n::STRIDE + n::WORLD;
                let mut world = Matrix4::default();
                world.elements.copy_from_slice(&self.owner.nodes[at..at + 16]);
                let mut skin = Matrix4::default();
                skin.multiply_matrices(&world, &turret.inverses[i]);
                for (k, v) in skin.elements.iter().enumerate() {
                    turret.skin[i * 16 + k] = *v as f32;
                }
            }
        }
    }
    pub fn camera(&self, id: f64, generation: f64, x: &mut [f64]) -> Option<usize> {
        use bfe_presentation::layout::camera_frame as f;
        let index = self.source(id, generation)?;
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
        Some(index)
    }
    pub fn turret_force_mode(&self, id: f64, generation: f64) -> u8 {
        self.source(id, generation).map_or(0, |i| self.rows[i].aim.force_mode)
    }
    // Shadow storage covers the largest admitted rig, including models that
    // have not appeared in a snapshot yet.
    pub fn max_bones(&self) -> usize {
        self.rows.iter().map(|turret| turret.inverses.len()).max().unwrap_or(1)
    }
    pub fn record_budget(&self) -> usize {
        self.rows.iter().filter(|t| t.shown).map(|t| t.parts.len()).sum()
    }
    pub fn hidden_shadow_budget(&self) -> usize {
        self.hidden
            .and_then(|index| self.rows.get(index))
            .filter(|t| t.shown)
            .map_or(0, |t| t.parts.iter().filter(|p| p.enclosed).count())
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
                if (self.hidden == Some(index) && part.enclosed) != hidden { continue; }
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
                let mut inverse = Matrix4::default();
                inverse.elements.copy_from_slice(world);
                inverse.invert();
                let mut row = part.row;
                row[draw::REC_MOTION_ID]=17179869184.+t.id;row[draw::REC_MOTION_GENERATION]=t.generation;row[draw::REC_MOTION_PART]=part_index as f64;
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(world);
                row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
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

#[cfg(test)]
mod gunner_tests {
    use super::gunner_shown;
    use crate::online::{replay::History, seat_view::View};
    use bfe_presentation::network::preview::Phase;

    // A turret that faces south-west (2.2 rad from +Z) with its drum 0.3 rad off centre: the
    // rig gets the drum's own angle, the minimap the direction the gunner really looks in.
    #[test]
    fn a_gunners_heading_is_the_turrets_facing_plus_its_drum() {
        let view = View::new(&serde_json::json!({"turret": {}, "pitchLimits": [-0.5, 0.5], "turnRate": 2., "filter": 10.}));
        let mut preview = Phase::new();
        let (shown, heading) = gunner_shown(&mut preview, &view, 2.2, (14., 2.), &[0.3, 0.1, 0., 0., 0., 0.], &History::default());
        assert!((shown[0] - 0.3).abs() < 1e-12 && (shown[1] - 0.1).abs() < 1e-12, "{shown:?}");
        assert!((heading - 2.5).abs() < 1e-12, "{heading}");
    }
}

#[cfg(test)]
mod aim_history_tests {
    use super::AimHistory;
    use std::f64::consts::PI;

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
