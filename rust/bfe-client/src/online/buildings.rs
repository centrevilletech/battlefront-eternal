//! Placed building looks follow the shared world's published life and supply state.
use super::receiver::Receiver;
use crate::render_bridge::Bridge;
use bfe_content_native::BattleContent;
use bfe_pose::rig::hull::HullRig;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::instances as draw;
use three::{Matrix4, Quaternion, Vector3};
use super::hull_effects::{Body, ClassFx, Frame, HullEffects};

// The high word identifies placements (1), characters (2), hulls (3),
// turrets (4) and live building looks (5). The compact building id is local.
const BUILDING_MOTION_BASE: f64 = 21_474_836_480.;

#[derive(Default)]
struct Motion {
    generation: u32,
    // A replacement can already have the same look by the next frame.
    // The two publishers name their objects differently.
    turret_life: (u32, u32),
    system_life: u32,
}
impl Motion {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }
}

struct Look {
    bind: Vec<(Vector3, Quaternion)>,
    rig: HullRig,
    inverses: Vec<Matrix4>,
    skin: Vec<f32>,
    rows: Vec<[f64; draw::REC_STRIDE]>,
    moving_locals: Vec<Matrix4>,
    names: Vec<String>,
    nodes: Vec<f64>,
    // A station's animated nodes, found once: the wobbling one, and those that
    // rotate and spin while it serves (node and bone index).
    wobble: Option<(three::NodeId, usize)>,
    rotate: Vec<(three::NodeId, usize)>,
    spin: Vec<(three::NodeId, usize)>,
    // Its pose changed since its matrices were last worked out.
    stale: bool,
}
impl Look {
    // The look's matrices, worked out again only when its pose changed.
    fn refresh(&mut self) {
        if self.stale {
            self.update();
            self.stale = false;
        }
    }
    fn update(&mut self) {
        self.rig.tree.update_matrix_world(self.rig.root, true);
        self.nodes[..16].copy_from_slice(&self.rig.tree.node(self.rig.root).matrix_world.elements);
        for (i, id) in self.rig.bones.iter().chain(std::iter::once(&self.rig.static_bone)).enumerate() {
            let mut m = self.rig.tree.node(*id).matrix_world;
            if i < self.rig.bones.len() {
                self.nodes[(i + 1) * 16..(i + 2) * 16].copy_from_slice(&m.elements);
            }
            m.multiply(&self.inverses[i]);
            for j in 0..16 { self.skin[i * 16 + j] = m.elements[j] as f32; }
        }
    }
}
struct Objective {
    pose: bfe_pose::Pose,
    idle: Option<bfe_pose::Clip>,
    death: Option<bfe_pose::Clip>,
    span: f64,
    left: f64,
    time: f64,
    seen: bool,
    effects: Option<ClassFx>,
    body: Body,
}
fn clip(source: &bfe_content::clips::Clip) -> bfe_pose::Clip {
    bfe_pose::Clip { frames: source.frames_f64() as usize, fps: source.fps,
        root_motion: source.root_motion, tracks: source.tracks.iter().map(|n| *n as i32).collect(), data: source.data().to_vec() }
}
// A building's settings that move it, read once.
struct Settings {
    rotate_speed: f64,
    wait_time: f64,
    wobble_factor: f64,
    max_health: f64,
}
struct Building {
    turret: bool,
    station: bool,
    id: usize,
    moving_instance: Option<usize>,
    motion: Motion,
    looks: [Option<Look>; 3],
    state: usize,
    health: f64,
    settings: Settings,
    placement: Matrix4,
    mode: bool,
    active: f64,
    yaw: f64,
    wait: f64,
    turning: bool,
    direction: f64,
    span: f64,
    seed: u32,
    station_bounds: [[f64; 3]; 2],
    objective: Option<Objective>,
}
impl Building {
    fn place_moving(&mut self, placement: Matrix4) {
        if self.placement.elements == placement.elements { return; }
        self.placement = placement;
        for look in self.looks.iter_mut().flatten() {
            look.rig.tree.node_mut(look.rig.root).matrix = placement;
            look.stale = true;
            for (row, local) in look.rows.iter_mut().zip(&look.moving_locals) {
                let mut world = placement;
                world.multiply(local);
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&world.elements);
                world.invert();
                row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&world.elements);
            }
        }
    }

    fn draw_look(&self) -> usize {
        if self.objective.as_ref().is_some_and(|o| o.left > 0.) { 0 } else { self.state }
    }
    fn state(&mut self, state: usize) {
        // Count even transitions between two draws that return to this look.
        let changed = state != self.state;
        if changed {
            self.motion.reset();
        }
        if let Some(o) = self.objective.as_mut() {
            if changed {
                o.left = if o.seen && self.state == 0 && state == 1 { o.span } else { 0. };
                o.time = 0.;
            }
            o.seen = true;
        }
        self.state = state;
    }
}
/// The wreck's world bounds and current repair progress for destruction effects.
pub struct StationFrame {
    pub id: usize,
    pub destroyed: bool,
    pub health: f64,
    pub max_health: f64,
    pub bounds: [[f64; 3]; 2],
    pub center: [f64; 3],
}
pub struct Buildings {
    rows: Vec<Building>,
    epoch: f64,
    last_shown: f64,
    // Whether each row was destroyed when last watched (newly_wrecked).
    wrecked: Vec<bool>,
}
fn number(s: &bfe_content::Value, key: &str, default: f64) -> f64 {
    bfe_content::odf::num(s.get(key), default)
}
impl Buildings {
    fn from_rows(rows: Vec<Building>) -> Self {
        Self { rows, epoch: 0., last_shown: 0., wrecked: Vec::new() }
    }

    pub async fn new(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        effects: &[(String, usize)],
        class_base: usize,
    ) -> Result<Self, String> {
        let cascades = bridge.shadow_cascades();
        let mut rows = Vec::new();
        let mut budget = crate::loading_work::Budget::new();
        let Some(data) = content.content.battle.props.as_ref() else {
            return Ok(Self::from_rows(rows));
        };
        for (id, source) in
            bfe_sim::world::admit::rows::props::live_sources(&content.content.battle)
                .into_iter()
                .enumerate()
        {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let desc = data
                .get("instances")
                .and_then(|v| v.at(source))
                .ok_or("missing building")?;
            let base = desc.get("base").and_then(bfe_content::Value::as_str).unwrap_or("");
            let space_map = content.content.battle.swbf2.as_ref().map(|b| &b.map_admission);
            let destructible = space_map.is_some() && bfe_content_native::placed::swbf2_destructible_look(
                base, desc.get("destroyed").and_then(|v| v.get("model")).and_then(bfe_content::Value::as_str).is_some(),
            );
            if !destructible && !matches!(base, "powerupstation" | "commandpost" | "armedbuilding") {
                continue;
            }
            let turret =
                desc.get("base").and_then(bfe_content::Value::as_str) == Some("armedbuilding");
            let moving_instance = space_map.and_then(|map| {
                let name = desc.get("name")?.as_str()?;
                map.world_animations.animates_object(name).then_some(source)
            });
            let mut looks = [None, None, None];
            let mut placement = Matrix4::default();
            for (i, n) in desc
                .get("matrix")
                .and_then(bfe_content::Value::as_array)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .take(16)
            {
                placement.elements[i] = n.as_f64().unwrap_or(0.);
            }
            for (index, slot) in looks.iter_mut().enumerate() {
                if turret && index == 0 {
                    continue;
                }
                let model = if index == 0 {
                    desc.get("model")
                } else {
                    desc.get(if index == 1 { "destroyed" } else { "unbuilt" })
                        .and_then(|v| v.get("model"))
                };
                let Some(model) = model.and_then(bfe_content::Value::as_str) else {
                    continue;
                };
                let Some(rig) = data.get("models").and_then(|v| v.get(model)) else {
                    continue;
                };
                let def = bfe_pose::rig::content::hull_records(
                    &bfe_content::Value::Null,
                    rig,
                    &[],
                    vec![],
                    false,
                );
                let mut rig = HullRig::try_new(&def)?;
                let inverses = rig
                    .bones
                    .iter()
                    .chain(std::iter::once(&rig.static_bone))
                    .map(|id| {
                        let mut m = rig.tree.node(*id).matrix_world;
                        m.invert();
                        m
                    })
                    .collect::<Vec<_>>();
                rig.tree.node_mut(rig.root).matrix = placement;
                rig.tree.node_mut(rig.root).matrix_auto_update = false;
                rig.tree.update_matrix_world(rig.root, true);
                let admitted = if content.family == bfe_content_native::GameFamily::Swbf2 {
                    let empty_bumps = std::collections::HashMap::new();
                    crate::static_scene::props_swbf2(
                        bridge,
                        content,
                        textures,
                        bfe_content_native::placed::admit_look(content, source, index)?,
                        cascades,
                        false,
                        &empty_bumps,
                    )?
                } else {
                    crate::static_scene::props(
                        bridge,
                        content,
                        textures,
                        bfe_content_native::placed::admit_look(content, source, index)?,
                        cascades,
                        false,
                    )?
                };
                let bind = rig
                    .bones
                    .iter()
                    .map(|id| {
                        let n = rig.tree.node(*id);
                        (n.position, n.quaternion)
                    })
                    .collect();
                let settings = desc.get("settings").unwrap_or(&bfe_content::Value::Null);
                let wobble = settings
                    .get("IdleWobbleNode")
                    .and_then(bfe_content::Value::as_str)
                    .and_then(|name| rig.by_name.get(&name.to_lowercase()))
                    .map(|i| (rig.bones[i], i));
                let listed = |key: &str| -> Vec<(three::NodeId, usize)> {
                    let names = settings
                        .get(key)
                        .map(|v| {
                            v.as_array()
                                .map(|a| a.iter().filter_map(bfe_content::Value::as_str).collect::<Vec<_>>())
                                .unwrap_or_else(|| v.as_str().into_iter().collect())
                        })
                        .unwrap_or_default();
                    names.into_iter().filter_map(|name| rig.named(Some(name))).filter_map(|id| Some((id, rig.bone_index(id)?))).collect()
                };
                let (rotate, spin) = (listed("ActiveRotateNode"), listed("ActiveSpinNode"));
                let moving_locals = if moving_instance.is_some() {
                    let mut inverse = placement;
                    inverse.invert();
                    admitted.records.iter().map(|row| {
                        let mut original = Matrix4::default();
                        original.elements.copy_from_slice(&row[draw::REC_WORLD..draw::REC_WORLD + 16]);
                        let mut local = inverse;
                        local.multiply(&original);
                        local
                    }).collect()
                } else { Vec::new() };
                *slot = Some(Look {
                    bind,
                    skin: vec![0.; inverses.len() * 16],
                    rig,
                    inverses,
                    rows: admitted.records, moving_locals,
                    names: std::iter::once(String::new()).chain(def.bones.iter().map(|b| b.name.clone())).collect(),
                    nodes: vec![0.; (def.bones.len() + 1) * 16],
                    wobble,
                    rotate,
                    spin,
                    stale: true,
                });
            }
            let source_settings = desc.get("settings").unwrap_or(&bfe_content::Value::Null);
            let settings = Settings {
                rotate_speed: number(source_settings, "IdleRotateSpeed", 1.),
                wait_time: number(source_settings, "IdleWaitTime", 2.),
                wobble_factor: number(source_settings, "IdleWobbleFactor", 0.),
                max_health: number(source_settings, "MaxHealth", 1.),
            };
            let wait = settings.wait_time;
            let objective = if desc.get("base").and_then(bfe_content::Value::as_str) == Some("commandpost") {
                looks[0].as_ref().map(|look| {
                    let model = desc.get("model").and_then(bfe_content::Value::as_str).unwrap_or("");
                    let bank = content.content.prop_clips.iter().find(|(name, _)| name == model).and_then(|(_, bank)| bank.as_ref());
                    let animation = desc.get("animation");
                    let get = |key| animation.and_then(|a| a.get(key)).and_then(bfe_content::Value::as_str).and_then(|n| bank.and_then(|b| b.get(n)));
                    let idle = get("idle").map(clip);
                    let death = get("death").map(clip);
                    let span = desc.get("fx").and_then(|fx| fx.get("dying")).and_then(|d| d.get("span"))
                        .and_then(bfe_content::Value::as_f64).unwrap_or_else(|| death.as_ref().map_or(0., |c| c.frames as f64 / c.fps));
                    let root = look.names.iter().skip(1).position(|n| matches!(n.to_lowercase().as_str(), "dummyroot" | "dummy_root")).unwrap_or(0);
                    Objective { pose: bfe_pose::Pose::new(look.rig.bones.len(), root as i32), idle, death,
                        span, left: 0., time: 0., seen: false,
                        effects: ClassFx::parse(class_base + source, desc, look.names.clone(), |name| effects.iter().find(|(n, _)| n == name).map(|(_, id)| *id)),
                        body: Body::default() }
                })
            } else { None };
            let bounds_model = desc.get("destroyed").and_then(|d| d.get("model"))
                .or_else(|| desc.get("model")).and_then(bfe_content::Value::as_str)
                .and_then(|name| data.get("models").and_then(|m| m.get(name)));
            let bounds = bounds_model.and_then(|m| m.get("box"));
            let local: [[f64; 3]; 2] = std::array::from_fn(|side| std::array::from_fn(|axis|
                bounds.and_then(|b| b.at(side)).and_then(|b| b.at(axis))
                    .and_then(bfe_content::Value::as_f64)
                    .unwrap_or([[-0.5, 0., -0.5], [0.5, 1.2, 0.5]][side][axis])));
            let mut station_bounds = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
            for corner in 0..8 {
                let mut p = Vector3::new(local[corner & 1][0], local[(corner >> 1) & 1][1], local[(corner >> 2) & 1][2]);
                p.apply_matrix4(&placement);
                for (axis, value) in [p.x, p.y, p.z].into_iter().enumerate() {
                    station_bounds[0][axis] = station_bounds[0][axis].min(value);
                    station_bounds[1][axis] = station_bounds[1][axis].max(value);
                }
            }
            rows.push(Building {
                turret,
                station: desc.get("base").and_then(bfe_content::Value::as_str)
                    == Some("powerupstation"),
                id, moving_instance,
                motion: Motion::default(),
                state: if looks[2].is_some() { 2 } else { 0 },
                health: if looks[2].is_some(){0.}else{number(source_settings,"MaxHealth",f64::INFINITY)},
                looks,
                settings,
                placement,
                mode: false,
                active: 0.,
                yaw: 0.,
                wait,
                turning: false,
                direction: 1.,
                span: 1.,
                seed: (id as u32 + 1) * 7919,
                station_bounds,
                objective,
            });
        }
        Ok(Self::from_rows(rows))
    }
    pub fn frame(&mut self, receiver: &Receiver, dt: f64, effects: &mut HullEffects) {
        if self.epoch != receiver.epoch || self.last_shown > receiver.clock.shown {
            for b in &mut self.rows {
                b.motion.reset();
            }
        }
        self.epoch = receiver.epoch;
        self.last_shown = receiver.clock.shown;
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::SUMMARY as f64 || field.row[r::SCHEMA] != 7. {
                continue;
            }
            type State<'a> = (
                usize,
                &'a str,
                Option<f64>,
                f64,
                Option<&'a str>,
                f64,
                f64,
                f64,
                f64,
                bool,
                bool,
            );
            let Ok(s) = serde_json::from_slice::<State>(&field.bytes[..field.length]) else {
                continue;
            };
            if let Some(b) = self.rows.iter_mut().find(|b| b.id == s.0) {
                b.state(match s.1 {
                    "built" => 0,
                    "destroyed" => 1,
                    _ => 2,
                });
                b.health = s.2.unwrap_or(f64::INFINITY);
                b.mode = s.4 == Some("active");
                b.active = s.5;
            }
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] == k::TURRET as f64)
        {
            if let Some(b) = self
                .rows
                .iter_mut()
                .find(|b| b.turret && b.id == row[r::BUILDING] as usize)
            {
                b.health = row[r::HEALTH];
                let life = (row[r::ID] as u32, row[r::GENERATION] as u32);
                if b.motion.turret_life != life {
                    b.motion.turret_life = life;
                    b.motion.reset();
                }
                b.state(match row[r::STATE] as u32 {
                    1 => 0,
                    2 => {
                        if b.looks[1].is_some() {
                            1
                        } else {
                            2
                        }
                    }
                    _ => 2,
                });
            }
        }
        if let Some((frame, alpha)) = receiver.space.as_ref().and_then(|s| s.sample(receiver.clock.shown)) {
            for building in &mut self.rows {
                let dead_state = if building.looks[1].is_some() { 1 } else { 2 };
                if let Some(system) = frame.system(building.id) {
                    if building.motion.system_life != system.generation {
                        building.motion.system_life = system.generation;
                        building.motion.reset();
                    }
                    building.state(if system.alive { 0 } else { dead_state });
                    building.health = system.health;
                } else if let Ok(index) = frame.turrets.binary_search_by_key(&building.id, |t| t.building) {
                    let turret = &frame.turrets[index];
                    building.state(if turret.alive { 0 } else { dead_state });
                    if let Some(health) = turret.health {
                        building.health = f64::from(health);
                    }
                }
                if let Some(matrix) = building.moving_instance.and_then(|i| frame.placement(i, alpha)) {
                    building.place_moving(Matrix4 { elements: matrix });
                }
            }
        }
        for b in &mut self.rows {
            if let (Some(objective), Some(look)) = (b.objective.as_mut(), b.looks[0].as_mut()) {
                let dying = objective.left > 0.;
                if dying || b.state == 0 {
                    objective.time += dt;
                    objective.left = (objective.left - dt).max(0.);
                    // The death clip keeps the intact rig until draw_look
                    // switches to the wreck, with no further state message.
                    if dying && objective.left == 0. {
                        b.motion.reset();
                    }
                    let clip = if dying { objective.death.as_ref() } else { objective.idle.as_ref() };
                    if let Some(clip) = clip {
                        objective.pose.clear();
                        objective.pose.add(clip, objective.time, 1., !dying);
                        for (i, id) in look.rig.bones.iter().enumerate() {
                            let w = objective.pose.w[i] as f64;
                            if w <= 1e-6 { continue; }
                            let q = &objective.pose.q[i * 4..];
                            let p = &objective.pose.t[i * 3..];
                            let node = look.rig.tree.node_mut(*id);
                            node.quaternion.set(q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64).normalize();
                            node.position.set(p[0] as f64 / w, p[1] as f64 / w, p[2] as f64 / w);
                        }
                        look.stale = true;
                    }
                }
                look.refresh();
                if let Some(fx) = objective.effects.as_ref() {
                    effects.hull(fx, &mut objective.body, Frame {
                        key: (1 << 48) | b.id as u64,
                        generation: 0,
                        state: if b.state == 0 { 0 } else if objective.left > 0. { 1 } else { 2 },
                        dying: objective.span - objective.left,
                        health: b.health, thrusting: false, velocity: [0.; 3], water: None,
                        nodes: Some((&look.nodes, 16, 0)),
                    }, dt);
                }
            }
            if b.station && b.state == 0 {
                let speed = b.settings.rotate_speed;
                if b.mode {
                    b.active += dt;
                    b.wait = b.settings.wait_time;
                    b.turning = false;
                } else {
                    b.wait -= dt;
                    if b.wait < 0. {
                        if b.turning {
                            b.turning = false;
                            b.wait = b.settings.wait_time;
                        } else {
                            b.turning = true;
                            b.direction = -b.direction;
                            b.seed = b.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            b.span = std::f64::consts::PI
                                * (0.75 + 0.5 * b.seed as f64 / u32::MAX as f64)
                                / speed;
                            b.wait = b.span;
                        }
                    }
                    if b.turning {
                        b.yaw += b.direction * speed * dt;
                    }
                }
            }
            let shown = b.draw_look();
            let Some(look) = b.looks[shown].as_mut() else {
                continue;
            };
            if b.station && b.state == 0 {
                // Pose from the authored bind on each frame; waiting retains the last pose.
                let root = look.rig.root;
                let mut turn = Matrix4::default();
                turn.make_rotation_y(b.yaw);
                let mut matrix = b.placement;
                matrix.multiply(&turn);
                if look.rig.tree.node(root).matrix.elements != matrix.elements {
                    look.rig.tree.node_mut(root).matrix = matrix;
                    look.stale = true;
                }
                if let Some((id, index)) = look.wobble {
                    let (position, quaternion) = look.bind[index];
                    let n = look.rig.tree.node_mut(id);
                    if b.mode {
                        n.position = position;
                        n.position.y += 0.04 * ((std::f64::consts::TAU * b.active).cos() - 1.);
                        n.quaternion = quaternion;
                        look.stale = true;
                    } else if b.turning {
                        let mut q = Quaternion::default();
                        q.set_from_axis_angle(
                            &Vector3::new(0., 0., 1.),
                            (12. * std::f64::consts::PI * b.wait / b.span).sin() * b.settings.wobble_factor,
                        );
                        n.quaternion = quaternion;
                        n.quaternion.multiply(&q);
                        n.position = position;
                        look.stale = true;
                    }
                }
                if b.mode {
                    for (nodes, axis, amount) in [
                        (&look.rotate, Vector3::new(1., 0., 0.), 0.15),
                        (&look.spin, Vector3::new(0., 0., 1.), std::f64::consts::PI),
                    ] {
                        for &(id, index) in nodes {
                            let mut q = Quaternion::default();
                            q.set_from_axis_angle(&axis, amount * (std::f64::consts::TAU * b.active).sin());
                            let n = look.rig.tree.node_mut(id);
                            n.quaternion = look.bind[index].1;
                            n.quaternion.multiply(&q);
                        }
                    }
                    look.stale = true;
                }
            }
            look.refresh();
        }
    }
    /// Where each building (not a power-up droid) destroyed since the last
    /// call stands; one already destroyed when first watched is not new.
    pub fn newly_wrecked(&mut self) -> Vec<[f64; 3]> {
        let is_wrecked = |b: &Building| b.state == 1 || (b.turret && b.state != 0);
        let first = self.wrecked.len() != self.rows.len();
        if first {
            self.wrecked = self.rows.iter().map(is_wrecked).collect();
            return Vec::new();
        }
        let mut out = Vec::new();
        for (b, was) in self.rows.iter().zip(self.wrecked.iter_mut()) {
            let now = is_wrecked(b);
            if now && !*was && !b.station {
                let p = &b.placement.elements;
                out.push([p[12], p[13], p[14]]);
            }
            *was = now;
        }
        out
    }
    pub fn position(&self, id: usize) -> Option<[f64; 3]> {
        let p = &self.rows.iter().find(|b| b.id == id)?.placement.elements;
        Some([p[12], p[13], p[14]])
    }
    pub fn states(&self) -> impl Iterator<Item=(usize, &'static str, f64, bool, f64)> + '_ {
        self.rows.iter().map(|b|(b.id,["built","destroyed","unbuilt"][b.state],b.health,b.mode,b.active))
    }
    pub fn station_frames(&self) -> impl Iterator<Item = StationFrame> + '_ {
        self.rows.iter().filter(|b| b.station).map(|b| StationFrame {
            id: b.id,
            destroyed: b.state == 1,
            health: b.health,
            max_health: b.settings.max_health,
            bounds: b.station_bounds,
            center: std::array::from_fn(|i| (b.station_bounds[0][i] + b.station_bounds[1][i]) * 0.5),
        })
    }
    pub fn max_bones(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|b| b.looks.iter().flatten())
            .map(|l| l.inverses.len())
            .max()
            .unwrap_or(1)
    }
    pub fn record_budget(&self) -> usize {
        self.rows
            .iter()
            .filter_map(|b| b.looks[b.draw_look()].as_ref())
            .map(|l| l.rows.len())
            .sum()
    }
    pub fn append(
        &self,
        bridge: &mut Bridge,
        records: usize,
        bones: usize,
    ) -> (usize, usize) {
        self.append_into(
            &mut bridge.r.core.input,
            &mut bridge.r.core.bones,
            &mut bridge.r.instances.overflow,
            records,
            bones,
        )
    }
    fn append_into(
        &self,
        input: &mut [f64],
        palette: &mut [f32],
        overflow: &mut draw::InstanceOverflow,
        mut records: usize,
        mut bones: usize,
    ) -> (usize, usize) {
        for b in &self.rows {
            let Some(l) = b.looks[b.draw_look()].as_ref() else {
                continue;
            };
            // Separate parts can share geometry. Their admitted order stays
            // fixed as the visible record and palette offsets change.
            for (part, recipe) in l.rows.iter().enumerate() {
                let count = l.inverses.len();
                if records >= draw::MAX_RECORDS {
                    overflow.note_record_drop(1);
                    continue;
                }
                if bones + count > draw::MAX_BONES {
                    overflow.note_bone_drop(1);
                    continue;
                }
                let mut row = *recipe;
                row[draw::REC_MOTION_ID] = BUILDING_MOTION_BASE + b.id as f64;
                row[draw::REC_MOTION_GENERATION] = f64::from(b.motion.generation);
                row[draw::REC_MOTION_PART] = part as f64;
                row[draw::REC_BONE_AT] = bones as f64;
                row[draw::REC_BONES] = count as f64;
                palette[bones * 16..(bones + count) * 16].copy_from_slice(&l.skin);
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
                bones += count;
            }
        }
        (records, bones)
    }
}

#[cfg(test)]
mod motion_tests;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn test_turret(id: usize, state: usize, at: [f64; 3]) -> Building {
        let mut placement = Matrix4::default();
        placement.elements[12..15].copy_from_slice(&at);
        Building {
            turret: true,
            station: false,
            id,
            moving_instance: None,
            motion: Motion::default(),
            looks: [None, None, None],
            state,
            health: if state == 0 { 800. } else { 0. },
            settings: Settings { rotate_speed: 1., wait_time: 2., wobble_factor: 0., max_health: 800. },
            placement,
            mode: false,
            active: 0.,
            yaw: 0.,
            wait: 2.,
            turning: false,
            direction: 1.,
            span: 1.,
            seed: 1,
            station_bounds: [[0.; 3]; 2],
            objective: None,
        }
    }

    #[test]
    fn buildable_turret_triggers_newly_wrecked_on_unbuilt_transition_and_keeps_pad_state() {
        // Starts unbuilt (state = 2, no DestroyedGeometryName).
        let mut buildings = Buildings::from_rows(vec![test_turret(20, 2, [10., 2., 30.])]);
        assert!(buildings.newly_wrecked().is_empty(), "initial observation must not fire");
        // Engineer builds it (2 -> 0): not wrecked.
        buildings.rows[0].state(0);
        assert!(buildings.newly_wrecked().is_empty(), "building a turret must not fire newly_wrecked");
        // Destroyed (0 -> 2, Unbuilt pad): must fire newly_wrecked for Enhanced destruction!
        buildings.rows[0].state(2);
        assert_eq!(buildings.newly_wrecked(), vec![[10., 2., 30.]], "destroyed buildable turret (0 -> 2) must trigger newly_wrecked");
        // Stays unbuilt: must not re-fire.
        assert!(buildings.newly_wrecked().is_empty());

        // Space/no-terrain turret update when !alive with looks[1] == None must select state 2 (Unbuilt), not 1 (Destroyed).
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let counts = crate::local::space::Counts { turrets: 1, ..Default::default() };
        let mut hist = crate::local::space::History::new(counts);
        let mut frame = crate::local::space::Frame::reserved(counts);
        frame.tick = 10;
        frame.turrets.push(crate::local::space::Aim {
            building: 20,
            alive: false,
            health: Some(0.0),
            ..Default::default()
        });
        hist.publish(&mut frame);
        receiver.space = Some(hist);
        receiver.clock.shown = 10.0;
        buildings.rows[0].state(0);
        let mut fx = HullEffects::new();
        buildings.frame(&receiver, 1.0 / 60.0, &mut fx);
        assert_eq!(buildings.rows[0].state, 2, "dead turret with no destroyed look must use unbuilt state (2), not hide its pad (1)");
    }
}
