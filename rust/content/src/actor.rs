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
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct ActorBone {
    pub name: String,
    /// The bank's CRC of a joint put back into the body (`restored_joints`).
    pub joint: Option<u32>,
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

    /// The CRC (8 hex digits) an animation bank knows each bone by.
    pub fn joint_keys(&self) -> Vec<String> {
        self.bones.iter().map(|b| format!("{:08x}", b.joint.unwrap_or_else(|| crate::zero_hash::crc(&b.name)))).collect()
    }

    /// The bones with the joints a walker's body leaves out of its animation
    /// skeleton (`joints`, the bank's own tree) put back; None for a body that
    /// has all its joints, or hangs a bone elsewhere on purpose. A body's file
    /// may omit a joint no vertex hangs on, its child then hanging on the next
    /// joint up, while the bank still keys the child in the omitted joint's
    /// frame. Without that joint the child would take its keys in the wrong
    /// frame (a droideka without `bone_spine1` points its guns at the sky).
    /// Every body bone keeps its index, world and inverse, and the joints put
    /// back follow them. An error for a tree the poses could not carry.
    pub fn restored_joints(&self, joints: &[Value]) -> Result<Option<Vec<ActorBone>>, String> {
        let id = |joint: &Value, key: &str| joint.get(key).and_then(Value::as_str).and_then(|s| u32::from_str_radix(s, 16).ok());
        // Each with whether its CRC is its alone.
        let mut tree: HashMap<u32, (&Value, bool)> = HashMap::new();
        for joint in joints {
            let Some(crc) = id(joint, "boneCrc") else { continue };
            tree.entry(crc).and_modify(|j| j.1 = false).or_insert((joint, true));
        }
        let crcs: Vec<u32> = self.bones.iter().map(|b| crate::zero_hash::crc(&b.name)).collect();
        let mut body: HashMap<u32, bool> = HashMap::new();
        for &crc in &crcs {
            body.entry(crc).and_modify(|alone| *alone = false).or_insert(true);
        }
        let mut bones = self.bones.clone();
        let mut added: HashMap<u32, usize> = HashMap::new();
        for i in 0..self.bones.len() {
            // The joints between this bone and the next one up the body has.
            let mut omitted: Vec<(u32, &Value)> = Vec::new();
            let Some(&(joint, alone)) = tree.get(&crcs[i]) else { continue };
            let mut certain = alone && body[&crcs[i]];
            let mut up = id(joint, "parentCrc");
            let anchor = loop {
                let Some(crc) = up.filter(|&crc| crc != 0) else { break None };
                if let Some(&alone) = body.get(&crc) {
                    certain &= alone;
                    break Some(crc);
                }
                let Some(&(joint, alone)) = tree.get(&crc) else { break None };
                certain &= alone;
                if omitted.len() == joints.len() || omitted.len() > MAX_RESTORED_BONES {
                    return Err("animation skeleton in a cycle or too deep".into());
                }
                omitted.push((crc, joint));
                up = id(joint, "parentCrc");
            };
            let parent = self.bones[i].parent;
            if omitted.is_empty() || parent.is_nan() || parent < 0.0 || anchor != Some(crcs[parent as usize]) { continue }
            if !certain {
                return Err(format!("bone {i}: several bones or joints share a name on its way up"));
            }
            let mut parent = parent as usize;
            for (crc, joint) in omitted.into_iter().rev() {
                if let Some(&at) = added.get(&crc) {
                    parent = at;
                    continue;
                }
                let read = |key: &str, n: usize| -> Result<Vec<f64>, String> {
                    let list = joint.get(key).and_then(Value::as_array).unwrap_or(&[]);
                    let values: Vec<f64> = list.iter().filter_map(Value::as_f64).filter(|v| (*v as f32).is_finite()).collect();
                    if list.len() == n && values.len() == n { Ok(values) } else { Err(format!("animation joint {crc:08x}: invalid {key}")) }
                };
                let (p, q) = (read("position", 3)?, read("rotation", 4)?);
                let length = q.iter().map(|v| v * v).sum::<f64>().sqrt();
                if (length - 1.0).abs() > 0.01 {
                    return Err(format!("animation joint {crc:08x}: invalid rotation"));
                }
                let turn = Quaternion { x: q[0] / length, y: q[1] / length, z: q[2] / length, w: q[3] / length };
                let local = Matrix4::compose(&Vector3::from_slice(&p), &turn, &Vector3::new(1.0, 1.0, 1.0));
                let world = Matrix4::multiply_matrices(&bones[parent].world, &local);
                let inverse = world.inverted();
                if inverse.elements[15] == 0. || ![world, inverse].iter().flat_map(|m| m.elements).all(|v| (v as f32).is_finite()) {
                    return Err(format!("animation joint {crc:08x}: invalid bind matrix"));
                }
                // Named where the pose turns it by name.
                let name = WALKER_JOINTS.iter().find(|n| crate::zero_hash::crc(n) == crc).map_or("", |n| *n).to_string();
                bones.push(ActorBone {
                    name, joint: Some(crc), parent: parent as f64, local: local.elements, position: Vector3::from_slice(&p),
                    quaternion: turn, scale: Vector3::new(1.0, 1.0, 1.0), world, inverse,
                });
                parent = bones.len() - 1;
                added.insert(crc, parent);
            }
            let local = Matrix4::multiply_matrices(&bones[parent].inverse, &bones[i].world);
            let (position, quaternion, scale) = local.decompose();
            // The pose composes the parts again: they must still give the bind.
            let again = Matrix4::compose(&position, &quaternion, &scale);
            if !again.elements.iter().zip(local.elements).all(|(a, b)| (b as f32).is_finite() && (a - b).abs() < 1e-3) {
                return Err(format!("bone {i}: its bind does not fit under the joints put back"));
            }
            let bone = &mut bones[i];
            (bone.parent, bone.local) = (parent as f64, local.elements);
            (bone.position, bone.quaternion, bone.scale) = (position, quaternion, scale);
        }
        if added.is_empty() { return Ok(None) }
        if bones.len() > MAX_RESTORED_BONES {
            return Err("bone count exceeds limit with the joints put back".into());
        }
        crate::derived::validate_bone_parents(bones.len(), |i| bones[i].parent)?;
        Ok(Some(bones))
    }

    /// 149 (rootBind): DummyRoot's bind position.
    pub fn root_bind(&self) -> Option<Vector3> {
        self.bone_by_name("DummyRoot").map(|i| self.bones[i].position)
    }
}

/// The droideka's joints its pose turns by name; a bank names joints only by CRC.
const WALKER_JOINTS: [&str; 7] = ["DummyRoot", "center_box", "bone_spine1", "bone_spine2", "bone_spine3", "bone_l_legjoint", "bone_r_legjoint"];

/// A body with joints put back must still fit the spawn preview, whose 1,024
/// nodes include three that are no bones.
const MAX_RESTORED_BONES: usize = 1021;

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
            joint: None,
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

    fn body(bones: &[(&str, i32)]) -> Actor {
        let rows: Vec<_> = bones.iter().map(|(name, parent)| format!(
            r#"{{"name":"{name}","parent":{parent},"local":[0,1,0,0,-1,0,0,0,0,0,1,0,1,3,0,1]}}"#)).collect();
        build_actor(&crate::json::parse(&format!(r#"{{"parts":[],"bones":[{}]}}"#, rows.join(","))).unwrap(), &[]).unwrap()
    }

    fn tree(joints: &[(&str, &str)], place: &str) -> Vec<Value> {
        let crc = crate::zero_hash::crc_hex;
        let rows: Vec<_> = joints.iter().map(|(name, parent)| format!(
            r#"{{"boneCrc":"{}","parentCrc":"{}",{place}}}"#, crc(name), crc(parent))).collect();
        crate::json::parse(&format!("[{}]", rows.join(","))).unwrap().as_array().unwrap().to_vec()
    }

    const PLACE: &str = r#""position":[0,1,0],"rotation":[0,0,0.6,0.8]"#;

    // A chain whose middle joints the body omits, one of them unnamed in the
    // engine's lists, and a second bone under one of them: they come back
    // once each, in order, and nothing drawn moves.
    #[test]
    fn omitted_joints_come_back_between_their_neighbours_and_keep_the_bind() {
        let before = body(&[("DummyRoot", -1), ("bone_spine2", 0), ("hp_gun_1", 1), ("arm", 0)]);
        let full = tree(&[("bone_spine2", "bone_spine1"), ("arm", "made_up_hinge"), ("bone_spine1", "made_up_hinge"),
            ("made_up_hinge", "DummyRoot")], PLACE);
        let bones = before.restored_joints(&full).unwrap().unwrap();
        let shape: Vec<_> = bones.iter().map(|b| (b.name.as_str(), b.parent)).collect();
        assert_eq!(shape, [("DummyRoot", -1.), ("bone_spine2", 5.), ("hp_gun_1", 1.), ("arm", 4.), ("", 0.), ("bone_spine1", 4.)]);
        for (i, bone) in bones.iter().enumerate() {
            let old = before.bones.get(i).unwrap_or(bone);
            assert_eq!((bone.world.elements, bone.inverse.elements), (old.world.elements, old.inverse.elements));
            let local = Matrix4::compose(&bone.position, &bone.quaternion, &bone.scale);
            let world = if bone.parent < 0. { local } else { Matrix4::multiply_matrices(&bones[bone.parent as usize].world, &local) };
            for (a, b) in world.elements.iter().zip(old.world.elements) {
                assert!((a - b).abs() < 1e-12);
            }
        }
        let whole = Actor { bones, ..before.clone() };
        assert_eq!(whole.joint_keys()[4], crate::zero_hash::crc_hex("made_up_hinge"));
        // Whole already, or hung elsewhere than the bank's tree says: untouched.
        assert_eq!(body(&[("made_up_hinge", -1), ("bone_spine1", 0), ("bone_spine2", 1)]).restored_joints(&full), Ok(None));
        let other = tree(&[("hp_gun_1", "bone_spine1"), ("bone_spine1", "DummyRoot")], PLACE);
        assert_eq!(before.restored_joints(&other), Ok(None));
    }

    #[test]
    fn a_skeleton_the_poses_could_not_carry_is_refused() {
        let two = body(&[("DummyRoot", -1), ("arm", 0)]);
        let refused = |actor: &Actor, joints: &[Value], why: &str| {
            let error = actor.restored_joints(joints).unwrap_err();
            assert!(error.contains(why), "{error}");
        };
        refused(&two, &tree(&[("arm", "a"), ("a", "b"), ("b", "a")], PLACE), "cycle");
        // A chain deeper than any body's own may be, and more bones than the preview holds.
        let names: Vec<String> = (0..1100).map(|i| format!("j{i}")).collect();
        let mut chain: Vec<_> = (0..127).map(|i| (names[i].as_str(), names[i + 1].as_str())).collect();
        chain.extend([("arm", "j0"), ("j127", "DummyRoot")]);
        refused(&two, &tree(&chain, PLACE), "depth");
        let arms: Vec<String> = (0..511).map(|i| format!("arm{i}")).collect();
        let wide: Vec<_> = std::iter::once(("DummyRoot", -1)).chain(arms.iter().map(|a| (a.as_str(), 0))).collect();
        let hinges: Vec<_> = (0..511).flat_map(|i| [(arms[i].as_str(), names[i].as_str()), (names[i].as_str(), "DummyRoot")]).collect();
        refused(&body(&wide), &tree(&hinges, PLACE), "count");
        // Numbers that are none, or run out of range one joint after another.
        let omitted = [("arm", "a"), ("a", "b"), ("b", "DummyRoot")];
        for (place, why) in [
            (r#""position":[0,"1",0],"rotation":[0,0,0,1]"#, "position"),
            (r#""position":[1e308,0,0],"rotation":[0,0,0,1]"#, "position"),
            (r#""position":[0,1,0],"rotation":[0,0,0,3]"#, "rotation"),
            (r#""position":[3e38,0,0],"rotation":[0,0,0,1]"#, "bind"),
        ] {
            refused(&two, &tree(&omitted, place), why);
        }
        // Two bones, or two joints, of one name: which is meant is not known.
        refused(&body(&[("DummyRoot", -1), ("arm", 0), ("arm", 0)]), &tree(&omitted, PLACE), "share a name");
        refused(&two, &tree(&[omitted[0], omitted[1], omitted[2], ("a", "DummyRoot")], PLACE), "share a name");
    }

    #[test]
    fn reject_a_collapsed_bind_axis_before_decomposition() {
        let def = crate::json::parse(r#"{"parts":[],"bones":[
            {"name":"root","parent":-1,"local":[1,0,0,0,0,0,0,0,0,0,1,0,0,0,0,1]}
        ]}"#).unwrap();
        assert!(build_actor(&def, &[]).unwrap_err().contains("bind matrix"));
    }
}
