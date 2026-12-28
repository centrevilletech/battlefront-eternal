//! A soldier's body as src/actor.js buildActor builds it, the parts the
//! simulation reads: the skeleton (each bone's local matrix decomposed into
//! position, quaternion and scale, as the bones are posed at bind; the
//! world matrices `body.bind(skeleton)` computes; the skeleton's inverses),
//! the packed vertex positions and each vertex's bone (9 floats a vertex in
//! the file: position, normal, uv, bone), and the hand bone weapons hang
//! from. The headless world builds these too: hit shapes, droideka barrels
//! and rider poses read them.

use crate::js::{relative_range, to_uint16, typed_get};
use crate::three::{Matrix4, Quaternion, Vector3};
use crate::value::Value;

#[derive(Clone, Debug)]
pub struct ActorBone {
    pub name: String,
    /// The record's parent (-1 for none), as written.
    pub parent: f64,
    pub local: [f64; 16],
    /// Matrix4.fromArray(local).decompose(position, quaternion, scale).
    pub position: Vector3,
    pub quaternion: Quaternion,
    pub scale: Vector3,
    /// matrixWorld after `body.bind(skeleton)`.
    pub world: Matrix4,
    /// skeleton.boneInverses[i].
    pub inverse: Matrix4,
}

#[derive(Clone, Debug)]
pub struct Actor {
    pub def: Value,
    pub bones: Vec<ActorBone>,
    /// The body's matrixWorld at bind (bindMatrix).
    pub bind_matrix: Matrix4,
    /// Packed positions, 3 a vertex (a Float32Array).
    pub positions: Vec<f32>,
    /// Each vertex's bone (skinIndex x, a Uint16Array of 4 a vertex; the
    /// other three are 0).
    pub skin_index: Vec<u16>,
    /// The bone weapons hang from (`actor.attach`).
    pub attach: Option<String>,
}

fn num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => *n,
        Some(other) => crate::js::to_number(Some(other)),
        None => f64::NAN,
    }
}

impl Actor {
    pub fn vertex_count(&self) -> usize {
        self.positions.len() / 3
    }

    pub fn position(&self, i: usize) -> Vector3 {
        Vector3::new(self.positions[i * 3] as f64, self.positions[i * 3 + 1] as f64, self.positions[i * 3 + 2] as f64)
    }

    /// The first bone with this name in lower case (`bones.find`).
    pub fn bone_by_lower_name(&self, name: &str) -> Option<usize> {
        let lower = name.to_lowercase();
        self.bones.iter().position(|b| b.name.to_lowercase() == lower)
    }

    /// `byName[name]`: the last bone with the name (later assignments win).
    pub fn bone_by_name(&self, name: &str) -> Option<usize> {
        self.bones.iter().rposition(|b| b.name == name)
    }

    /// 148 (SoldierAnimator bindLengths): the joints that keep
    /// their bind translation, as (bone, bind position), in BIND_LENGTH's
    /// order, those the skeleton has.
    pub fn bind_lengths(&self) -> Vec<(usize, Vector3)> {
        BIND_LENGTH.iter().filter_map(|name| self.bone_by_name(name)).map(|i| (i, self.bones[i].position)).collect()
    }

    /// Put back the joints a walker's body leaves out of its animation
    /// skeleton (`joints`, the bank's own tree). A body's file may omit a
    /// joint no vertex hangs on, its child then hanging on the next joint up,
    /// while the bank still keys the child in the omitted joint's frame.
    /// Without that joint the child would take its keys in the wrong frame
    /// (a droideka without `bone_spine1` points its guns at the sky). The
    /// bind stays as it was: every body bone keeps its index, world and
    /// inverse, and the joints put back follow them. A body that has all its
    /// joints, or hangs one elsewhere on purpose, is left alone.
    pub fn restore_joints(&mut self, joints: &[Value]) -> Result<(), String> {
        let id = |joint: &Value, key: &str| joint.get(key).and_then(Value::as_str).and_then(|s| u32::from_str_radix(s, 16).ok());
        let find = |crc: u32| joints.iter().find(|j| id(j, "boneCrc") == Some(crc));
        let index = |bones: &[ActorBone], crc: u32| bones.iter().position(|b| joint_crc(&b.name) == crc);
        for i in 0..self.bones.len() {
            // The joints between this bone and the next one up the body has.
            let mut omitted: Vec<(u32, &Value)> = Vec::new();
            let mut up = find(joint_crc(&self.bones[i].name)).and_then(|j| id(j, "parentCrc"));
            let anchor = loop {
                let Some(crc) = up.filter(|&crc| crc != 0) else { break None };
                if let Some(bone) = index(&self.bones, crc) {
                    break Some(bone);
                }
                let Some(joint) = find(crc) else { break None };
                if omitted.len() == joints.len() {
                    return Err("cycle in the animation skeleton".into());
                }
                omitted.push((crc, joint));
                up = id(joint, "parentCrc");
            };
            let Some(mut parent) = anchor.filter(|&bone| !omitted.is_empty() && self.bones[i].parent == bone as f64) else { continue };
            for (crc, joint) in omitted.into_iter().rev() {
                let read = |key: &str, n: usize| -> Result<Vec<f64>, String> {
                    let list = joint.get(key).and_then(Value::as_array).unwrap_or(&[]);
                    let values: Vec<f64> = list.iter().map(|v| num(Some(v))).collect();
                    if values.len() == n && values.iter().all(|v| v.is_finite()) { Ok(values) } else { Err(format!("animation joint {crc:08x}: invalid {key}")) }
                };
                let (p, q) = (read("position", 3)?, read("rotation", 4)?);
                let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
                if length < 1e-6 {
                    return Err(format!("animation joint {crc:08x}: invalid rotation"));
                }
                let turn = Quaternion { x: q[0] / length, y: q[1] / length, z: q[2] / length, w: q[3] / length };
                let local = Matrix4::compose(&Vector3::from_slice(&p), &turn, &Vector3::new(1.0, 1.0, 1.0));
                let world = Matrix4::multiply_matrices(&self.bones[parent].world, &local);
                self.bones.push(ActorBone {
                    name: joint_name(crc),
                    parent: parent as f64,
                    local: local.elements,
                    position: Vector3::from_slice(&p),
                    quaternion: turn,
                    scale: Vector3::new(1.0, 1.0, 1.0),
                    world,
                    inverse: world.inverted(),
                });
                parent = self.bones.len() - 1;
            }
            let local = Matrix4::multiply_matrices(&self.bones[parent].inverse, &self.bones[i].world);
            let bone = &mut self.bones[i];
            bone.parent = parent as f64;
            bone.local = local.elements;
            (bone.position, bone.quaternion, bone.scale) = local.decompose();
        }
        Ok(())
    }

    /// 149 (rootBind): DummyRoot's bind position.
    pub fn root_bind(&self) -> Option<Vector3> {
        self.bone_by_name("DummyRoot").map(|i| self.bones[i].position)
    }
}

/// The droideka's joints its pose turns by name; a bank names joints only by CRC.
const WALKER_JOINTS: [&str; 7] = ["DummyRoot", "center_box", "bone_spine1", "bone_spine2", "bone_spine3", "bone_l_legjoint", "bone_r_legjoint"];

/// A restored joint's name: its own where known, else one that says its CRC.
fn joint_name(crc: u32) -> String {
    WALKER_JOINTS.iter().find(|n| crate::zero_hash::crc(n) == crc).map_or_else(|| format!("joint {crc:08x}"), |n| (*n).to_string())
}

/// The CRC an animation bank knows a bone by.
pub(crate) fn joint_crc(name: &str) -> u32 {
    name.strip_prefix("joint ").and_then(|crc| u32::from_str_radix(crc, 16).ok()).unwrap_or_else(|| crate::zero_hash::crc(name))
}

/// BIND_LENGTH.
pub const BIND_LENGTH: [&str; 22] = [
    "bone_pelvis", "bone_a_spine", "bone_b_spine", "bone_ribcage", "bone_neck", "bone_head",
    "bone_l_clavicle", "bone_l_upperarm", "bone_l_forearm", "bone_l_hand", "bone_l_thigh", "bone_l_calf", "bone_l_foot", "bone_l_toe",
    "bone_r_clavicle", "bone_r_upperarm", "bone_r_forearm", "bone_r_hand", "bone_r_thigh", "bone_r_calf", "bone_r_foot", "bone_r_toe",
];

/// buildActor(actor, actorBuf, actorIndexBuf): the simulation's parts.
pub fn build_actor(def: &Value, verts: &[f32]) -> Result<Actor, String> {
    let records = def.get("bones").and_then(Value::as_array).ok_or("actor has no bones")?;
    crate::derived::validate_bone_parents(records.len(), |i| num(records[i].get("parent")))?;
    let mut bones: Vec<ActorBone> = Vec::with_capacity(records.len());
    for desc in records {
        let local_v = desc.get("local").and_then(Value::as_array).ok_or("bone without local")?;
        let mut local = [f64::NAN; 16];
        for (i, slot) in local.iter_mut().enumerate() {
            *slot = local_v.get(i).map(|v| num(Some(v))).unwrap_or(f64::NAN);
        }
        let matrix = Matrix4::from_array(&local);
        let determinant = matrix.determinant();
        if !determinant.is_finite() || determinant == 0. {
            return Err(format!("bone {}: invalid bind matrix", bones.len()));
        }
        let (position, quaternion, scale) = matrix.decompose();
        bones.push(ActorBone {
            name: desc.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
            parent: num(desc.get("parent")),
            local,
            position,
            quaternion,
            scale,
            world: Matrix4::identity(),
            inverse: Matrix4::identity(),
        });
    }
    // Palette order need not be tree order. Bind the same validated parent
    // links that the pose evaluates, including roots listed after children.
    let body = bones.len();
    let mut children = vec![Vec::new(); body + 1];
    for (i, bone) in bones.iter().enumerate() {
        let parent = if bone.parent >= 0. { bone.parent as usize } else { body };
        children[parent].push(i);
    }
    // body.updateMatrixWorld(true): the body's matrix (identity pose) under
    // the root's matrixWorld (never updated: identity), then down the tree.
    let body_matrix = Matrix4::compose(&Vector3::new(0.0, 0.0, 0.0), &Quaternion::default(), &Vector3::new(1.0, 1.0, 1.0));
    let body_world = Matrix4::multiply_matrices(&Matrix4::identity(), &body_matrix);
    let mut stack: Vec<(usize, Matrix4)> = children[body].iter().rev().map(|&c| (c, body_world)).collect();
    while let Some((i, parent_world)) = stack.pop() {
        let b = &bones[i];
        let matrix = Matrix4::compose(&b.position, &b.quaternion, &b.scale);
        let world = Matrix4::multiply_matrices(&parent_world, &matrix);
        bones[i].world = world;
        for &c in children[i].iter().rev() {
            stack.push((c, world));
        }
    }
    for (i, b) in bones.iter_mut().enumerate() {
        b.inverse = b.world.inverted();
        if b.inverse.elements[15] == 0. || !b.inverse.elements.iter().all(|v| v.is_finite()) {
            return Err(format!("bone {i}: invalid inverse bind matrix"));
        }
    }
    // The packed geometry.
    let parts = def.get("parts").and_then(Value::as_array).ok_or("actor has no parts")?;
    const MAX_VERTICES: usize = 4 * 1024 * 1024;
    let mut count = 0usize;
    for part in parts {
        let n = num(part.get("vertexCount"));
        if n.fract() != 0.0 || !(0.0..=(MAX_VERTICES - count) as f64).contains(&n) {
            return Err("bad vertex count".into());
        }
        if n > 0.0 {
            let from = num(part.get("vertexOffset")) / 4.0;
            if from.fract() != 0.0 || from < 0.0 || from + n * 9.0 > verts.len() as f64 {
                return Err("actor vertex range exceeds buffer".into());
            }
        }
        count += n as usize;
    }
    let mut positions = vec![0f32; count * 3];
    let mut skin_index = vec![0u16; count * 4];
    let mut cursor = 0usize;
    for part in parts {
        let source = num(part.get("vertexOffset")) / 4.0;
        let vertex_count = num(part.get("vertexCount"));
        let mut i = 0usize;
        while (i as f64) < vertex_count {
            let at = source + (i * 9) as f64;
            let (from, to) = relative_range(verts.len(), at, Some(at + 3.0));
            let src = &verts[from..to];
            let dst = cursor * 3;
            if dst + src.len() > positions.len() {
                return Err("offset is out of bounds".into());
            }
            positions[dst..dst + src.len()].copy_from_slice(src);
            let bone = typed_get(verts, at + 8.0).map(|f| f as f64).unwrap_or(f64::NAN);
            if cursor * 4 < skin_index.len() {
                skin_index[cursor * 4] = to_uint16(bone);
            }
            cursor += 1;
            i += 1;
        }
    }
    let attach = def.get("attach").and_then(Value::as_str).map(str::to_string);
    Ok(Actor { def: def.clone(), bones, bind_matrix: body_world, positions, skin_index, attach })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_walks_every_root_including_forward_references() {
        let def = crate::json::parse(r#"{"parts":[],"bones":[
            {"name":"child","parent":2,"local":[1,0,0,0,0,1,0,0,0,0,1,0,2,0,0,1]},
            {"name":"other","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,3,1]},
            {"name":"root","parent":-1,"local":[0,1,0,0,-1,0,0,0,0,0,1,0,0,1,0,1]}
        ]}"#).unwrap();
        let actor = build_actor(&def, &[]).unwrap();
        for (bone, expected) in actor.bones.iter().zip([[0., 3., 0.], [0., 0., 3.], [0., 1., 0.]]) {
            for (actual, value) in bone.world.elements[12..15].iter().zip(expected) {
                assert!((actual - value).abs() < 1e-12);
            }
            let bind = Matrix4::multiply_matrices(&bone.world, &bone.inverse);
            for (actual, value) in bind.elements.iter().zip(Matrix4::identity().elements) {
                assert!((actual - value).abs() < 1e-12);
            }
        }
    }

    // A chain whose middle joints the body omits, one of them unnamed in the
    // engine's lists: they come back in order, and nothing drawn moves.
    #[test]
    fn omitted_joints_come_back_between_their_neighbours_and_keep_the_bind() {
        let def = crate::json::parse(r#"{"parts":[],"bones":[
            {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"name":"bone_spine2","parent":0,"local":[0,1,0,0,-1,0,0,0,0,0,1,0,0,3,0,1]},
            {"name":"hp_gun_1","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,1,0,0,1]}
        ]}"#).unwrap();
        let crc = crate::zero_hash::crc_hex;
        let joint = |name: &str, parent: &str| format!(
            r#"{{"boneCrc":"{}","parentCrc":"{}","position":[0,1,0],"rotation":[0,0,0.6,0.8]}}"#, crc(name), crc(parent));
        let tree = |rows: &[String]| crate::json::parse(&format!("[{}]", rows.join(","))).unwrap();
        let full = tree(&[joint("bone_spine2", "bone_spine1"), joint("bone_spine1", "made_up_hinge"), joint("made_up_hinge", "DummyRoot")]);
        let before = build_actor(&def, &[]).unwrap();
        let mut actor = before.clone();
        actor.restore_joints(full.as_array().unwrap()).unwrap();
        let shape: Vec<_> = actor.bones.iter().map(|b| (joint_crc(&b.name), b.parent)).collect();
        let named = crate::zero_hash::crc;
        assert_eq!(shape, [(named("DummyRoot"), -1.), (named("bone_spine2"), 4.), (named("hp_gun_1"), 1.),
            (named("made_up_hinge"), 0.), (named("bone_spine1"), 3.)]);
        assert_eq!(actor.bones[4].name, "bone_spine1");
        for (i, old) in before.bones.iter().enumerate() {
            let bone = &actor.bones[i];
            assert_eq!((bone.world.elements, bone.inverse.elements), (old.world.elements, old.inverse.elements));
            let local = Matrix4::compose(&bone.position, &bone.quaternion, &bone.scale);
            let world = if bone.parent < 0. { local } else { Matrix4::multiply_matrices(&actor.bones[bone.parent as usize].world, &local) };
            for (a, b) in world.elements.iter().zip(old.world.elements) {
                assert!((a - b).abs() < 1e-12);
            }
        }
        // Whole already, or hung elsewhere than the bank's tree says: untouched.
        let locals = |actor: &Actor| actor.bones.iter().map(|b| (b.parent, b.local)).collect::<Vec<_>>();
        let whole = locals(&actor);
        actor.restore_joints(full.as_array().unwrap()).unwrap();
        assert_eq!(locals(&actor), whole);
        let other = tree(&[joint("hp_gun_1", "bone_spine1"), joint("bone_spine1", "DummyRoot")]);
        let mut actor = before.clone();
        actor.restore_joints(other.as_array().unwrap()).unwrap();
        assert_eq!(locals(&actor), locals(&before));
        // A tree that never reaches the body ends in an error, not a hang.
        let looped = tree(&[joint("bone_spine2", "a"), joint("a", "b"), joint("b", "a")]);
        assert!(before.clone().restore_joints(looped.as_array().unwrap()).unwrap_err().contains("cycle"));
    }

    #[test]
    fn reject_a_collapsed_bind_axis_before_decomposition() {
        let def = crate::json::parse(r#"{"parts":[],"bones":[
            {"name":"root","parent":-1,"local":[1,0,0,0,0,0,0,0,0,0,1,0,0,0,0,1]}
        ]}"#).unwrap();
        assert!(build_actor(&def, &[]).unwrap_err().contains("bind matrix"));
    }
}
