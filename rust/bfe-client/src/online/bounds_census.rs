//! Sample poses and camera angles for guns, vehicles, ships, doors, animated scenery and buildings in both games.
//! This ignored test reads prepared content.
use super::hulls::{integers, rig_records};
use bfe_content::{vehicle_swbf2::placed_barrels, Value};
use bfe_content_native::{
    loader::{authored_json, Loader},
    placed::{admit_attached_look, admit_look, admit_turrets, Part, PosedBounds},
    BattleContent,
};
use bfe_family::GameFamily;
use bfe_pose::rig::{content::hull_records, hull::HullRig};
use bfe_render::math::{mul, sphere_to_world, Frustum};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use three::{CoordinateSystem, Matrix4, NodeId, Quaternion, Vector3};

const POSES: usize = 120;
const DEG: f64 = std::f64::consts::PI / 180.;

/// What moves a rig: joints that turn over their whole range, barrels that kick, and its clips.
#[derive(Default)]
struct Movers {
    turns: Vec<(NodeId, Vector3, [f64; 2])>,
    kicks: Vec<(NodeId, f64)>,
    clips: Vec<bfe_pose::Clip>,
}
const UP: Vector3 = Vector3 { x: 0., y: 1., z: 0. };
const RIGHT: Vector3 = Vector3 { x: 1., y: 0., z: 0. };
const AROUND: [f64; 2] = [-180. * DEG, 180. * DEG];

struct Rig {
    hull: HullRig,
    bones: Vec<NodeId>,
    inverses: Vec<Matrix4>,
    moves: Movers,
    root: usize,
    pose: bfe_pose::Pose,
}

impl Rig {
    fn new(model: &Value, placed: [f64; 16], moves: impl FnOnce(&HullRig) -> Movers) -> Self {
        let desc = hull_records(&Value::Null, model, &[], Vec::new(), true);
        let mut hull = HullRig::try_new(&desc).unwrap();
        let bones: Vec<_> = hull.bones.iter().copied().chain([hull.static_bone]).collect();
        let inverses = bones.iter().map(|&id| {
            let mut m = hull.tree.node(id).matrix_world;
            m.invert();
            m
        }).collect();
        let node = hull.tree.node_mut(hull.root);
        node.matrix_auto_update = false;
        node.matrix.elements = placed;
        let root = desc.bones.iter()
            .position(|b| matches!(b.name.to_ascii_lowercase().as_str(), "dummyroot" | "dummy_root")).unwrap_or(0);
        let pose = bfe_pose::Pose::new(hull.bones.len(), root as i32);
        let moves = moves(&hull);
        Self { hull, bones, inverses, moves, root, pose }
    }

    /// Pose `n` of `POSES`: twelve turns by five heights, at rest and at full kick.
    fn pose(&mut self, n: usize) -> Vec<f32> {
        let (hull, moves) = (&mut self.hull, &self.moves);
        let clip = moves.clips.get(n % moves.clips.len().max(1));
        if let Some(clip) = clip {
            hull.pose_flight(&mut self.pose, clip, (n % 8) as f64 / 7., self.root);
        } else {
            for (i, &id) in hull.bones.iter().enumerate() {
                let node = hull.tree.node_mut(id);
                node.copy_quaternion(&hull.bind_q[i]);
                node.position = hull.bind_p[i];
            }
        }
        for &(id, axis, [lo, hi]) in &moves.turns {
            let part = if axis.y != 0. { (n % 12) as f64 / 11. } else { (n / 12 % 5) as f64 / 4. };
            let mut by = Quaternion::default();
            by.set_from_axis_angle(&axis, lo + (hi - lo) * part);
            let node = hull.tree.node_mut(id);
            let mut turn = node.quaternion;
            turn.multiply(&by);
            node.copy_quaternion(&turn);
        }
        if n >= POSES / 2 {
            for &(id, recoil) in &moves.kicks {
                let node = hull.tree.node_mut(id);
                let mut back = Vector3::new(0., 0., -recoil);
                back.apply_quaternion(&node.quaternion);
                node.position.add(&back);
            }
        }
        self.skin()
    }

    fn skin(&mut self) -> Vec<f32> {
        let hull = &mut self.hull;
        hull.tree.update_matrix_world(hull.root, true);
        self.bones.iter().zip(&self.inverses).flat_map(|(&id, inverse)| {
            let mut m = Matrix4::default();
            m.multiply_matrices(&hull.tree.node(id).matrix_world, inverse);
            m.elements.map(|v| v as f32)
        }).collect()
    }

    /// The pose of clip `clip` at `time` seconds, its root bone moving as scenery's does.
    /// `keep` leaves a bone the clip does not move where the last pose had it.
    fn play(&mut self, clip: usize, time: f64, keep: bool) -> Vec<f32> {
        self.pose.clear();
        self.pose.add(&self.moves.clips[clip], time, 1., false);
        self.pose.apply_out();
        for (i, &id) in self.hull.bones.iter().enumerate() {
            let node = self.hull.tree.node_mut(id);
            if self.pose.w[i] > 1e-6 {
                let q = &self.pose.out[7 * i..];
                node.set_quaternion(q[0], q[1], q[2], q[3]);
                node.position.set(q[4], q[5], q[6]);
            } else if !keep {
                node.copy_quaternion(&self.hull.bind_q[i]);
                node.position = self.hull.bind_p[i];
            }
        }
        self.skin()
    }
}

/// One part in all its poses: the farthest any drawn vertex is outside the bounds, the views in
/// which the bounds are out of the picture though some of it is in, and the views that draw it.
#[derive(Clone, Copy, Default)]
struct Found {
    outside: f64,
    lost: usize,
    drawn: usize,
}
#[derive(Default)]
struct Row {
    seen: usize,
    before: Found,
    now: Found,
    /// The view that lost most of the part: vertices in the picture, the pose and `BFE_BENCH`'s eye.
    worst: (usize, usize, String),
}
struct View {
    frustum: Frustum,
    eye: Vector3,
    yaw: f64,
}

fn views(origin: [f64; 3], reach: f64) -> Vec<View> {
    let mut projection = Matrix4::default();
    projection.make_perspective(-0.18, 0.18, 0.1, -0.1, 0.1, 5000., CoordinateSystem::WebGL);
    (0..168).map(|n| {
        // A standing player's eye, looking level at it or to either side: 1 to 12 m from a gun,
        // farther from a ship.
        let (turn, side) = (f64::from(n / 21) * 0.785, [0., 0.7, -0.7][n as usize / 7 % 3]);
        let distance = [1., 2., 3., 4., 6., 8., 12.][n as usize % 7] * (reach / 6.).max(1.);
        let eye = Vector3::new(origin[0] + turn.sin() * distance, origin[1] + 1.7, origin[2] + turn.cos() * distance);
        let (mut view, mut look) = (Matrix4::default(), Quaternion::default());
        look.set_from_axis_angle(&UP, turn + side);
        view.compose(&eye, &look, &Vector3::new(1., 1., 1.));
        let frustum = Frustum::from_matrix(&mul(&projection.elements, &view.invert().elements));
        View { frustum, eye, yaw: (turn + side) / DEG + 180. }
    }).collect()
}

fn drawn(part: &Part, skin: &[f32]) -> Vec<[f64; 3]> {
    part.positions.as_chunks::<3>().0.iter().enumerate().map(|(v, at)| {
        let mut sum = [0.; 3];
        for k in 0..4 {
            let weight = f64::from(part.weights[v * 4 + k]);
            if weight == 0. { continue; }
            let m = &skin[usize::from(part.joints[v * 4 + k]) * 16..][..16];
            for (i, sum) in sum.iter_mut().enumerate() {
                let p = (0..3).map(|c| f64::from(m[c * 4 + i]) * f64::from(at[c])).sum::<f64>() + f64::from(m[12 + i]);
                *sum += p * weight;
            }
        }
        sum
    }).collect()
}

impl Row {
    fn pose(&mut self, n: usize, vertices: &[[f64; 3]], views: &[View], before: ([f64; 3], f64), now: ([f64; 3], f64)) {
        for (old, found, (center, radius)) in [(true, &mut self.before, before), (false, &mut self.now, now)] {
            let far = |p: &[f64; 3]| (0..3).map(|k| (p[k] - center[k]).powi(2)).sum::<f64>().sqrt();
            found.outside = vertices.iter().map(|p| far(p) - radius).fold(found.outside, f64::max);
            for view in views {
                if view.frustum.sphere(&center, radius) {
                    found.drawn += 1;
                    continue;
                }
                let seen = vertices.iter().filter(|p| view.frustum.sphere(p, 0.)).count();
                found.lost += usize::from(seen > 0);
                if old && seen > self.worst.0 {
                    let View { eye, yaw, .. } = view;
                    self.worst = (seen, n, format!("eye={:.2},{:.2},{:.2},{yaw:.0},0,90", eye.x, eye.y, eye.z));
                }
            }
        }
    }
}

/// Read the sphere back as the renderers do, including the part's attachment transform.
fn placed_sphere(bounds: &PosedBounds, skin: &[f32], world: &[f64; 16]) -> ([f64; 3], f64) {
    use bfe_render::instances as draw;
    let mut inverse = Matrix4 { elements: *world };
    let mut row = [0.; draw::REC_STRIDE];
    row[draw::REC_WORLD..][..16].copy_from_slice(world);
    row[draw::REC_BIND_INVERSE..][..16].copy_from_slice(&inverse.invert().elements);
    row[draw::REC_SPHERE + 3] = -1.;
    bounds.place(skin, &mut row);
    let sphere = &row[draw::REC_SPHERE..];
    assert!(sphere[3] >= 0.);
    sphere_to_world(world, sphere[..3].try_into().unwrap(), sphere[3])
}

type Rows = BTreeMap<(&'static str, String), Row>;

fn measure(rows: &mut Rows, kind: &'static str, name: &str, parts: &[Part], rig: &mut Rig) {
    let hangs: Vec<_> = parts.iter().map(|p| {
        p.attachment.as_ref().and_then(|n| rig.hull.by_name.get(n)).map_or(rig.hull.root, |i| rig.hull.bones[i])
    }).collect();
    let names: Vec<_> = parts.iter().map(|p| {
        (kind, format!("{name} {} {}", p.attachment.as_deref().unwrap_or("-"), p.source))
    }).collect();
    let fresh: Vec<_> = names.iter().map(|name| {
        let row = rows.entry(name.clone()).or_default();
        row.seen += 1;
        row.seen == 1
    }).collect();
    if !fresh.contains(&true) { return; }
    let culled: Vec<_> = parts.iter().map(PosedBounds::new).collect();
    let origin = rig.hull.tree.node(rig.hull.root).matrix.elements;
    let reach = parts.iter().map(|p| p.radius).fold(0., f64::max);
    let views = views([origin[12], origin[13], origin[14]], reach);
    for n in 0..POSES {
        let skin = rig.pose(n);
        for (i, part) in parts.iter().enumerate().filter(|(i, _)| fresh[*i]) {
            let hang = rig.hull.tree.node(hangs[i]).matrix_world.elements;
            let before = sphere_to_world(&hang, &part.center, part.radius);
            rows.get_mut(&names[i]).unwrap().pose(n, &drawn(part, &skin), &views, before, placed_sphere(&culled[i], &skin, &hang));
        }
    }
}

fn degrees(settings: Option<&Value>, keys: &[&str], default: f64) -> [f64; 2] {
    // Both signs of the widest limit, so either sign convention is covered.
    let widest = keys.iter().filter_map(|k| bfe_content::odf::pair(settings?.get(k)))
        .flatten().map(f64::abs).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))));
    let widest = widest.unwrap_or(default).min(180.) * DEG;
    [-widest, widest]
}

fn placed_guns(content: &BattleContent, rows: &mut Rows) {
    let placed = admit_turrets(content).unwrap();
    let props = content.content.battle.props.as_ref();
    let instances = props.and_then(|p| p.get("instances")).and_then(Value::as_array).unwrap_or(&[]);
    let models = props.and_then(|p| p.get("models"));
    let mut by_instance: BTreeMap<usize, Vec<Part>> = BTreeMap::new();
    for part in placed.parts {
        by_instance.entry(part.instance).or_default().push(part);
    }
    for (instance, parts) in by_instance {
        let desc = &instances[instance];
        let settings = desc.get("settings");
        let text = |key: &str| settings.and_then(|s| s.get(key)).and_then(Value::as_str).unwrap_or("");
        let matrix = desc.get("matrix").and_then(Value::as_array).unwrap();
        let class = desc.get("class").and_then(Value::as_str).unwrap_or("");
        let model = models.and_then(|m| m.get(&parts[0].model)).unwrap();
        let mut rig = Rig::new(model, std::array::from_fn(|i| matrix[i].as_f64().unwrap()), |hull| {
            let bone = |name: &str| hull.by_name.get(&name.to_lowercase()).map(|i| hull.bones[i]);
            let mut moves = Movers::default();
            let (drum, gun) = (bone(text("TurretNodeName")), bone(text("AimerNodeName")));
            if let Some(drum) = drum { moves.turns.push((drum, UP, AROUND)); }
            if let Some(gun) = gun {
                let yaw = if drum.is_some() { degrees(settings, &["AimerYawLimits"], 30.) } else { AROUND };
                moves.turns.push((gun, UP, yaw));
            }
            let factor = bfe_content::odf::num(settings.and_then(|s| s.get("PitchTurnFactor")), 1.);
            if let Some(drum) = drum.filter(|_| factor != 0.) {
                moves.turns.push((drum, RIGHT, degrees(settings, &["PitchLimits"], 45.).map(|v| v * factor)));
            }
            if let Some(gun) = gun {
                moves.turns.push((gun, RIGHT, degrees(settings, &["AimerPitchLimits"], 45.)));
            }
            let classes = content.content.battle.map_data.get("classes");
            let class = classes.and_then(|c| c.get(class).or_else(|| c.get(&class.to_ascii_lowercase())));
            let properties = bfe_content::map::read_property_pairs(class.and_then(|c| c.get("properties")));
            for (_, weapon) in properties.iter().filter(|(k, _)| k == "WeaponName") {
                let barrels = placed_barrels(&properties, weapon);
                // A length alone is to kick a quarter of itself.
                let lengths = barrels.lengths.iter().map(|(n, l)| (n, l * 0.25));
                for (name, recoil) in barrels.kicks.iter().map(|k| (&k.node, k.recoil)).chain(lengths) {
                    let Some(id) = bone(name).filter(|id| Some(*id) != gun) else { continue };
                    if !moves.kicks.iter().any(|(k, _)| *k == id) { moves.kicks.push((id, recoil)); }
                }
            }
            moves
        });
        let name = parts[0].geometry_key.rsplit_once('/').unwrap().0.to_string();
        measure(rows, "placed guns", &name, &parts, &mut rig);
    }
}

fn part_of(b: &serde_json::Value, model: &str, bones: usize) -> Part {
    fn read<T: serde::de::DeserializeOwned>(v: &serde_json::Value) -> T { serde_json::from_value(v.clone()).unwrap() }
    Part {
        instance: 0, attachment: None, model: model.into(), source: read(&b["part"]), geometry_key: String::new(),
        colours: None, matrix: Matrix4::default().elements, positions: read(&b["positions"]), normals: Vec::new(),
        uv: Vec::new(), index: Vec::new(), joints: read(&b["joints"]), weights: read(&b["weights"]), bones: vec![0.; bones * 16],
        bind_inverse: Matrix4::default().elements, center: read(&b["center"]), radius: read(&b["radius"]),
    }
}

fn packed(parts: &[bfe_content::models::Part]) -> Vec<serde_json::Value> {
    parts.iter().map(|p| {
        let mut v = authored_json(&p.record);
        v["data"] = json!(p.data);
        v["index"] = json!(p.index);
        integers(v)
    }).collect()
}

fn vehicles(content: &BattleContent, rows: &mut Rows, done: &mut BTreeSet<String>) {
    let defs = content.defs().unwrap();
    for class in &defs.vehicles {
        let (Some(_), Some(template)) = (class.registry_id, class.template) else { continue };
        let name = defs.names.text(class.name).to_string();
        let t = &content.content.vehicle_templates[template];
        if !done.insert(format!("{name} {}", t.name)) { continue; }
        let records = rig_records(t, class, authored_json(&class.record)).unwrap();
        let (model, batches) = super::hulls::hull_batches(t, &content.craft_rigs).unwrap();
        let parts: Vec<_> = batches.iter().map(|b| part_of(b, &model, bfe_content::derived::rig_bones(&t.rig).len() + 1)).collect();
        let mut rig = Rig::new(&t.rig, Matrix4::default().elements, |hull| {
            let mut moves = Movers::default();
            // The records number the root first.
            let bone = |v: &serde_json::Value| v.as_i64().and_then(|i| usize::try_from(i - 1).ok()).and_then(|i| hull.bones.get(i).copied());
            let range = |v: &serde_json::Value| -> Option<[f64; 2]> { serde_json::from_value(v.clone()).ok() };
            for seat in records["seats"].as_array().unwrap() {
                let turret = bone(&seat["view"]["turret"]);
                let factors = ["yawFactor", "pitchFactor"].map(|k| seat["view"][k].as_f64().unwrap_or(1.));
                if let Some(id) = turret {
                    if factors[0] != 0. { moves.turns.push((id, UP, AROUND)); }
                    if factors[1] != 0. { moves.turns.push((id, RIGHT, [-45. * DEG, 45. * DEG])); }
                }
                for weapon in seat["weapons"].as_array().unwrap() {
                    for a in weapon["aimers"].as_array().unwrap() {
                        let Some(id) = bone(&a["bone"]) else { continue };
                        if moves.turns.iter().any(|(t, axis, _)| *t == id && axis.x != 0.) { continue; }
                        moves.turns.push((id, UP, range(&a["yawLimits"]).filter(|[a, b]| a <= b).unwrap_or(AROUND)));
                        // A fixed gun follows its seat's pitch.
                        let pitch = range(&a["pitchLimits"]).filter(|p| *p != [0.; 2]).unwrap_or([-30. * DEG, 30. * DEG]);
                        let most = pitch[0].abs().max(pitch[1].abs());
                        moves.turns.push((id, RIGHT, [-most, most]));
                    }
                    for m in weapon["muzzles"].as_array().unwrap() {
                        let (Some(id), Some(recoil)) = (bone(&m["barrel"]), m["recoil"].as_f64()) else { continue };
                        if recoil != 0. && !moves.kicks.iter().any(|(k, _)| *k == id) { moves.kicks.push((id, recoil)); }
                    }
                }
            }
            if let Some(clips) = t.clips_of(&class.record) {
                moves.clips = ["idle", "walk_leftfoot_rightfoot", "walk_rightfoot_leftfoot", "leftfoot_up", "rightfoot_up", "death01", "takeoff"]
                    .iter().filter_map(|n| clips.get(n)).map(bfe_pose::rig::content::clip).collect();
            }
            moves
        });
        measure(rows, "vehicles", &name, &parts, &mut rig);
    }
}

fn craft(content: &BattleContent, rows: &mut Rows, done: &mut BTreeSet<String>) {
    let pack = content.content.battle.swbf2.as_ref().and_then(|s| s.map_admission.vehicle_pack.as_ref());
    for found in &content.craft_rigs {
        let Some(class) = pack.and_then(|p| p.class(&found.class)) else { continue };
        if found.parts.is_empty() || !done.insert(format!("craft {}", found.class)) { continue; }
        let recipe = integers(json!({"rig":{"bones":authored_json(&found.bones)},"parts":packed(&found.parts),"separate":[]}));
        let materials: Vec<_> = (0..found.parts.len()).collect();
        let batches = bfe_pose::rig::construction::batches_with_materials(&serde_json::to_vec(&recipe).unwrap(), &materials).unwrap();
        let batches: Vec<serde_json::Value> = serde_json::from_slice(&batches).unwrap();
        let parts: Vec<_> = batches.iter().map(|b| part_of(b, &found.model, found.bones.as_array().map_or(0, |b| b.len()) + 1)).collect();
        let bones = Value::Object(std::rc::Rc::new(bfe_content::value::Object::from_written(vec![("bones".into(), found.bones.clone())])));
        let mut rig = Rig::new(&bones, Matrix4::default().elements, |hull| {
            let mut moves = Movers::default();
            for point in &class.points {
                let axis = match point.property.to_ascii_lowercase().as_str() {
                    "turretnodename" => UP,
                    "aimernodename" => RIGHT,
                    _ => continue,
                };
                let Some(i) = hull.by_name.named(point.name.as_deref()) else { continue };
                let id = hull.bones[i];
                if moves.turns.iter().any(|(t, a, _)| *t == id && a.x == axis.x) { continue; }
                moves.turns.push((id, axis, if axis.y != 0. { AROUND } else { [-60. * DEG, 60. * DEG] }));
            }
            moves.clips.extend(found.takeoff.as_ref().map(bfe_pose::rig::content::clip));
            moves
        });
        measure(rows, "space craft", &found.class, &parts, &mut rig);
    }
}

fn ship_doors(content: &BattleContent, rows: &mut Rows) {
    let Some(space) = content.content.battle.swbf2.as_ref() else { return };
    for mut door in bfe_sim::space::SpaceDoorSkin::admit(&space.map_admission).unwrap() {
        let parts = admit_look(content, door.instance, 0).unwrap().parts;
        for part in &parts {
            let row = rows.entry(("ship doors", part.geometry_key.clone())).or_default();
            row.seen += 1;
            if row.seen > 1 { continue; }
            let views = views([part.matrix[12], part.matrix[13], part.matrix[14]], part.radius);
            let culled = PosedBounds::new(part);
            for n in 0..=8 {
                let state = bfe_sim::space::SpaceDoorSnapshot {
                    id: 0, instance: door.instance, door_open: false, prev_door_open: false,
                    previous_fraction: f64::from(n) / 8., open_fraction: f64::from(n) / 8., locked: false, collidable: false,
                    visible: true, position: [0.; 3],
                };
                let skin = door.sample(&state, 1.).unwrap();
                let before = sphere_to_world(&part.matrix, &part.center, part.radius);
                row.pose(n as usize, &drawn(part, skin), &views, before, placed_sphere(&culled, skin, &part.matrix));
            }
        }
    }
}

/// The clips an animated prop, door or trap plays, by name.
fn scenery_clips(content: &BattleContent, desc: &Value, name: &str, model: &Value) -> Vec<(String, bfe_pose::Clip)> {
    let clip = |c: &bfe_content::clips::Clip| (c.name.clone(), bfe_pose::rig::content::clip(c));
    // Animated::new takes trap clips from the prop bank in both games.
    let base = desc.get("base").and_then(Value::as_str);
    if content.family == GameFamily::Swbf2 && base != Some("trap") {
        let bones: Vec<_> = hull_records(&Value::Null, model, &[], Vec::new(), false).bones.into_iter().map(|b| b.name).collect();
        let loaded = super::animated_props::load_swbf2_prop_clips(content, desc, name, &bones, &mut None).unwrap();
        return loaded.map_or_else(Vec::new, |(_, clips)| clips.list.iter().map(clip).collect());
    }
    let Some(bank) = content.content.prop_clips.iter().find(|(n, _)| n == name).and_then(|(_, c)| c.as_ref()) else { return Vec::new() };
    let mut names = BTreeSet::new();
    if base == Some("trap") {
        let Some(trap) = desc.get("trap") else { return Vec::new() };
        names.extend(["trigger", "build"].into_iter().filter_map(|key| trap.get(key).and_then(Value::as_str)));
    } else if base == Some("door") && bank.get("open").is_some() {
        names.insert("open");
    } else if let Some(a) = desc.get("animation") {
        let slots = if let Some(clips) = a.get("clips").and_then(Value::as_array) {
            clips.iter().filter_map(Value::as_str).collect::<Vec<_>>()
        } else {
            [a.get("idle"), a.get("trigger").and_then(|t| t.get("action"))]
                .into_iter().flatten().filter_map(Value::as_str).collect()
        };
        // A door without an open clip plays only its first slot.
        let count = if base == Some("door") { 1 } else { slots.len() };
        names.extend(slots.into_iter().take(count));
    }
    names.iter().filter_map(|n| bank.get(n)).map(clip).collect()
}

/// One pose of an object, from the eyes `round` it and from eyes round each part where it is drawn.
fn look(rows: &mut Rows, names: &[(&'static str, String)], parts: &[Part], culled: &[PosedBounds], round: &[View], n: usize, skin: &[f32]) {
    for ((name, part), culled) in names.iter().zip(parts).zip(culled) {
        let vertices = drawn(part, skin);
        let middle = std::array::from_fn(|k| vertices.iter().map(|p| p[k]).sum::<f64>() / vertices.len() as f64);
        let near = views(middle, part.radius);
        let before = sphere_to_world(&part.matrix, &part.center, part.radius);
        let now = placed_sphere(culled, skin, &part.matrix);
        let row = rows.get_mut(name).unwrap();
        for views in [round, &near] { row.pose(n, &vertices, views, before, now); }
    }
}

/// Health and ammo droids over all they do (turn, wobble, bob and spin) and mission objectives
/// over their idle and death clips, as `Buildings::frame` moves them.
fn buildings(content: &BattleContent, rows: &mut Rows) {
    let Some(props) = content.content.battle.props.as_ref() else { return };
    for (instance, desc) in props.get("instances").and_then(Value::as_array).unwrap_or(&[]).iter().enumerate() {
        let station = match desc.get("base").and_then(Value::as_str) {
            Some("powerupstation") => true,
            Some("commandpost") => false,
            _ => continue,
        };
        let Some(name) = desc.get("model").and_then(Value::as_str) else { continue };
        let Some(model) = props.get("models").and_then(|m| m.get(name)) else { continue };
        let bank = content.content.prop_clips.iter().find(|(n, _)| n == name).and_then(|(_, c)| c.as_ref());
        let clip = |key: &str| {
            let named = desc.get("animation").and_then(|a| a.get(key)).and_then(Value::as_str)?;
            bank?.get(named).map(bfe_pose::rig::content::clip)
        };
        let (idle, death) = if station { (None, None) } else { (clip("idle"), clip("death")) };
        if !station && idle.is_none() && death.is_none() { continue; }
        let settings = desc.get("settings");
        let class = desc.get("class").and_then(Value::as_str).unwrap_or("");
        let parts = admit_look(content, instance, 0).unwrap().parts;
        let kind = if station { "stations" } else { "objectives" };
        let names: Vec<_> = parts.iter().map(|p| {
            (kind, format!("{name} ({class}) {} {}", p.attachment.as_deref().unwrap_or("-"), p.source))
        }).collect();
        let fresh = names.iter().filter(|n| !rows.contains_key(*n)).count();
        for name in &names { rows.entry(name.clone()).or_default().seen += 1; }
        if fresh == 0 { continue; }
        let matrix = desc.get("matrix").and_then(Value::as_array).unwrap();
        let placed = Matrix4 { elements: std::array::from_fn(|i| matrix[i].as_f64().unwrap()) };
        let idles = usize::from(idle.is_some());
        let mut rig = Rig::new(model, placed.elements, |_| Movers { clips: idle.into_iter().chain(death).collect(), ..Default::default() });
        let culled: Vec<_> = parts.iter().map(PosedBounds::new).collect();
        let reach = parts.iter().map(|p| p.radius).fold(0., f64::max);
        let round = views([placed.elements[12], placed.elements[13], placed.elements[14]], reach);
        if !station {
            for clip in 0..rig.moves.clips.len() {
                // A death starts from any moment of the idle clip.
                for start in 0..if clip == idles && idles == 1 { 4 } else { 1 } {
                    let length = |rig: &Rig, c: usize| rig.moves.clips[c].frames.saturating_sub(1) as f64 / rig.moves.clips[c].fps;
                    if clip == idles && idles == 1 { rig.play(0, length(&rig, 0) * f64::from(start) / 4., true); }
                    for n in 0..POSES {
                        let skin = rig.play(clip, length(&rig, clip) * n as f64 / (POSES - 1) as f64, true);
                        look(rows, &names, &parts, &culled, &round, clip * 1000 + n, &skin);
                    }
                }
            }
            continue;
        }
        let nodes = |key: &str| -> Vec<usize> {
            let value = settings.and_then(|s| s.get(key));
            let listed = value.and_then(|v| v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>()).or_else(|| v.as_str().map(|v| vec![v])));
            listed.unwrap_or_default().into_iter().filter_map(|n| rig.hull.by_name.get(&n.to_lowercase())).collect()
        };
        let (wobble, rotate, spin) = (nodes("IdleWobbleNode"), nodes("ActiveRotateNode"), nodes("ActiveSpinNode"));
        let factor = bfe_content::odf::num(settings.and_then(|s| s.get("IdleWobbleFactor")), 0.);
        for n in 0..POSES * 2 {
            // Twelve headings, five wobbles, and four moments of serving. A waiting droid keeps
            // the turn its nodes last had.
            let (yaw, sway, serve) = (n % 12, n / 12 % 5, n / 60);
            let mut root = placed;
            let mut turn = Matrix4::default();
            turn.make_rotation_y(yaw as f64 / 12. * std::f64::consts::TAU);
            root.multiply(&turn);
            rig.hull.tree.node_mut(rig.hull.root).matrix = root;
            let swing = [0., 1., -1., 0.5][serve];
            let mut set = |bone: usize, axis: Vector3, angle: f64, down: f64| {
                let mut q = Quaternion::default();
                q.set_from_axis_angle(&axis, angle);
                let mut to = rig.hull.bind_q[bone];
                to.multiply(&q);
                let node = rig.hull.tree.node_mut(rig.hull.bones[bone]);
                node.copy_quaternion(&to);
                node.position = rig.hull.bind_p[bone];
                node.position.y -= down;
            };
            for &bone in wobble.iter().take(1) {
                if sway == 0 { set(bone, UP, 0., [0.04, 0.08][serve % 2]); }
                else { set(bone, Vector3::new(0., 0., 1.), factor * (sway as f64 - 2.5) / 1.5, 0.); }
            }
            for &bone in &rotate { set(bone, RIGHT, 0.15 * swing, 0.); }
            for &bone in &spin { set(bone, Vector3::new(0., 0., 1.), std::f64::consts::PI * swing, 0.); }
            let skin = rig.skin();
            look(rows, &names, &parts, &culled, &round, n, &skin);
        }
    }
}

/// Sample one placement per model and clip set in each battle. The eyes stand round the
/// object and round each part where that pose draws it.
fn scenery(content: &BattleContent, rows: &mut Rows) {
    let two = content.family == GameFamily::Swbf2;
    let ship_doors: Vec<_> = content.content.battle.swbf2.as_ref()
        .map_or_else(Vec::new, |s| bfe_sim::space::SpaceDoorSkin::admit(&s.map_admission).unwrap().iter().map(|d| d.instance).collect());
    let attached = content.attached_props.as_ref().filter(|_| two).map(|a| &a.props);
    for (hung, props) in [(false, content.content.battle.props.as_ref()), (true, attached)] {
        let Some(props) = props else { continue };
        for (instance, desc) in props.get("instances").and_then(Value::as_array).unwrap_or(&[]).iter().enumerate() {
            let base = desc.get("base").and_then(Value::as_str).unwrap_or("");
            if !hung && ship_doors.contains(&instance) { continue; }
            let animated = base == "animatedprop" || !two && base == "door" || !hung && base == "trap";
            if !animated { continue; }
            let Some(name) = desc.get("model").and_then(Value::as_str) else { continue };
            let Some(model) = props.get("models").and_then(|m| m.get(name)) else { continue };
            let clips = scenery_clips(content, desc, name, model);
            if clips.is_empty() { continue; }
            let parts = if hung { admit_attached_look(content, instance) } else { admit_look(content, instance, 0) }.unwrap().parts;
            let named = clips.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join("+");
            let kind = if base == "trap" { "traps" } else { "scenery" };
            let names: Vec<_> = parts.iter().map(|p| {
                (kind, format!("{name} [{named}] {} {}", p.attachment.as_deref().unwrap_or("-"), p.source))
            }).collect();
            let fresh = names.iter().filter(|n| !rows.contains_key(*n)).count();
            for name in &names { rows.entry(name.clone()).or_default().seen += 1; }
            if fresh == 0 { continue; }
            let matrix = desc.get("matrix").and_then(Value::as_array).unwrap();
            let mut rig = Rig::new(model, std::array::from_fn(|i| matrix[i].as_f64().unwrap()), |_| {
                Movers { clips: clips.into_iter().map(|(_, c)| c).collect(), ..Default::default() }
            });
            let culled: Vec<_> = parts.iter().map(PosedBounds::new).collect();
            let at = rig.hull.tree.node(rig.hull.root).matrix.elements;
            let reach = parts.iter().map(|p| p.radius).fold(0., f64::max);
            let round = views([at[12], at[13], at[14]], reach);
            for clip in 0..rig.moves.clips.len() {
                let length = rig.moves.clips[clip].frames.saturating_sub(1) as f64 / rig.moves.clips[clip].fps;
                for n in 0..POSES {
                    let skin = rig.play(clip, length * n as f64 / (POSES - 1) as f64, false);
                    look(rows, &names, &parts, &culled, &round, clip * 1000 + n, &skin);
                }
            }
        }
    }
}

/// `BFE_SWBF1_PREPARED` is a prepared 2004 folder and `BFE_SWBF2_PREPARED` a 2005 one.
#[test]
#[ignore = "reads prepared content of both games"]
fn every_moving_part_stays_inside_its_bounds() {
    let only = std::env::var("BFE_TEST_MAPS").ok();
    for (family, variable) in [(GameFamily::Swbf1, "BFE_SWBF1_PREPARED"), (GameFamily::Swbf2, "BFE_SWBF2_PREPARED")] {
        let root = std::path::PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is unset")));
        let mut battles = Vec::new();
        if family == GameFamily::Swbf1 {
            for entry in std::fs::read_dir(root.join("maps")).unwrap() {
                let map = entry.unwrap().file_name().into_string().unwrap();
                for era in ["cw", "gcw"] {
                    battles.push((map.clone(), format!("?map={map}&era={era}&mode=con&seed=1")));
                }
            }
        } else {
            let list: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("missions.json")).unwrap()).unwrap();
            for m in list["missions"].as_array().unwrap().iter().filter(|m| m["prepared"] == true) {
                let [map, era, mode] = ["map", "era", "mode"].map(|k| m[k].as_str().unwrap());
                battles.push((map.into(), format!("?map={map}&era={era}&mode={mode}&seed=1")));
            }
        }
        battles.retain(|(map, _)| only.as_ref().is_none_or(|o| o.split(',').any(|m| m == map)));
        battles.sort();
        battles.dedup();
        assert!(!battles.is_empty(), "no battles under {variable}");
        let work = std::sync::Mutex::new(battles.iter());
        let all = std::sync::Mutex::new(Rows::new());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut done = BTreeSet::new();
                    loop {
                        let Some((map, query)) = work.lock().unwrap().next() else { break };
                        let mut rows = Rows::new();
                        let content = if family == GameFamily::Swbf1 {
                            Loader::from_resolved_root(&root, family).load(map, query)
                        } else {
                            let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
                            crate::scene::Scene::online_content_swbf2(&root, map, query, textures, None)
                        };
                        let content = match content {
                            Ok(content) => content,
                            Err(e) => panic!("{family:?} {query}: {e}"),
                        };
                        placed_guns(&content, &mut rows);
                        vehicles(&content, &mut rows, &mut done);
                        craft(&content, &mut rows, &mut done);
                        ship_doors(&content, &mut rows);
                        scenery(&content, &mut rows);
                        buildings(&content, &mut rows);
                        println!("{family:?} {query}: {} parts", rows.len());
                        // Two maps can share a model. Check each sample before merging their counts.
                        for (key, row) in &rows {
                            assert!(row.now.outside <= 0.001 && row.now.lost == 0,
                                "{family:?} {query} {key:?} outside {}, lost {}", row.now.outside, row.now.lost);
                        }
                        let mut all = all.lock().unwrap();
                        for (key, row) in rows {
                            match all.entry(key) {
                                std::collections::btree_map::Entry::Vacant(e) => { e.insert(row); }
                                std::collections::btree_map::Entry::Occupied(mut e) => e.get_mut().seen += row.seen,
                            }
                        }
                    }
                });
            }
        });
        let all = all.into_inner().unwrap();
        for ((kind, name), Row { seen, before: b, now: n, worst }) in &all {
            if b.outside > 0.01 || b.lost > 0 || n.outside > 0.001 || n.lost > 0 {
                println!("ROW {family:?} {kind} {name} x{seen}: outside {:.3} -> {:.3}, lost {} -> {}, drawn {} -> {}, worst {worst:?}",
                    b.outside, n.outside, b.lost, n.lost, b.drawn, n.drawn);
            }
        }
        for kind in ["placed guns", "vehicles", "space craft", "ship doors", "scenery", "traps", "stations", "objectives"] {
            let rows: Vec<_> = all.iter().filter(|((k, _), _)| *k == kind).map(|(_, r)| r).collect();
            let sum = |of: fn(&Row) -> usize| rows.iter().map(|r| of(r)).sum::<usize>();
            println!("SUM {family:?} {kind}: {} parts; leaving {} -> {}; hidden in some view {} -> {}; views lost {} -> {}; views drawn {} -> {}",
                rows.len(), sum(|r| usize::from(r.before.outside > 0.01)), sum(|r| usize::from(r.now.outside > 0.01)),
                sum(|r| usize::from(r.before.lost > 0)), sum(|r| usize::from(r.now.lost > 0)),
                sum(|r| r.before.lost), sum(|r| r.now.lost), sum(|r| r.before.drawn), sum(|r| r.now.drawn));
        }
    }
}
