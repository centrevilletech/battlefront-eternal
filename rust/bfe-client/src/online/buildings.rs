//! Placed building looks follow the shared world's published life and supply state.
use super::receiver::Receiver;
use crate::graphics::actors::{Actors, ShipSight};
use crate::render_bridge::Bridge;
use bfe_content_native::BattleContent;
use bfe_pose::rig::hull::HullRig;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_render::{cameras::layout::shader_frame as frame, instances as draw, math};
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
/// The pieces a destructible building (a Space battle's frigate) comes apart in.
struct Pieces {
    effects: ClassFx,
    body: Body,
    // The server has said how the building stands: one already gone when the
    // player joins throws nothing.
    heard: bool,
}
impl Pieces {
    fn new(class: usize, record: &bfe_content::Value, look: &Look, map: &serde_json::Value) -> Option<Self> {
        if !crate::scene::space_scene(map) { return None; }
        let effects = ClassFx::pieces(class, record, look.names.clone())?;
        Some(Self { effects, body: Body::default(), heard: false })
    }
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
    // Only space props addressed by the mission have a script visibility override.
    script_visible: Option<bool>,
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
    pieces: Option<Pieces>,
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

    fn visible_look(&self) -> Option<&Look> {
        if self.script_visible == Some(false) { return None; }
        self.looks[self.draw_look()].as_ref()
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
        if let Some(pieces) = self.pieces.as_mut() { pieces.heard = true; }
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
/// One shared rigid model recipe reused across every asteroid placement with
/// the same geometry. Avoids per-instance HullRig trees and duplicated records.
struct SharedLook {
    rows: Vec<[f64; draw::REC_STRIDE]>,
    moving_locals: Vec<Matrix4>,
    bone_count: usize,
    /// Model-space bounding sphere enclosing every part (`[cx, cy, cz, radius]`).
    sphere: [f64; 4],
}

struct Asteroid {
    id: usize,
    source: usize,
    model: usize,
    motion: Motion,
    state: usize,
    health: f64,
    placement: Matrix4,
}

impl Asteroid {
    fn state(&mut self, state: usize) {
        if state != self.state {
            self.motion.reset();
            self.state = state;
        }
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Building(usize),
    Asteroid(usize),
}

fn has_model_ci(models: Option<&bfe_content::Value>, name: &str) -> bool {
    let Some(models) = models else {
        return false;
    };
    if models.get(name).is_some() {
        return true;
    }
    models
        .as_object()
        .is_some_and(|o| o.entries().any(|(k, _)| k.eq_ignore_ascii_case(name)))
}

fn merge_spheres(parts: impl Iterator<Item = ([f64; 3], f64)>) -> [f64; 4] {
    let mut merged: Option<([f64; 3], f64)> = None;
    for (c2, r2) in parts {
        let r2 = r2.max(0.);
        merged = Some(match merged {
            None => (c2, r2),
            Some((c1, r1)) => {
                let dx = c2[0] - c1[0];
                let dy = c2[1] - c1[1];
                let dz = c2[2] - c1[2];
                let d = (dx * dx + dy * dy + dz * dz).sqrt();
                if d + r2 <= r1 {
                    (c1, r1)
                } else if d + r1 <= r2 {
                    (c2, r2)
                } else {
                    let r = 0.5 * (r1 + d + r2);
                    let t = if d > 0. { (r - r1) / d } else { 0. };
                    ([c1[0] + dx * t, c1[1] + dy * t, c1[2] + dz * t], r)
                }
            }
        });
    }
    match merged {
        Some((c, r)) => [c[0], c[1], c[2], r],
        None => [0.; 4],
    }
}

pub struct Buildings {
    rows: Vec<Building>,
    asteroids: Vec<Asteroid>,
    scripted: std::ops::Range<usize>,
    shared: Vec<SharedLook>,
    by_id: Vec<Option<Slot>>,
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
        Self::from_parts(rows, Vec::new(), Vec::new())
    }

    fn from_parts(rows: Vec<Building>, asteroids: Vec<Asteroid>, shared: Vec<SharedLook>) -> Self {
        let max_id = rows
            .iter()
            .map(|b| b.id)
            .chain(asteroids.iter().map(|a| a.id))
            .max();
        let mut by_id = match max_id {
            Some(max) if max < 65_536 => vec![None; max + 1],
            _ => Vec::new(),
        };
        for (i, b) in rows.iter().enumerate() {
            if let Some(slot) = by_id.get_mut(b.id) {
                *slot = Some(Slot::Building(i));
            }
        }
        for (i, a) in asteroids.iter().enumerate() {
            if let Some(slot) = by_id.get_mut(a.id) {
                *slot = Some(Slot::Asteroid(i));
            }
        }
        Self { rows, asteroids, scripted: 0..0, shared, by_id, epoch: 0., last_shown: 0., wrecked: Vec::new() }
    }

    fn lookup(&self, id: usize) -> Option<Slot> {
        if let Some(slot) = self.by_id.get(id) {
            return *slot;
        }
        if let Some(i) = self.rows.iter().position(|b| b.id == id) {
            return Some(Slot::Building(i));
        }
        self.asteroids.iter().position(|a| a.id == id).map(Slot::Asteroid)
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
        let mut asteroids = Vec::new();
        let mut shared = Vec::new();
        let mut asteroid_models = std::collections::HashMap::<String, usize>::new();
        let mut budget = crate::loading_work::Budget::new();
        let Some(data) = content.content.battle.props.as_ref() else {
            return Ok(Self::from_rows(rows));
        };
        let live = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle);
        let scripted = bfe_sim::wire::world_anim::asteroids::ids(&content.content.battle, live.len())?;
        for (id, source) in live.into_iter().enumerate() {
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
            let script_prop = space_map.is_some() && base == "prop"
                && matches!(desc.get("scriptProp"), Some(bfe_content::Value::Bool(true)));
            if !script_prop && !destructible && !matches!(base, "powerupstation" | "commandpost" | "armedbuilding") {
                continue;
            }
            let is_asteroid = base == "asteroid";
            let has_asteroid_motion = desc.get("asteroidMotion").is_some_and(bfe_content::Value::truthy);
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
            if is_asteroid {
                let Some(model) = desc.get("model").and_then(bfe_content::Value::as_str) else {
                    continue;
                };
                if !has_model_ci(data.get("models"), model) {
                    continue;
                }
                let model_key = model.to_ascii_lowercase();
                let model_idx = if let Some(&existing) = asteroid_models.get(&model_key) {
                    existing
                } else {
                    let admitted = if content.family == bfe_content_native::GameFamily::Swbf2 {
                        let empty_bumps = std::collections::HashMap::new();
                        crate::static_scene::props_swbf2(
                            bridge,
                            content,
                            textures,
                            bfe_content_native::placed::admit_look(content, source, 0)?,
                            cascades,
                            false,
                            &empty_bumps,
                        )?
                    } else {
                        crate::static_scene::props(
                            bridge,
                            content,
                            textures,
                            bfe_content_native::placed::admit_look(content, source, 0)?,
                            cascades,
                            false,
                        )?
                    };
                    let mut inverse = placement;
                    inverse.invert();
                    let moving_locals: Vec<Matrix4> = admitted
                        .records
                        .iter()
                        .map(|row| {
                            let mut original = Matrix4::default();
                            original
                                .elements
                                .copy_from_slice(&row[draw::REC_WORLD..draw::REC_WORLD + 16]);
                            if original.elements == placement.elements {
                                Matrix4::default()
                            } else {
                                let mut local = inverse;
                                local.multiply(&original);
                                local
                            }
                        })
                        .collect();
                    let bone_count = admitted
                        .records
                        .iter()
                        .map(|row| row[draw::REC_BONES] as usize)
                        .max()
                        .unwrap_or(1)
                        .max(1);
                    let sphere = merge_spheres(admitted.records.iter().zip(&moving_locals).map(
                        |(row, local)| {
                            math::sphere_to_world(
                                &local.elements,
                                &[
                                    row[draw::REC_SPHERE],
                                    row[draw::REC_SPHERE + 1],
                                    row[draw::REC_SPHERE + 2],
                                ],
                                row[draw::REC_SPHERE + 3],
                            )
                        },
                    ));
                    let idx = shared.len();
                    shared.push(SharedLook {
                        rows: admitted.records,
                        moving_locals,
                        bone_count,
                        sphere,
                    });
                    asteroid_models.insert(model_key, idx);
                    idx
                };
                let source_settings = desc.get("settings").unwrap_or(&bfe_content::Value::Null);
                asteroids.push(Asteroid {
                    id,
                    source,
                    model: model_idx,
                    motion: Motion::default(),
                    state: 0,
                    health: number(source_settings, "MaxHealth", f64::INFINITY),
                    placement,
                });
                continue;
            }
            let turret =
                desc.get("base").and_then(bfe_content::Value::as_str) == Some("armedbuilding");
            let moving_instance = space_map.and_then(|map| {
                let animated = desc
                    .get("name")
                    .and_then(bfe_content::Value::as_str)
                    .is_some_and(|name| map.world_animations.animates_object(name));
                (animated || has_asteroid_motion).then_some(source)
            });
            let mut looks = [None, None, None];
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
            let pieces = looks[0].as_ref().filter(|_| base == "destructablebuilding")
                .and_then(|look| Pieces::new(class_base + source, desc, look, &content.map));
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
                // PostLoad chooses between paired signs before the first
                // live summary. Do not show both during initial admission.
                script_visible: script_prop.then_some(false),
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
                pieces,
            });
        }
        let mut buildings = Self::from_parts(rows, asteroids, shared);
        buildings.scripted = scripted;
        Ok(buildings)
    }
    pub fn frame(&mut self, receiver: &Receiver, dt: f64, effects: &mut HullEffects) {
        if self.epoch != receiver.epoch || self.last_shown > receiver.clock.shown {
            for b in &mut self.rows {
                if self.epoch != receiver.epoch && b.script_visible.is_some() { b.script_visible = Some(false); }
                b.motion.reset();
                // Another battle or an earlier moment of a replay: it stands again until the server says otherwise.
                if let Some(pieces) = &mut b.pieces { (pieces.body, pieces.heard) = (Body::default(), false); }
            }
            for a in &mut self.asteroids {
                a.motion.reset();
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
            let state = match s.1 {
                "built" => 0,
                "destroyed" => 1,
                _ => 2,
            };
            match self.lookup(s.0) {
                Some(Slot::Building(i)) => {
                    let b = &mut self.rows[i];
                    b.state(state);
                    b.health = s.2.unwrap_or(f64::INFINITY);
                    if let Some(visible) = &mut b.script_visible {
                        let next = s.4 != Some("hidden");
                        if *visible != next { b.motion.reset(); }
                        *visible = next;
                    }
                    b.mode = s.4 == Some("active");
                    b.active = s.5;
                }
                Some(Slot::Asteroid(i)) => {
                    let a = &mut self.asteroids[i];
                    a.state(state);
                    a.health = s.2.unwrap_or(f64::INFINITY);
                }
                None => {}
            }
        }
        for asteroid in &mut self.asteroids {
            if let Some(look) = receiver.asteroid_look(&self.scripted, asteroid.id) {
                asteroid.state(usize::from(look));
            }
        }
        for row in receiver
            .active()
            .filter(|row| row[r::KIND] == k::TURRET as f64)
        {
            if let Some(Slot::Building(i)) = self.lookup(row[r::BUILDING] as usize) {
                let b = &mut self.rows[i];
                if !b.turret {
                    continue;
                }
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
        if let Some((frame, alpha, states)) = receiver.space.as_ref().and_then(|s| s.sample_with_guns(receiver.clock.shown)) {
            for building in &mut self.rows {
                let dead_state = if building.looks[1].is_some() { 1 } else { 2 };
                if let Some(system) = frame.system(building.id) {
                    if building.motion.system_life != system.generation {
                        building.motion.system_life = system.generation;
                        building.motion.reset();
                    }
                    building.state(if system.alive { 0 } else { dead_state });
                    building.health = system.health;
                } else if let Ok(index) = states.binary_search_by_key(&building.id, |t| t.building) {
                    let turret = &states[index];
                    building.state(if turret.alive { 0 } else { dead_state });
                    if let Some(health) = turret.health {
                        building.health = f64::from(health);
                    }
                }
                if let Some(matrix) = building.moving_instance.and_then(|i| frame.placement(i, alpha)) {
                    building.place_moving(Matrix4 { elements: matrix });
                }
            }
            for asteroid in &mut self.asteroids {
                if let Some(system) = frame.system(asteroid.id) {
                    if asteroid.motion.system_life != system.generation {
                        asteroid.motion.system_life = system.generation;
                        asteroid.motion.reset();
                    }
                    asteroid.state(if system.alive { 0 } else { 1 });
                    asteroid.health = system.health;
                }
                if let Some(matrix) = frame.placement(asteroid.source, alpha) {
                    asteroid.placement.elements = matrix;
                }
            }
        }
        for b in &mut self.rows {
            // The effects' name for the building.
            let key = (1 << 48) | b.id as u64;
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
                        key,
                        generation: 0,
                        state: if b.state == 0 { 0 } else if objective.left > 0. { 1 } else { 2 },
                        dying: objective.span - objective.left,
                        health: b.health, thrusting: false, velocity: [0.; 3], water: None,
                        nodes: Some((&look.nodes, 16, 0)),
                    }, dt);
                }
            }
            if let (Some(pieces), Some(look)) = (b.pieces.as_mut().filter(|p| p.heard), b.looks[0].as_mut()) {
                look.refresh();
                effects.hull(&pieces.effects, &mut pieces.body, Frame {
                    key,
                    generation: 0,
                    state: if b.state == 0 { 0 } else { 2 },
                    dying: 0., health: b.health, thrusting: false, velocity: [0.; 3], water: None,
                    nodes: Some((&look.nodes, 16, 0)),
                }, dt);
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
    /// Terrain battles have no Space pose history. Share the ground view's
    /// shown-tick transforms, even for hidden rocks awaiting a new look.
    pub(crate) fn place_ground_asteroids(&mut self, ground: &bfe_sim::battle::ground_anims::GroundAnims) {
        for (id, matrix) in ground.asteroid_poses() {
            if let Some(Slot::Asteroid(index)) = self.lookup(id) {
                self.asteroids[index].placement.elements = *matrix;
            }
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
        let p = match self.lookup(id)? {
            Slot::Building(i) => &self.rows[i].placement.elements,
            Slot::Asteroid(i) => &self.asteroids[i].placement.elements,
        };
        Some([p[12], p[13], p[14]])
    }
    pub fn states(&self) -> impl Iterator<Item=(usize, &'static str, f64, bool, f64)> + '_ {
        self.rows
            .iter()
            .map(|b| (b.id, ["built", "destroyed", "unbuilt"][b.state], b.health, b.mode, b.active))
            .chain(
                self.asteroids
                    .iter()
                    .map(|a| (a.id, ["built", "destroyed", "unbuilt"][a.state], a.health, false, 0.)),
            )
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
            .chain(self.shared.iter().map(|s| s.bone_count))
            .max()
            .unwrap_or(1)
    }
    pub fn has_asteroids(&self) -> bool {
        !self.asteroids.is_empty()
    }
    /// Unculled record budget for ordinary live buildings. Asteroids are
    /// frustum-culled before claiming draw budget so 200 asteroid placements
    /// never starve static ship scenery when called without a camera.
    pub fn record_budget(&self) -> usize {
        self.rows
            .iter()
            .filter_map(Building::visible_look)
            .map(|l| l.rows.len())
            .sum()
    }
    /// Culled record budget including frustum-visible asteroids for the active
    /// view in `bridge`, capped so asteroids cannot starve static ships.
    pub fn visible_record_budget(&self, bridge: &Bridge, available: usize) -> usize {
        self.visible_record_budget_for(&bridge.r.core.input, &bridge.actors, available)
    }

    fn visible_record_budget_for(&self, input: &[f64], actors: &Actors, available: usize) -> usize {
        let base = self.record_budget();
        // Split remaining capacity with static ship scenery under pressure.
        // After the ordinary draws, asteroids can use every unused slot.
        let limit = available.saturating_sub(base) / 2;
        if self.asteroids.is_empty() || limit == 0 {
            return base;
        }
        let sight = actors.ship_sight(input);
        let mut required = 0;
        for (idx, _) in self.visible_asteroids(&sight) {
            required += self.shared[self.asteroids[idx].model].rows.len();
            if required >= limit {
                return base + limit;
            }
        }
        base + required
    }

    fn visible_asteroids<'a>(&'a self, sight: &'a ShipSight) -> impl Iterator<Item = (usize, [f64; 3])> + 'a {
        self.asteroids.iter().enumerate().filter_map(move |(idx, a)| {
            let shared = &self.shared[a.model];
            if a.state != 0 || shared.rows.is_empty() {
                return None;
            }
            let [x, y, z, r] = shared.sphere;
            let (center, radius) = math::sphere_to_world(&a.placement.elements, &[x, y, z], r);
            sight.visible(center, radius).then_some((idx, center))
        })
    }

    pub fn append(&self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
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
            let Some(l) = b.visible_look() else {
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

    /// Append complete asteroid models after the ordinary visible records.
    /// Only hidden shadow casters can still need part of these banks.
    pub fn append_asteroids(
        &self,
        bridge: &mut Bridge,
        records: usize,
        bones: usize,
        reserved: (usize, usize),
    ) -> (usize, usize) {
        self.append_asteroids_into(
            &mut bridge.r.core.input,
            &mut bridge.r.core.bones,
            &bridge.actors,
            records,
            bones,
            reserved,
        )
    }

    fn append_asteroids_into(
        &self,
        input: &mut [f64],
        palette: &mut [f32],
        actors: &Actors,
        mut records: usize,
        mut bones: usize,
        reserved: (usize, usize),
    ) -> (usize, usize) {
        if self.asteroids.is_empty() {
            return (records, bones);
        }
        let record_limit = (input.len().saturating_sub(draw::IN_RECORDS) / draw::REC_STRIDE)
            .min(draw::MAX_RECORDS).saturating_sub(reserved.0);
        let bone_limit = (palette.len() / 16).min(draw::MAX_BONES).saturating_sub(reserved.1);
        if records >= record_limit || bones >= bone_limit {
            return (records, bones);
        }
        let sight = actors.ship_sight(input);
        let eye = &input[frame::EYE..frame::EYE + 3];
        let mut visible = [(0.0f32, 0u32); draw::MAX_RECORDS];
        let mut visible_count = 0usize;
        let mut needed_records = 0usize;
        let mut needed_bones = 0usize;
        for (idx, center) in self.visible_asteroids(&sight).take(visible.len()) {
            let shared = &self.shared[self.asteroids[idx].model];
            let [dx, dy, dz] = std::array::from_fn(|i| center[i] - eye[i]);
            visible[visible_count] = ((dx * dx + dy * dy + dz * dz) as f32, idx as u32);
            visible_count += 1;
            needed_records += shared.rows.len();
            needed_bones += shared.bone_count;
        }
        if records + needed_records > record_limit || bones + needed_bones > bone_limit {
            visible[..visible_count].sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        }
        let identity = Matrix4::default().elements;
        for &(_, idx) in &visible[..visible_count] {
            let a = &self.asteroids[idx as usize];
            let shared = &self.shared[a.model];
            let part_count = shared.rows.len();
            let count = shared.bone_count;
            if records + part_count > record_limit || bones + count > bone_limit {
                continue;
            }
            let bone_f32 = a.placement.elements.map(|v| v as f32);
            for slot in 0..count {
                let dst = (bones + slot) * 16;
                palette[dst..dst + 16].copy_from_slice(&bone_f32);
            }
            let mut placement_inverse = None;
            for (part, (recipe, local)) in shared.rows.iter().zip(&shared.moving_locals).enumerate() {
                let mut row = *recipe;
                let (world_elems, inv_elems) = if local.elements == identity {
                    let inv = *placement_inverse.get_or_insert_with(|| {
                        let mut m = a.placement;
                        m.invert();
                        m.elements
                    });
                    (a.placement.elements, inv)
                } else {
                    let mut world = a.placement;
                    world.multiply(local);
                    let mut inv = world;
                    inv.invert();
                    (world.elements, inv.elements)
                };
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&world_elems);
                row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inv_elems);
                row[draw::REC_MOTION_ID] = BUILDING_MOTION_BASE + a.id as f64;
                row[draw::REC_MOTION_GENERATION] = f64::from(a.motion.generation);
                row[draw::REC_MOTION_PART] = part as f64;
                row[draw::REC_BONE_AT] = bones as f64;
                row[draw::REC_BONES] = count as f64;
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
            }
            bones += count;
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
            script_visible: None,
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
            pieces: None,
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

    fn test_shared_look(geometry: f64, parts: usize, bone_count: usize, radius: f64) -> SharedLook {
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_KIND] = 1.;
        row[draw::REC_GEOMETRY] = geometry;
        row[draw::REC_BONES] = bone_count as f64;
        row[draw::REC_SPHERE + 3] = radius;
        for at in [draw::REC_WORLD, draw::REC_BIND, draw::REC_BIND_INVERSE] {
            row[at..at + 16].copy_from_slice(&Matrix4::default().elements);
        }
        SharedLook {
            rows: vec![row; parts],
            moving_locals: vec![Matrix4::default(); parts],
            bone_count,
            sphere: [0., 0., 0., radius],
        }
    }

    fn translation_matrix(at: [f64; 3]) -> Matrix4 {
        let mut m = Matrix4::default();
        m.elements[12..15].copy_from_slice(&at);
        m
    }

    fn perspective_camera(input: &mut [f64], near: f64, far: f64) {
        let mut proj = Matrix4::default();
        let top = near * (60.0f64.to_radians() * 0.5).tan();
        proj.make_perspective(-top, top, top, -top, near, far, three::CoordinateSystem::WebGL);
        input[frame::PROJECTION..frame::PROJECTION + 16].copy_from_slice(&proj.elements);
        input[frame::VIEW..frame::VIEW + 16].copy_from_slice(&Matrix4::default().elements);
        input[frame::EYE..frame::EYE + 3].copy_from_slice(&[0., 0., 0.]);
    }

    #[test]
    fn asteroids_use_dynamic_pose_respect_destroyed_state_and_emit_no_wreck() {
        let shared = vec![test_shared_look(42., 1, 2, 4.0)];
        let asteroid = Asteroid {
            id: 12,
            source: 88,
            model: 0,
            motion: Motion::default(),
            state: 0,
            health: 100.,
            placement: translation_matrix([0., 0., -50.]),
        };
        let mut scene = Buildings::from_parts(Vec::new(), vec![asteroid], shared);

        let counts = crate::local::space::Counts { props: 1, ..Default::default() };
        let mut history = crate::local::space::History::new(counts);
        let mut frame = crate::local::space::Frame::reserved(counts);
        frame.tick = 10;
        frame.props.push(crate::local::space::Moving {
            instance: 88,
            previous: translation_matrix([0., 0., -50.]).elements,
            current: translation_matrix([4., 8., -50.]).elements,
        });
        history.publish(&mut frame);

        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.space = Some(history);
        receiver.clock.shown = 9.5;
        let mut fx = HullEffects::new();
        assert!(scene.newly_wrecked().is_empty());
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.position(12), Some([2., 4., -50.]));

        let mut input = vec![0.; draw::IN_RECORDS + 8 * draw::REC_STRIDE];
        perspective_camera(&mut input, 0.3, 500.);
        let mut palette = vec![0.0f32; 16 * 16];
        let actors = Actors::default();
        let (recs, bones) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
        assert_eq!((recs, bones), (1, 2));
        let row = &input[draw::IN_RECORDS..draw::IN_RECORDS + draw::REC_STRIDE];
        assert_eq!(row[draw::REC_GEOMETRY], 42.);
        assert_eq!(row[draw::REC_WORLD + 12], 2.);
        assert_eq!(row[draw::REC_WORLD + 13], 4.);
        assert_eq!(row[draw::REC_BIND_INVERSE + 12], -2.);
        assert_eq!(row[draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 12.);
        let gen0 = row[draw::REC_MOTION_GENERATION];
        assert_eq!(palette[12], 2.);
        assert_eq!(palette[16 + 12], 2.);

        // Destroy via standard F3 schema-7 summary: draws nothing and emits no wreck smoke.
        let mut summary = [0.; r::STRIDE];
        summary[r::KIND] = k::SUMMARY as f64;
        summary[r::SCHEMA] = 7.;
        receiver.publications.push(&summary, br#"[12,"destroyed",0,0,null,0,0,0,0,false,false]"#);
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert!(scene.newly_wrecked().is_empty(), "destroyed asteroids must not emit ground wreck effects");
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 0);
        let (recs, bones) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
        assert_eq!((recs, bones), (0, 0), "destroyed asteroid must draw neither intact mesh nor wreck");

        // Rebuild/respawn restores rendering with a new temporal motion generation.
        receiver.publications.clear();
        receiver.publications.push(&summary, br#"[12,"built",100,0,null,0,0,0,0,false,false]"#);
        scene.frame(&receiver, 1. / 60., &mut fx);
        let (recs, _) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
        assert_eq!(recs, 1);
        assert_ne!(input[draw::IN_RECORDS + draw::REC_MOTION_GENERATION], gen0);

        // A generated rock follows its complete compact image in local Space
        // too, independently of a transient building summary or death effect.
        scene.scripted = 12..13;
        receiver.publications.clear();
        receiver.asteroid_looks = Some(bfe_sim::wire::world_anim::asteroids::Looks::capture(12..13, |_| Some(1)).unwrap());
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 0);
        assert!(scene.newly_wrecked().is_empty());
        receiver.asteroid_looks = None;
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 1);
    }

    #[test]
    fn ground_asteroid_without_static_parts_follows_shown_tick_visibility_and_seeks() {
        use bfe_sim::battle::ground_anims::GroundAnims;
        use bfe_sim::space::world_anim::{AnimatedObject, SpaceWorldAnims};
        let base = translation_matrix([-50., 0., -50.]);
        let mut inverse = base;
        inverse.invert();
        let object = AnimatedObject {
            name: "__asteroid_0_0".into(), prop_instance: 88, base_matrix: base.elements,
            base_inverse: inverse.elements, prev_matrix: base.elements, live_matrix: base.elements,
            live_inverse: inverse.elements, bodies: [None; 3],
        };
        let anims = SpaceWorldAnims::build_with_asteroids(
            &Default::default(), vec![object], &[(0, [60., 0., 0., 0., std::f64::consts::FRAC_PI_2, 0.])],
        );
        let ground = GroundAnims::bind(anims, &[7, 88]);
        let mut view = crate::world_anim::GroundAnimView::bind(Box::new(ground), &[], &[]).unwrap();
        let asteroid = Asteroid {
            id: 1, source: 88, model: 0, motion: Motion::default(), state: 0, health: 100., placement: base,
        };
        let mut scene = Buildings::from_parts(Vec::new(), vec![asteroid], vec![test_shared_look(42., 1, 1, 2.)]);
        scene.scripted = 1..2;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut fx = HullEffects::new();
        let mut input = vec![0.; draw::IN_RECORDS + draw::REC_STRIDE];
        perspective_camera(&mut input, 0.3, 500.);
        let mut palette = [0.; 16];
        let actors = Actors::default();
        let mut present = |receiver: &Receiver| {
            view.apply(receiver.world_anim_clocks.as_deref(), receiver.clock.shown, &mut []);
            scene.place_ground_asteroids(&view.ground);
            scene.frame(receiver, 1. / 60., &mut fx);
            let (records, _) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
            (scene.position(1).unwrap(), records, input[draw::IN_RECORDS + draw::REC_WORLD], palette[12])
        };
        // Motion is analytical even with no world group or Space record.
        assert_eq!(present(&receiver).1, 0);
        receiver.clock.shown = 30.5;
        let ((at, records, turn, x), allocations) = bfe_test_alloc::measure_thread(|| present(&receiver));
        assert_eq!((at, records, x, allocations), ([-19.5, 0., -50.], 1, -19.5, 0));
        assert!(turn > 0.6 && turn < 0.8);
        receiver.asteroid_looks = Some(bfe_sim::wire::world_anim::asteroids::Looks::capture(1..2, |_| Some(1)).unwrap());
        receiver.clock.shown = 60.;
        let (at, records, ..) = present(&receiver);
        assert_eq!((at, records), ([10., 0., -50.], 0));
        receiver.asteroid_looks = None;
        let (_, records, turn, x) = present(&receiver);
        assert_eq!((records, x), (1, 10.));
        assert!(turn.abs() < 1e-12);
        receiver.clock.shown = 0.;
        let (at, records, ..) = present(&receiver);
        assert_eq!((at, records), ([-50., 0., -50.], 0));
    }

    #[test]
    fn asteroid_culling_respects_near_and_wgpu_far_ship_projection() {
        let shared = vec![test_shared_look(9., 1, 1, 3.0)];
        let asteroids = vec![
            // Near, in front of camera (-Z)
            Asteroid { id: 1, source: 1, model: 0, motion: Motion::default(), state: 0, health: 50., placement: translation_matrix([0., 0., -80.]) },
            // Far, in front of camera (beyond near far-plane 500, within space far-plane 5000)
            Asteroid { id: 2, source: 2, model: 0, motion: Motion::default(), state: 0, health: 50., placement: translation_matrix([0., 0., -1500.]) },
            // Behind camera (+Z)
            Asteroid { id: 3, source: 3, model: 0, motion: Motion::default(), state: 0, health: 50., placement: translation_matrix([0., 0., 100.]) },
            // Off to the side outside frustum
            Asteroid { id: 4, source: 4, model: 0, motion: Motion::default(), state: 0, health: 50., placement: translation_matrix([900., 0., -100.]) },
        ];
        let scene = Buildings::from_parts(Vec::new(), asteroids, shared);
        let mut input = vec![0.; draw::IN_RECORDS + 16 * draw::REC_STRIDE];
        perspective_camera(&mut input, 0.3, 500.);
        let mut palette = vec![0.0f32; 16 * 16];
        let mut actors = Actors::default();

        // Near-only GL pass: only id=1 is visible.
        assert_eq!(scene.record_budget(), 0, "unculled asteroids must not claim unculled static budget");
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 1);
        let (recs, _) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
        assert_eq!(recs, 1);
        assert_eq!(input[draw::IN_RECORDS + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 1.);

        // GL replaces the projection before selecting and filling the far bank.
        perspective_camera(&mut input, 25., 5000.);
        input[frame::FADE + 1] = 500.;
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 2);
        assert_eq!(scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0)), (2, 2));
        // wgpu uses one bank for both bands.
        perspective_camera(&mut input, 0.3, 500.);
        let (far_near, far_reach) = (25.0f64, 5000.0f64);
        actors.ship_projection = Some([-(far_reach + far_near) / (far_reach - far_near), -2. * far_near * far_reach / (far_reach - far_near)]);
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 2);
        let (recs, _) = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
        assert_eq!(recs, 2);
        let ids = [
            input[draw::IN_RECORDS + draw::REC_MOTION_ID],
            input[draw::IN_RECORDS + draw::REC_STRIDE + draw::REC_MOTION_ID],
        ];
        assert_eq!(ids, [BUILDING_MOTION_BASE + 1., BUILDING_MOTION_BASE + 2.]);

        // One asteroid reaches only the right near lens, the other only
        // the left distant lens. Neither is in the center camera.
        let mut scene = scene;
        scene.asteroids[0].placement.elements[12] = 60.;
        scene.asteroids[1].placement.elements[12] = -1200.;
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 0);
        let mut eyes = [crate::scene::View { values: input[..frame::LEN].try_into().unwrap() }; 2];
        eyes[0].values[frame::PROJECTION + 8] = -0.7;
        eyes[1].values[frame::PROJECTION + 8] = 0.7;
        actors.set_views(Some(&eyes));
        let ((budget, end), allocated) = bfe_test_alloc::measure_thread(|| {
            let budget = scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS);
            let end = scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0));
            (budget, end)
        });
        assert_eq!((budget, end, allocated), (2, (2, 2), 0));
        actors.ship_projection = None;
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 1);
        actors.set_views(None);
        let projection = input[frame::PROJECTION..].first_chunk::<16>().unwrap();
        let mut back = Matrix4::default();
        back.make_rotation_y(std::f64::consts::PI);
        actors.reflected = Some([math::Frustum::from_matrix(&math::mul(projection, &back.elements)); 2]);
        assert_eq!(scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS), 1);
        assert_eq!(scene.append_asteroids_into(&mut input, &mut palette, &actors, 0, 0, (0, 0)), (1, 1));
        assert_eq!(input[draw::IN_RECORDS + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 3.);
    }

    fn test_ship() -> Building {
        let mut ship_row = [0.; draw::REC_STRIDE];
        ship_row[draw::REC_KIND] = 1.;
        ship_row[draw::REC_GEOMETRY] = 77.;
        for at in [draw::REC_WORLD, draw::REC_BIND, draw::REC_BIND_INVERSE] {
            ship_row[at..at + 16].copy_from_slice(&Matrix4::default().elements);
        }
        let mut ship_rig = HullRig::new(&Default::default());
        ship_rig.tree.node_mut(ship_rig.root).matrix_auto_update = false;
        Building {
            turret: false,
            looks: [Some(Look {
                rig: ship_rig,
                bind: vec![],
                inverses: vec![Matrix4::default()],
                skin: vec![0.; 16],
                rows: vec![ship_row; 3],
                moving_locals: vec![Matrix4::default(); 3],
                names: vec![],
                nodes: vec![0.; 16],
                wobble: None,
                rotate: vec![],
                spin: vec![],
                stale: false,
            }), None, None],
            ..test_turret(0, 0, [0., 0., -200.])
        }
    }

    #[test]
    fn a_destructible_building_only_starts_ship_pieces_in_space() {
        let record = bfe_content::json::parse(r#"{"fx":{"chunks":[{"ChunkGeometryName":"panel"}]}}"#).unwrap();
        let ship = test_ship();
        let look = ship.looks[0].as_ref().unwrap();
        let pieces = |end| Pieces::new(1, &record, look, &serde_json::json!({"distance":{"nearScene":[0,0,0,end]}}));
        assert!(pieces(1600).is_some());
        assert!(pieces(400).is_none(), "a ground building keeps its usual destruction effects");
    }

    #[test]
    fn a_destroyed_frigate_throws_its_pieces_once_from_where_it_was_drawn() {
        let record = bfe_content::json::parse(r#"{"fx":{"chunks":[{"ChunkGeometryName":"bow"},{"ChunkGeometryName":"stern"}]}}"#).unwrap();
        let frigate = |record| {
            let mut ship = Building { moving_instance: Some(7), pieces: ClassFx::pieces(31, record, vec![String::new()])
                .map(|effects| Pieces { effects, body: Body::default(), heard: false }), ..test_ship() };
            ship.looks[0].as_mut().unwrap().stale = true;
            Buildings::from_rows(vec![ship])
        };
        assert!(frigate(&bfe_content::Value::Null).rows[0].pieces.is_none(), "a class without pieces");
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut fx = HullEffects::new();
        // What the player is shown: whether the ship stands, and where it has moved to.
        let counts = crate::local::space::Counts { buildings: 1, props: 1, ..Default::default() };
        let mut show = |scene: &mut Buildings, tick: u32, alive: Option<bool>, x: f64| {
            let mut history = crate::local::space::History::new(counts);
            let mut frame = crate::local::space::Frame::reserved(counts);
            frame.tick = tick;
            frame.systems.extend(alive.map(|alive| crate::local::space::System {
                building: 0, generation: 0, team: 1, alive, health: 1., max_health: 1., shield: 0., max_shield: 0.,
            }));
            let at = translation_matrix([x, 0., 0.]).elements;
            frame.props.push(crate::local::space::Moving { instance: 7, previous: at, current: at });
            history.publish(&mut frame);
            receiver.space = Some(history);
            receiver.clock.shown = f64::from(tick);
            scene.frame(&receiver, 1. / 60., &mut fx);
            std::mem::take(&mut fx.wrecks)
        };
        let mut scene = frigate(&record);
        assert!(show(&mut scene, 10, Some(true), 100.).is_empty());
        let wrecks = show(&mut scene, 11, Some(false), 140.);
        assert_eq!(wrecks.len(), 1, "its pieces fly as it goes");
        assert_eq!((wrecks[0].class, wrecks[0].matrix("").elements[12], wrecks[0].velocity), (31, 140., [0.; 3]));
        assert!(show(&mut scene, 12, Some(false), 140.).is_empty(), "once");
        // A repaired one can go again; one gone before the player joined, or before a replay's earlier moment, does not.
        assert!(show(&mut scene, 13, Some(true), 140.).is_empty());
        assert_eq!(show(&mut scene, 14, Some(false), 140.).len(), 1);
        // The late joiner's ship is drawn whole until he first hears of it.
        let mut late = frigate(&record);
        assert!(show(&mut late, 15, None, 140.).is_empty());
        assert!(show(&mut late, 16, Some(false), 140.).is_empty(), "a late joiner");
        assert!(show(&mut scene, 13, Some(true), 140.).is_empty());
        assert!(show(&mut scene, 12, Some(false), 140.).is_empty(), "back in a replay");
    }

    #[test]
    fn hide_and_restore_script_sign_without_destroying_it_or_its_neighbour() {
        let sign = Building { script_visible: Some(false), ..test_ship() };
        let fixed = Building { id: 1, ..test_ship() };
        let mut scene = Buildings::from_rows(vec![sign, fixed]);
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut fx = HullEffects::new();
        let mut summary = [0.; r::STRIDE];
        summary[r::KIND] = k::SUMMARY as f64;
        summary[r::SCHEMA] = 7.;
        assert_eq!(scene.record_budget(), 3);
        receiver.publications.push(&summary, br#"[0,"built",100,0,null,0,0,0,0,false,false]"#);
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.record_budget(), 6);
        receiver.publications.clear();
        receiver.publications.push(&summary, br#"[0,"built",100,0,"hidden",0,0,0,0,false,false]"#);
        receiver.publications.push(&summary, br#"[1,"built",100,0,"hidden",0,0,0,0,false,false]"#);
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.record_budget(), 3);
        assert_eq!(scene.rows[0].state, 0);
        assert_eq!(scene.rows[0].health, 100.);
        assert!(scene.rows[0].visible_look().is_none());
        assert!(scene.rows[1].visible_look().is_some());
        receiver.publications.clear();
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.record_budget(), 3);
        receiver.publications.push(&summary, br#"[0,"built",100,0,null,0,0,0,0,false,false]"#);
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.record_budget(), 6);
        assert!(scene.newly_wrecked().is_empty());
        receiver.publications.clear();
        receiver.epoch += 1.;
        scene.frame(&receiver, 1. / 60., &mut fx);
        assert_eq!(scene.record_budget(), 3, "rejoin waits for the new sign choice");
    }

    #[test]
    fn two_hundred_asteroids_share_templates_protect_ships_and_allocate_zero_per_frame() {
        let ship = test_ship();

        // Two shared asteroid models (1-part and 2-part) across 200 asteroid placements.
        let shared = vec![
            test_shared_look(101., 1, 2, 5.0),
            test_shared_look(102., 2, 2, 6.0),
        ];
        let mut asteroids = Vec::with_capacity(200);
        let counts = crate::local::space::Counts { props: 200, ..Default::default() };
        let mut history = crate::local::space::History::new(counts);
        let mut frame = crate::local::space::Frame::reserved(counts);
        frame.tick = 20;
        for i in 0..200usize {
            let z = -(30.0 + (i as f64) * 2.0);
            let prev = translation_matrix([0., 0., z]);
            let cur = translation_matrix([0., 0., z - 1.0]);
            frame.props.push(crate::local::space::Moving {
                instance: 100 + i,
                previous: prev.elements,
                current: cur.elements,
            });
            asteroids.push(Asteroid {
                id: 1 + i,
                source: 100 + i,
                model: i % 2,
                motion: Motion::default(),
                state: 0,
                health: 80.,
                placement: prev,
            });
        }
        history.publish(&mut frame);

        let mut scene = Buildings::from_parts(vec![ship], asteroids, shared);
        assert_eq!(scene.record_budget(), 3, "only the 3 ordinary ship parts claim unculled budget");
        assert_eq!(scene.max_bones(), 2);

        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.space = Some(history);
        receiver.clock.shown = 19.5;
        let mut fx = HullEffects::new();

        let mut input = vec![0.; draw::INPUT_LEN];
        perspective_camera(&mut input, 0.3, 1000.);
        let mut palette = vec![0.0f32; draw::BONES_LEN];
        let mut overflow = draw::InstanceOverflow::default();

        let actors = Actors::default();
        // A full GL bank must fit the 721 static parts, three live ship
        // parts and all 300 parts of the visible field without truncation.
        scene.frame(&receiver, 1. / 60., &mut fx);
        let ((budget, end), allocations) = bfe_test_alloc::measure_thread(|| {
            scene.frame(&receiver, 1. / 60., &mut fx);
            let budget = scene.visible_record_budget_for(&input, &actors, draw::MAX_RECORDS);
            let prefix = draw::MAX_RECORDS.saturating_sub(budget);
            let (records, bones) = scene.append_into(&mut input, &mut palette, &mut overflow, prefix, 0);
            (budget, scene.append_asteroids_into(&mut input, &mut palette, &actors, records, bones, (0, 0)))
        });
        assert_eq!(budget, 303);
        assert_eq!(end, (draw::MAX_RECORDS, 403));
        let last = draw::IN_RECORDS + (draw::MAX_RECORDS - 1) * draw::REC_STRIDE;
        assert_eq!(input[last + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 200.);
        assert_eq!(input[last + draw::REC_MOTION_PART], 1.);
        assert_eq!(allocations, 0, "200 moving asteroids must allocate 0 bytes per frame");

        // Other live actors and a hidden caster leave 23 slots. The ship
        // keeps three and static scenery and the field each get ten.
        // Submit the farthest first to require distance-based selection.
        scene.asteroids.reverse();
        let budget = scene.visible_record_budget_for(&input, &actors, 23);
        assert_eq!(budget, 13);
        let prefix = draw::MAX_RECORDS - 1 - budget;
        let (end, allocations) = bfe_test_alloc::measure_thread(|| {
            let (records, bones) = scene.append_into(&mut input, &mut palette, &mut overflow, prefix, 0);
            scene.append_asteroids_into(&mut input, &mut palette, &actors, records, bones, (1, 1))
        });
        assert_eq!(allocations, 0);
        assert_eq!(overflow.frame_drops, 0, "budgeted asteroid culling must not spam overflow drops");
        assert_eq!(end, (draw::MAX_RECORDS - 1, 17));
        assert_eq!(input[last + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 200.);
        // First 3 emitted records belong to the ordinary capital ship (id=0), never overtaken by asteroids.
        for k in 0..3 {
            let at = draw::IN_RECORDS + (prefix + k) * draw::REC_STRIDE;
            assert_eq!(input[at + draw::REC_MOTION_ID], BUILDING_MOTION_BASE);
            assert_eq!(input[at + draw::REC_GEOMETRY], 77.);
        }
        // First asteroid after the ship must be the nearest one (id=1, at z=-30.5).
        let first_ast = draw::IN_RECORDS + (prefix + 3) * draw::REC_STRIDE;
        assert_eq!(input[first_ast + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 1.);
        assert_eq!(input[first_ast + draw::REC_WORLD + 14], -30.5);
        // The two nearest single-part rocks fit. Skip the two-part
        // model between them instead of cutting it in half.
        let end = scene.append_asteroids_into(
            &mut input, &mut palette, &actors, draw::MAX_RECORDS - 2, 0, (0, 0),
        );
        assert_eq!(end, (draw::MAX_RECORDS, 4));
        assert_eq!(input[last + draw::REC_MOTION_ID], BUILDING_MOTION_BASE + 3.);
        // Bone space can run out before records. A hidden two-bone
        // caster must still fit after the final whole asteroid.
        let end = scene.append_asteroids_into(
            &mut input, &mut palette, &actors, 0, draw::MAX_BONES - 4, (1, 2),
        );
        assert_eq!(end, (1, draw::MAX_BONES - 2));
    }

    #[test]
    fn live_ship_parts_cannot_crowd_out_the_players_own_soldier_when_soldiers_write_first() {
        use crate::characters::{emit_into, motion_id, slot_order};
        // The scene's near-bank write order (Scene::draw_selected and the
        // modern and water-mirror banks): every soldier, the player's own
        // first, then the live ship parts. Drive the real writers in that
        // order over a bank with room for the soldiers and only two ship
        // parts, then in the old order as the control.
        let ships = Buildings::from_rows(vec![test_ship(), test_ship(), test_ship(), test_ship()]);
        assert_eq!(ships.record_budget(), 12);
        let own = (7, 1);
        let other = (8, 1);
        let parts = [3usize, 4]; // slot 0 is another soldier, slot 1 the player's own
        let ids = [other, own];
        let prefix = draw::MAX_RECORDS - 9; // soldiers take 7, leaving 2 for ships
        let mut template = [0.; draw::REC_STRIDE];
        template[draw::REC_GEOMETRY] = 55.;
        let world = Matrix4::default();
        let write_soldiers = |input: &mut [f64], overflow: &mut draw::InstanceOverflow, records: &mut usize| {
            for slot in slot_order(Some(1), ids.len()) {
                for part in 0..parts[slot] {
                    emit_into(input, overflow, records, &template, &world, None, (ids[slot], part));
                }
            }
        };
        let own_records = |input: &[f64]| {
            (0..draw::MAX_RECORDS)
                .filter(|&rec| {
                    input[draw::IN_RECORDS + rec * draw::REC_STRIDE + draw::REC_MOTION_ID]
                        == motion_id(own.0)
                })
                .collect::<Vec<_>>()
        };

        // Scene order: soldiers first. Every record of the own soldier is
        // in the bank, in part order, and only ship parts are counted out.
        let mut input = vec![0.; draw::INPUT_LEN];
        let mut palette = vec![0.0f32; draw::BONES_LEN];
        let mut overflow = draw::InstanceOverflow::default();
        let mut records = prefix;
        write_soldiers(&mut input, &mut overflow, &mut records);
        records = ships.append_into(&mut input, &mut palette, &mut overflow, records, 0).0;
        assert_eq!(records, draw::MAX_RECORDS);
        let found = own_records(&input);
        assert_eq!(found.len(), parts[1], "every part of the player's own soldier");
        for (part, &rec) in found.iter().enumerate() {
            let at = draw::IN_RECORDS + rec * draw::REC_STRIDE;
            assert_eq!(input[at + draw::REC_MOTION_PART], part as f64);
            assert_eq!(input[at + draw::REC_GEOMETRY], 55.);
        }
        assert_eq!(overflow.dropped_records, 10, "only the ten ship parts that no longer fit");

        // Control, the old order with ships first: the same bank leaves
        // the player's own soldier nothing at all.
        let mut input = vec![0.; draw::INPUT_LEN];
        let mut palette = vec![0.0f32; draw::BONES_LEN];
        let mut overflow = draw::InstanceOverflow::default();
        let mut records = ships.append_into(&mut input, &mut palette, &mut overflow, prefix, 0).0;
        write_soldiers(&mut input, &mut overflow, &mut records);
        assert_eq!(records, draw::MAX_RECORDS);
        assert!(own_records(&input).is_empty(), "ships first crowds the own soldier out entirely");
        assert_eq!(overflow.dropped_records, 3 + 7, "three ship parts and then every soldier part");
    }
}
