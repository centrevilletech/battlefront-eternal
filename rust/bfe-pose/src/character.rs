//! Bind each soldier's declared animation packages to its mesh and animation joints.

/// Includes animation-only joints as well as the skinned mesh.
pub const MAX_JOINTS: usize = 64;
pub fn check_joints(count: usize) -> Result<(), String> {
    if count > MAX_JOINTS {
        Err(format!(
            "character skeleton has {count} joints, maximum {MAX_JOINTS}"
        ))
    } else {
        Ok(())
    }
}

pub mod stance;

use crate::{js_max, reach::{extra, Flesh}};
use bfe_content::{actor::Actor, bin_arrays, zero_hash, Value};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
use three::{Matrix4, Quaternion, Vector3};

pub fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
pub fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).unwrap_or(&[])
}
/// Whether a weapon's combo is fought hand to hand. A weapon names the stance its own is built on:
/// one of the game's (rifle, bazooka, tool, pistol, melee), or one another melee weapon added
/// ("sabre" for a staff built on the saber's). Only the four that shoot are not melee.
pub fn melee_binding(binding: &Value) -> bool {
    binding.get("mode").and_then(Value::as_str).is_some_and(|mode| {
        !["rifle", "bazooka", "tool", "pistol"].iter().any(|shoots| mode.eq_ignore_ascii_case(shoots))
    })
}
fn crc(s: &str) -> Result<u32, String> {
    u32::from_str_radix(s, 16).map_err(|_| format!("invalid animation CRC {s}"))
}
fn index(v: &Value, k: &str) -> Result<usize, String> {
    v.get(k)
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x >= 0. && x.fract() == 0. && *x < usize::MAX as f64)
        .map(|x| x as usize)
        .ok_or_else(|| format!("invalid animation {k}"))
}
fn components<const N: usize>(v: &Value, k: &str) -> Result<[f64; N], String> {
    let values = array(v, k);
    let mut out = [0.; N];
    if values.len() != N {
        return Err(format!("invalid joint {k} extent"));
    }
    for (dst, src) in out.iter_mut().zip(values) {
        *dst = src
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("invalid joint {k}"))?;
    }
    Ok(out)
}

pub struct Archive<'a> {
    pub meta: &'a Value,
    samples: Rc<[f32]>,
    fps: f64,
}
impl<'a> Archive<'a> {
    pub fn new(meta: &'a Value, bytes: &[u8]) -> Result<Self, String> {
        let fps = meta
            .get("fps")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.)
            .ok_or("invalid animation rate")?;
        Ok(Self {
            meta,
            samples: bin_arrays::f32s(bytes).map_err(|e| e.to_string())?.into(),
            fps,
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Local {
    pub position: Vector3,
    pub rotation: Quaternion,
}
#[derive(Debug)]
pub struct Joint {
    pub crc: u32,
    pub parent: Option<usize>,
    pub bind: Local,
    pub scale: Vector3,
    pub inverse: Matrix4,
    bind_length: bool,
    scale_translation: bool,
}
impl Joint {
    /// Its place with `local` under its parent's in `world`.
    fn under(&self, local: &Local, world: &[Matrix4]) -> Matrix4 {
        let mut m = Matrix4::default();
        m.compose(&local.position, &local.rotation, &self.scale);
        self.parent.map_or(m, |p| *world[p].clone().multiply(&m))
    }
}
/// A joint's local bind and scale under a parent with this inverse bind. A sheared local cannot be
/// represented by the pose sampler: None where they would not restore `world`.
fn bind_under(inverse: &Matrix4, world: &[f64; 16]) -> Option<(Local, Vector3)> {
    let (mut bind, mut scale) = (Local::default(), Vector3::default());
    let mut local = Matrix4::default();
    local.multiply_matrices(inverse, &Matrix4 { elements: *world });
    local.decompose(&mut bind.position, &mut bind.rotation, &mut scale);
    local.compose(&bind.position, &bind.rotation, &scale);
    let restored = *inverse.clone().invert().multiply(&local);
    restored.elements.iter().zip(world).all(|(a, b)| (a - b).abs() <= 1e-5).then_some((bind, scale))
}
pub struct Rig {
    pub joints: Vec<Joint>,
    pub order: Vec<usize>,
    pub mesh_joints: usize,
    pub root_scale: f64,
    pub root: Option<usize>,
    pub aim: Option<usize>,
    pub spine: [Option<usize>; 3],
    pub head_chain: [Option<usize>; 2],
    pub torso: Option<usize>,
    pub thighs: [Option<usize>; 2],
    pub upper: Vec<bool>,
    by_crc: HashMap<u32, usize>,
}
impl Rig {
    pub fn joint(&self, name: &str) -> Option<usize> {
        self.by_crc.get(&zero_hash::crc(name)).copied()
    }
    /// Share of torso aim pitch carried by `joint` (lower spine, upper spine, ribcage).
    pub fn aim_share(&self, joint: usize) -> f64 {
        match self.spine {
            [Some(a), Some(b), Some(c)] => {
                if joint == a {
                    0.125
                } else if joint == b {
                    0.375
                } else if joint == c {
                    0.5
                } else {
                    0.
                }
            }
            [None, Some(b), Some(c)] => {
                if joint == b || joint == c {
                    0.5
                } else {
                    0.
                }
            }
            [None, None, Some(c)] if joint == c => 1.,
            _ => 0.,
        }
    }
    /// Share of head aim pitch carried by `joint` (neck and head).
    pub fn head_aim_share(&self, joint: usize) -> f64 {
        match self.head_chain {
            [Some(neck), Some(head)] => {
                if joint == neck {
                    0.25
                } else if joint == head {
                    0.375
                } else {
                    0.
                }
            }
            [None, Some(head)] if joint == head => 0.625,
            [Some(neck), None] if joint == neck => 0.625,
            _ => 0.,
        }
    }
    fn bank_stride_scale(&self, skeleton: &Value) -> f64 {
        if self.root_scale == 1. {
            return 1.;
        }
        let Some(root) = self.joints.iter().find(|j| j.scale_translation) else {
            return self.root_scale;
        };
        let p = root.bind.position;
        // The bank and mesh store the body's local bind offset as floats.
        // A matching nonzero height puts the authored stride in mesh units.
        let offset = [p.x, p.y, p.z].map(|v| v as f32);
        if offset[1] > 0.
            && offset.iter().all(|v| v.is_finite())
            && array(skeleton, "joints").iter().any(|joint| {
                u32::from_str_radix(field(joint, "boneCrc"), 16) == Ok(root.crc)
                    && components::<3>(joint, "position")
                        .is_ok_and(|pos| pos.map(|v| v as f32) == offset)
            })
        {
            1.
        } else {
            self.root_scale
        }
    }
    fn from_mesh(actor: &Actor, scale: f64) -> Self {
        let map = |p: bfe_content::three::Vector3| Vector3::new(p.x, p.y, p.z);
        let joints: Vec<_> = actor
            .bones
            .iter()
            .map(|b| Joint {
                crc: zero_hash::crc(&b.name),
                parent: (b.parent >= 0.).then_some(b.parent as usize),
                bind: Local {
                    position: map(b.position),
                    rotation: Quaternion::new(
                        b.quaternion.x,
                        b.quaternion.y,
                        b.quaternion.z,
                        b.quaternion.w,
                    ),
                },
                scale: map(b.scale),
                inverse: Matrix4 {
                    elements: b.inverse.elements,
                },
                scale_translation: b.name.eq_ignore_ascii_case("bone_root"),
                bind_length: bfe_content::actor::BIND_LENGTH
                    .iter()
                    .any(|n| b.name.eq_ignore_ascii_case(n)),
            })
            .collect();
        let by_crc = joints.iter().enumerate().map(|(i, j)| (j.crc, i)).collect();
        Self {
            mesh_joints: joints.len(),
            joints,
            by_crc,
            order: Vec::new(),
            root_scale: scale,
            root: None,
            aim: None,
            spine: [None; 3],
            head_chain: [None; 2],
            torso: None,
            thighs: [None; 2],
            upper: Vec::new(),
        }
    }
    fn chain(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(i), |&j| self.joints[j].parent)
    }

    fn extend(&mut self, actor: &Actor, records: &[&Value]) -> Result<(), String> {
        if self.by_crc.len() != self.mesh_joints {
            return Err("duplicate character joint CRC".into());
        }
        let mut declared = vec![None; self.mesh_joints];
        let mut extra = Vec::new();
        for rig in records {
            let joints = array(rig, "joints");
            check_joints(joints.len())?;
            let mut seen = HashSet::with_capacity(joints.len());
            for desc in joints {
                let id = crc(field(desc, "boneCrc"))?;
                if !seen.insert(id) {
                    return Err(format!("duplicate animation joint {id:08x}"));
                }
                if let Some(&i) = self.by_crc.get(&id) {
                    if i < self.mesh_joints && declared[i].is_none() {
                        declared[i] = Some(crc(field(desc, "parentCrc"))?);
                    }
                    continue;
                }
                check_joints(self.joints.len() + 1)?;
                let [x, y, z] = components(desc, "position")?;
                let [qx, qy, qz, qw] = components(desc, "rotation")?;
                let parent = crc(field(desc, "parentCrc"))?;
                self.by_crc.insert(id, self.joints.len());
                extra.push(parent);
                self.joints.push(Joint {
                    crc: id,
                    parent: None,
                    bind: Local {
                        position: Vector3::new(x, y, z),
                        rotation: Quaternion::new(qx, qy, qz, qw),
                    },
                    scale: Vector3::new(1., 1., 1.),
                    inverse: Matrix4::default(),
                    bind_length: false,
                    scale_translation: false,
                });
            }
        }
        for (joint, parent) in self.joints[self.mesh_joints..].iter_mut().zip(extra) {
            if parent != 0 && parent != joint.crc {
                joint.parent = Some(
                    *self
                        .by_crc
                        .get(&parent)
                        .ok_or_else(|| format!("missing animation parent {parent:08x}"))?,
                );
            }
        }
        self.sort_joints()?;
        self.connect_body(actor, &declared)
    }

    // Keep the original palette and its inverse binds. A named body joint
    // can skip a bank pivot, or sit under extra mesh helpers. Only reconcile
    // paths meeting at the same mesh ancestor, never unrelated branches or
    // socket chains from other rigs in the package.
    fn connect_body(&mut self, actor: &Actor, declared: &[Option<u32>]) -> Result<(), String> {
        let mut repairs = Vec::new();
        for (i, joint) in self.joints[..self.mesh_joints].iter().enumerate() {
            if !joint.bind_length {
                continue;
            }
            let Some(id) = declared[i].filter(|&p| p != 0 && p != joint.crc) else {
                continue;
            };
            let Some(&parent) = self.by_crc.get(&id) else {
                return Err(format!("missing animation parent {id:08x}"));
            };
            if joint.parent == Some(parent) {
                continue;
            }
            let Some(anchor) = self.chain(parent).find(|&p| p < self.mesh_joints) else {
                continue;
            };
            let ancestor = self.chain(i).skip(1).find(|&p| {
                p == anchor
                    || declared[p].is_some()
                    || self.joints[p].bind_length
                    || self.joints[p].scale_translation
            });
            // A mesh can hang a thigh beside the pelvis. When the bank
            // parents one body joint to its mesh sibling, restore that link,
            // unless skeleton files disagree and would tie the joints in a
            // loop, or the link could not hold the mesh at rest.
            let skipped = self.joints[parent].bind_length
                && joint.parent.is_some()
                && joint.parent == self.joints[parent].parent
                && !std::iter::successors(Some(parent), |&p| {
                    self.by_crc.get(&declared.get(p).copied().flatten()?).copied()
                })
                .take(MAX_JOINTS)
                .any(|p| p == i)
                && bind_under(&self.joints[parent].inverse, &actor.bones[i].world.elements).is_some();
            if ancestor == Some(anchor) || skipped {
                repairs.push((i, parent));
            }
        }
        if repairs.is_empty() {
            return Ok(());
        }
        let mut inserted = [false; MAX_JOINTS];
        for (i, parent) in repairs {
            for p in self.chain(parent).take_while(|&p| p >= self.mesh_joints) {
                inserted[p] = true;
            }
            self.joints[i].parent = Some(parent);
        }
        self.sort_joints()?;
        for &i in &self.order {
            let Some(p) = self.joints[i].parent else { continue };
            let inverse = self.joints[p].inverse;
            let joint = &mut self.joints[i];
            if inserted[i] {
                // Inserted pivots follow the same length and stride rules
                // as mesh joints. Leave unrelated virtual sockets alone.
                joint.bind_length = bfe_content::actor::BIND_LENGTH
                    .iter()
                    .any(|name| zero_hash::crc(name) == joint.crc);
                joint.scale_translation = joint.crc == zero_hash::crc("bone_root");
                let length = joint.bind.rotation.length_sq();
                if length == 0. || !length.is_finite() {
                    return Err(format!("invalid bind rotation for joint {:08x}", joint.crc));
                }
                joint.bind.rotation.normalize();
                let mut local = Matrix4::default();
                local.compose(&joint.bind.position, &joint.bind.rotation, &joint.scale);
                joint.inverse = *local.invert().multiply(&inverse);
            } else if i < self.mesh_joints && actor.bones[i].parent != p as f64 {
                // Reject a link that would silently move the mesh at rest.
                let (local, scale) = bind_under(&inverse, &actor.bones[i].world.elements)
                    .ok_or_else(|| format!("cannot preserve bind of {}", actor.bones[i].name))?;
                joint.bind = local;
                joint.scale = scale;
            }
        }
        Ok(())
    }

    fn sort_joints(&mut self) -> Result<(), String> {
        self.order.clear();
        // Store one link per child. Visiting each edge once also handles a
        // skeleton whose parents are all listed after their children.
        let mut children = vec![Vec::new(); self.joints.len()];
        for (i, joint) in self.joints.iter().enumerate() {
            if let Some(parent) = joint.parent {
                children
                    .get_mut(parent)
                    .ok_or("absent parent in character skeleton")?
                    .push(i);
            } else {
                self.order.push(i);
            }
        }
        let mut next = 0;
        while next < self.order.len() {
            self.order.extend_from_slice(&children[self.order[next]]);
            next += 1;
        }
        if self.order.len() != self.joints.len() {
            return Err("cycle in character skeleton".into());
        }
        Ok(())
    }

    fn bind_layers(&mut self, actor: &Actor) {
        self.root = self.joint("bone_root");
        self.thighs = ["bone_l_thigh", "bone_r_thigh"].map(|n| self.joint(n));
        let mesh = |name| self.joint(name).filter(|&i| i < self.mesh_joints);
        let head = mesh("bone_head");
        let socket = actor.attach.as_deref().and_then(|name| self.joint(name));
        let arms = [
            mesh("bone_l_hand").or_else(|| mesh("bone_l_upperarm")),
            mesh("bone_r_hand").or_else(|| mesh("bone_r_upperarm")),
        ];
        let targets = [head, arms[0], arms[1], socket.filter(|&i| i < self.mesh_joints)];
        let pelvis = self.joint("bone_pelvis");
        let reaches = |i, child| self.chain(child).any(|j| i == j);
        // Animation-only joints can carry a split, but only when they
        // actually drive the arms and head. A partial mesh can also have
        // just a real spine with no named hands or head.
        let split = |&i: &usize| {
            self.joints[i].parent.is_some()
                && Some(i) != self.root
                && Some(i) != pelvis
                && (i < self.mesh_joints || targets.iter().any(Option::is_some))
                && targets.iter().flatten().all(|&t| reaches(i, t))
                && !self.thighs.iter().flatten().any(|&t| reaches(i, t))
        };
        let aim = head.zip(socket).and_then(|(h, s)| {
            self.chain(h).find(|&i| split(&i) && reaches(i, s))
        });
        let torso = self.joint("bone_a_spine").filter(split)
            .or_else(|| {
                let upper = targets.into_iter().flatten().next()?;
                self.chain(upper).find(|&i| {
                    split(&i) && self.joints[i].parent.is_some_and(|p| {
                        self.thighs.iter().flatten().any(|&t| reaches(p, t))
                    })
                })
            })
            .or(aim);
        let neck = self.joint("bone_neck").filter(|&i| {
            head.map_or(i < self.mesh_joints, |h| reaches(i, h))
        });
        if let Some(pivot) = aim {
            let on_path = |name| self.joint(name).filter(|&i| split(&i) && reaches(i, pivot));
            let spine_a = on_path("bone_a_spine");
            let spine_b = on_path("bone_b_spine");
            let ribcage = on_path("bone_ribcage");
            self.spine = if spine_a.is_some() && spine_b.is_some() && ribcage.is_some() {
                [spine_a, spine_b, ribcage]
            } else if let (Some(mid), Some(rib)) = (
                on_path("bone_abdomen").or_else(|| on_path("bone_spine")).or(spine_b), ribcage,
            ) {
                [None, Some(mid), Some(rib)]
            } else {
                [None, None, aim]
            };
        }
        self.aim = aim;
        self.head_chain = [neck, head];
        self.torso = torso;
        self.upper = vec![false; self.joints.len()];
        for &i in &self.order {
            self.upper[i] =
                Some(i) == torso || self.joints[i].parent.is_some_and(|p| self.upper[p]);
        }
    }
}
#[derive(Clone, Copy)]
pub enum Mask<'a> {
    All,
    Moving,
    Upper(&'a [bool]),
    Over(&'a Clip),
}
pub struct Clip {
    pub crc: u32,
    pub bank: usize,
    pub frames: usize,
    pub fps: f64,
    pub root_motion: bool,
    pub speed: f64,
    /// Factor from the gait bank's authored stride to the drawn mesh.
    pub stride_scale: f64,
    /// Horizontal displacement of the authored root over one cycle.
    pub travel: [f64; 2],
    /// The body joint of a clip without the travel mark that carries the body away all the same: where it
    /// begins and the level way it goes.
    carries: Option<(usize, Vector3, [f64; 2])>,
    pub tracks: Vec<usize>,
    /// How much farther than the body's usual sphere this clip takes it (metres), as authored and as a throw
    /// that turns the body about its pelvis. Zero until measured (`Character::measure`).
    pub reach: [f64; 2],
    channels: Vec<Channel>,
    samples: Rc<[f32]>,
    offset: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Absent,
    Constant,
    Moving,
}

impl Clip {
    pub fn duration(&self) -> f64 {
        self.frames.saturating_sub(1) as f64 / self.fps
    }
    fn read(
        archive: &Archive,
        rig: &Rig,
        desc: &Value,
        bank: usize,
        stride_scale: f64,
    ) -> Result<Self, String> {
        let id = crc(field(desc, "crc"))?;
        let frames = index(desc, "frames")?;
        let offset = index(desc, "offset")?;
        let mut tracks = Vec::new();
        for t in array(desc, "tracks") {
            let h = crc(t.as_str().ok_or("invalid animation joint")?)?;
            tracks.push(
                *rig.by_crc
                    .get(&h)
                    .ok_or_else(|| format!("clip {id:08x} has unbound joint {h:08x}"))?,
            );
        }
        let extent = tracks
            .len()
            .checked_mul(frames)
            .and_then(|n| n.checked_mul(7))
            .and_then(|n| n.checked_add(offset));
        if frames == 0 || extent.is_none_or(|end| end > archive.samples.len()) {
            return Err(format!("invalid sample extent for {id:08x}"));
        }
        let root_motion = index(desc, "flags")? & 1 != 0;
        let mut clip = Self {
            crc: id,
            bank,
            frames,
            fps: archive.fps,
            root_motion,
            speed: 0.,
            stride_scale,
            travel: [0.; 2],
            carries: None,
            tracks,
            reach: [0.; 2],
            channels: vec![Channel::Absent; rig.joints.len()],
            samples: archive.samples.clone(),
            offset,
        };
        for (track, &joint) in clip.tracks.iter().enumerate() {
            let start = offset + track * frames * 7;
            let keys = &clip.samples[start..start + frames * 7];
            let first = &keys[..7];
            let moves = keys.as_chunks::<7>().0.iter().skip(1).any(|k| {
                // q and -q describe the same orientation.
                let sign = if first[..4].iter().zip(k).map(|(a, b)| a * b).sum::<f32>() < 0. {
                    -1.
                } else {
                    1.
                };
                (0..4).any(|i| (first[i] - sign * k[i]).abs() > 1e-5)
                    || (4..7).any(|i| (first[i] - k[i]).abs() > 1e-5)
            });
            clip.channels[joint] = if moves {
                Channel::Moving
            } else {
                Channel::Constant
            };
        }
        if let Some(root) = rig
            .joint("DummyRoot")
            .and_then(|r| clip.tracks.iter().position(|&i| i == r))
            .filter(|_| root_motion && frames > 1)
        {
            let first = clip.key(root, 0).position;
            let last = clip.key(root, frames - 1).position;
            clip.travel = [last.x - first.x, last.z - first.z];
            clip.speed = v8math::hypot(clip.travel[0], clip.travel[1]) / clip.duration();
        }
        if let Some((body, track)) = rig
            .joint("bone_root")
            .and_then(|b| Some((b, clip.tracks.iter().position(|&i| i == b)?)))
            .filter(|_| !root_motion)
        {
            let first = clip.key(track, 0).position;
            let last = clip.key(track, frames - 1).position;
            let way = [last.x - first.x, last.z - first.z];
            let far = v8math::hypot(way[0], way[1]);
            // A body that falls over or leans ends no farther away than it stood high.
            if far > first.y.abs() {
                clip.carries = Some((body, first, way.map(|w| w / far)));
            }
        }
        Ok(clip)
    }
    fn key(&self, track: usize, frame: usize) -> Local {
        let i = self.offset + 7 * (track * self.frames + frame);
        let d = &self.samples[i..i + 7];
        Local {
            position: Vector3::new(d[4] as f64, d[5] as f64, d[6] as f64),
            rotation: Quaternion::new(d[0] as f64, d[1] as f64, d[2] as f64, d[3] as f64),
        }
    }
    fn owns(&self, joint: usize, mask: Mask) -> bool {
        match mask {
            Mask::All => true,
            Mask::Upper(joints) => joints[joint],
            Mask::Moving => self.channels[joint] == Channel::Moving,
            // A constant channel may hold an upper joint in position. Only
            // defer it when the accompanying lower clip actually moves it.
            Mask::Over(lower) => {
                self.channels[joint] == Channel::Moving || lower.channels[joint] != Channel::Moving
            }
        }
    }
    /// A named gait may supply only the arms. Check the bound leg channels.
    pub fn moves_legs(&self, rig: &Rig) -> bool {
        rig.thighs == [None; 2]
            || self.tracks.iter().any(|&joint| {
                self.channels[joint] == Channel::Moving
                    && std::iter::successors(Some(joint), |&i| rig.joints[i].parent)
                        .any(|i| rig.thighs.contains(&Some(i)))
            })
    }
    /// Whether the clip has any channel of the legs at all (a thigh or a joint below one), moving or not. A
    /// weapon stance's idle and alert clips carry the upper body and the root only: the legs come from the
    /// parent stance. A rig without thighs counts as having them.
    pub fn binds_legs(&self, rig: &Rig) -> bool {
        rig.thighs == [None; 2]
            || self.tracks.iter().any(|&joint| {
                std::iter::successors(Some(joint), |&i| rig.joints[i].parent)
                    .any(|i| rig.thighs.contains(&Some(i)))
            })
    }
    pub fn applied_tracks(&self, mask: Mask) -> usize {
        self.tracks.iter().filter(|&&j| self.owns(j, mask)).count()
    }
    pub fn apply(&self, rig: &Rig, time: f64, repeat: bool, mask: Mask, local: &mut [Local]) {
        let span = (self.frames - 1) as f64;
        let frame = if repeat && span > 0. {
            (time * self.fps).rem_euclid(span)
        } else {
            (time * self.fps).clamp(0., span)
        };
        let start = frame.floor() as usize;
        let end = (start + 1).min(self.frames - 1);
        for (track, &i) in self.tracks.iter().enumerate() {
            if !self.owns(i, mask) {
                continue;
            }
            let mut p = self.key(track, start);
            let b = self.key(track, end);
            p.rotation.slerp(&b.rotation, frame.fract());
            p.rotation.normalize();
            p.position.lerp(&b.position, frame.fract());
            self.settle(rig, i, &mut p);
            local[i] = p;
        }
    }
    /// What of a track's place the body takes.
    fn settle(&self, rig: &Rig, i: usize, p: &mut Local) {
        let j = &rig.joints[i];
        // The soldier's own place carries him: the clip's travel comes off.
        if let Some((_, from, way)) = self.carries.filter(|c| c.0 == i) {
            let gone = (p.position.x - from.x) * way[0] + (p.position.z - from.z) * way[1];
            p.position.x -= gone * way[0];
            p.position.z -= gone * way[1];
        }
        if j.bind_length {
            p.position = j.bind.position;
        }
        if j.scale_translation {
            p.position.multiply_scalar(rig.root_scale);
        }
        if self.root_motion && j.parent.is_none() {
            p.position.x = j.bind.position.x;
            p.position.z = j.bind.position.z;
        }
    }
}
pub struct Character {
    pub rig: Rig,
    pub clips: Vec<Clip>,
    pub banks: Vec<String>,
    by_clip: HashMap<(usize, u32), usize>,
    combo_banks: HashSet<String>,
}
impl Character {
    pub fn named_clip(&self, name: &str) -> Option<usize> {
        let id = zero_hash::crc(name);
        (0..self.banks.len()).find_map(|bank| self.by_clip.get(&(bank, id)).copied())
    }
    pub fn clip(&self, bank: &str, id: u32) -> Option<usize> {
        let b = self
            .banks
            .iter()
            .position(|name| name.eq_ignore_ascii_case(bank))?;
        self.by_clip.get(&(b, id)).copied()
    }
    /// Resolve one action from the equipped weapon's bank-qualified binding.
    pub fn weapon_clip(&self, binding: &Value, action: &str) -> Result<usize, String> {
        let timing = binding
            .get("clipTiming")
            .and_then(|v| v.get(action))
            .ok_or_else(|| format!("missing weapon clip timing for {action}"))?;
        let bank = field(timing, "bank");
        let id = crc(field(timing, "crc"))?;
        let index = self
            .clip(bank, id)
            .ok_or_else(|| format!("missing weapon clip {action} in bank {bank}"))?;
        let clip = &self.clips[index];
        if timing.get("frames").and_then(Value::as_f64) != Some(clip.frames as f64)
            || timing.get("fps").and_then(Value::as_f64) != Some(clip.fps)
        {
            return Err(format!(
                "weapon clip timing differs from {bank}/{id:08x} for {action}"
            ));
        }
        Ok(index)
    }
    pub fn bind(
        name: &str,
        def: &Value,
        banks: &[String],
        actor: &Actor,
        side: &Archive,
        common: &Archive,
    ) -> Result<Self, String> {
        let package = side
            .meta
            .get("packages")
            .and_then(|p| p.get(&zero_hash::fnv1a_hex(name)))
            .unwrap_or(&Value::Null);
        let prop = |name: &str| {
            def.get(name).and_then(Value::as_str).or_else(|| {
                array(def, "properties")
                    .iter()
                    .filter_map(Value::as_array)
                    .find_map(|r| {
                        (r.first()?.as_str()?.eq_ignore_ascii_case(name))
                            .then(|| r.get(1)?.as_str())
                            .flatten()
                    })
            })
        };
        let root_scale = prop("SkeletonRootScale")
            .and_then(|v| v.parse().ok())
            .or_else(|| def.get("SkeletonRootScale").and_then(Value::as_f64))
            .unwrap_or(1.);
        check_joints(actor.bones.len())?;
        let mut rig = Rig::from_mesh(actor, root_scale);
        // A package can also contain a reduced skeleton which skips
        // shoulders and spine joints. Prefer the declared full body rig.
        let named = ["SkeletonName", "AnimationName"].into_iter().filter_map(prop)
            .find_map(|name| {
                [side, common].into_iter().find_map(|archive| {
                    archive.meta.get("skeletons")?.swbf2_field(name)
                })
            });
        let mut rigs: Vec<_> = named.into_iter().chain(
            array(package, "skeletons")
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|name| side.meta.get("skeletons")?.get(name)),
        ).collect();
        let mut bank_sources = Vec::with_capacity(banks.len());
        // The content loader lists banks in overlay order. A pose chooses the
        // highest-priority matching layer first, including the unit's own sockets.
        for name in banks.iter().rev() {
            let (archive, key) = [side, common]
                .into_iter()
                .find_map(|a| {
                    let bank = a
                        .meta
                        .get("banks")?
                        .as_object()?
                        .keys()
                        .find(|key| key.eq_ignore_ascii_case(name))?;
                    Some((a, bank))
                })
                .ok_or_else(|| format!("absent animation bank {name}"))?;
            let skeleton = archive.meta.get("skeletons").and_then(|s| s.get(key));
            rigs.extend(skeleton);
            bank_sources.push((archive, key.to_owned(), skeleton));
        }
        rig.extend(actor, &rigs)?;
        rig.bind_layers(actor);
        let mut result = Self {
            rig,
            clips: Vec::new(),
            banks: Vec::new(),
            by_clip: HashMap::new(),
            combo_banks: stance::combo_banks(def),
        };
        for (archive, name, skeleton) in bank_sources {
            let bank = result.banks.len();
            let stride_scale = skeleton.map_or(root_scale, |s| result.rig.bank_stride_scale(s));
            let record = archive
                .meta
                .get("banks")
                .and_then(|b| b.get(&name))
                .ok_or_else(|| format!("absent animation bank {name}"))?;
            for d in array(record, "clips") {
                let c = Clip::read(archive, &result.rig, d, bank, stride_scale)
                    .map_err(|e| format!("{name}: {e}"))?;
                result
                    .by_clip
                    .entry((bank, c.crc))
                    .or_insert(result.clips.len());
                result.clips.push(c);
            }
            result.banks.push(name);
        }
        Ok(result)
    }
}

impl Character {
    /// Each joint's place at rest, the mesh's own where it has one.
    pub fn rest(&self) -> Vec<Matrix4> {
        let mut world = vec![Matrix4::default(); self.rig.joints.len()];
        for &i in &self.rig.order {
            let joint = &self.rig.joints[i];
            world[i] = if i < self.rig.mesh_joints { *joint.inverse.clone().invert() } else { joint.under(&joint.bind, &world) };
        }
        world
    }

    /// Fill every clip's `reach`: what a sphere of `radius` about `centre` (over the body's feet) lacks to hold
    /// `flesh`. What is `worn` at a joint, by how far it reaches from there, counts for a throw only.
    pub fn measure(&mut self, flesh: &Flesh, worn: &[(usize, f64)], centre: Vector3, radius: f64) {
        let Self { rig, clips, .. } = self;
        let Some(pivot) = rig.root.or_else(|| rig.order.first().copied()) else { return };
        let mut loaded = flesh.clone();
        for &(joint, arm) in worn {
            loaded.wear(joint, arm);
        }
        let turned = |flesh: &Flesh, lengths: &[f64]| flesh.turned(pivot, |i| rig.joints[i].parent, lengths);
        let usual = [flesh, &loaded].map(|f| turned(f, &[]));
        let mut lengths = vec![0.; rig.joints.len()];
        let mut world = vec![Matrix4::default(); rig.joints.len()];
        let mut local = vec![Local::default(); rig.joints.len()];
        let mut line: Vec<_> = rig.chain(pivot).collect();
        line.reverse();
        for clip in clips {
            // Most bones keep their own length whatever the clip says.
            lengths.fill(0.);
            let mut longer = false;
            for (track, &i) in clip.tracks.iter().enumerate() {
                let joint = &rig.joints[i];
                if i == pivot || joint.bind_length || joint.parent.is_none() {
                    continue;
                }
                for frame in 0..clip.frames {
                    lengths[i] = js_max(lengths[i], clip.key(track, frame).position.length());
                }
                longer |= lengths[i] > joint.bind.position.length() + 1e-3;
            }
            let [bare, loaded] = if longer { [flesh, &loaded].map(|f| turned(f, &lengths)) } else { usual };
            // The pelvis's way bounds the whole body's: most clips keep it near the feet and need no closer look.
            let mut lead = 0.;
            for frame in 0..clip.frames {
                clip.pose_line(rig, frame, &line, &mut local, &mut world);
                let mut at = Vector3::default();
                at.set_from_matrix_position(&world[pivot]);
                lead = js_max(lead, at.distance_to(&centre));
            }
            clip.reach = [0., extra(lead + loaded, radius)];
            if lead + bare <= radius {
                continue;
            }
            let mut most = 0.;
            for frame in 0..clip.frames {
                clip.pose_line(rig, frame, &rig.order, &mut local, &mut world);
                most = js_max(most, flesh.farthest(&world, &centre));
            }
            clip.reach[0] = extra(most, radius);
        }
    }
}

impl Clip {
    /// Place `joints`, each after its parent, as key `frame` has them with the body's feet at the origin.
    fn pose_line(&self, rig: &Rig, frame: usize, joints: &[usize], local: &mut [Local], world: &mut [Matrix4]) {
        for &i in joints {
            local[i] = rig.joints[i].bind;
        }
        for (track, &i) in self.tracks.iter().enumerate().filter(|(_, i)| joints.contains(i)) {
            local[i] = self.key(track, frame);
            self.settle(rig, i, &mut local[i]);
        }
        for &i in joints {
            world[i] = rig.joints[i].under(&local[i], world);
        }
    }

    /// Bind the authored tracks to the fixed-world pose accumulator. Keep its
    /// sample format and per-joint ownership independent of a display clock.
    pub fn simulation_clip(&self) -> crate::Clip {
        let count = self.frames * self.tracks.len() * 7;
        crate::Clip {
            frames: self.frames,
            fps: self.fps,
            root_motion: self.root_motion,
            tracks: self.tracks.iter().map(|&i| i as i32).collect(),
            data: self.samples[self.offset..self.offset + count].to_vec(),
        }
    }

    pub fn owns_joint(&self, joint: usize, mask: Mask) -> bool {
        self.owns(joint, mask)
    }
}

impl Joint {
    /// Position from a sampled track after applying the character's bind rules.
    pub fn animated_position(&self, mut position: Vector3, root_scale: f64) -> Vector3 {
        if self.bind_length {
            return self.bind.position;
        }
        if self.scale_translation {
            position.multiply_scalar(root_scale);
        }
        position
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_travel_uses_the_simulation_length_on_a_two_frame_clip() {
        let root = zero_hash::crc("DummyRoot");
        let rig = Rig {
            joints: vec![Joint {
                crc: root,
                parent: None,
                bind: Local::default(),
                scale: Vector3::new(1., 1., 1.),
                inverse: Matrix4::default(),
                bind_length: false,
                scale_translation: false,
            }],
            order: vec![0],
            mesh_joints: 1,
            root_scale: 1.,
            root: None,
            aim: None,
            spine: [None; 3],
            head_chain: [None; 2],
            torso: None,
            thighs: [None; 2],
            upper: vec![false],
            by_crc: HashMap::from([(root, 0)]),
        };
        let meta = bfe_content::json::parse(r#"{"fps":1}"#).unwrap();
        let mut bytes = Vec::new();
        for value in [0_f32, 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 1., 9., 5.] {
            bytes.extend(value.to_le_bytes());
        }
        let archive = Archive::new(&meta, &bytes).unwrap();
        let desc = bfe_content::json::parse(&format!(
            r#"{{"crc":"01","frames":2,"flags":1,"offset":0,"tracks":["{root:08x}"]}}"#
        ))
        .unwrap();
        let clip = Clip::read(&archive, &rig, &desc, 0, 1.).unwrap();
        // Horizontal travel of (1,5) for one second, after V8's scale and square root.
        assert_eq!(clip.speed.to_bits(), 0x4014_6565_5f12_2ff7);
    }

    #[test]
    fn a_body_stays_at_its_soldiers_place_when_an_unmarked_clip_carries_it_away() {
        let names = ["DummyRoot", "bone_root"].map(zero_hash::crc);
        let joint = |crc, parent, scale_translation| Joint {
            crc,
            parent,
            bind: Local::default(),
            scale: Vector3::new(1., 1., 1.),
            inverse: Matrix4::default(),
            bind_length: false,
            scale_translation,
        };
        let rig = Rig {
            joints: vec![joint(names[0], None, false), joint(names[1], Some(0), true)],
            order: vec![0, 1],
            mesh_joints: 2,
            root_scale: 1.,
            root: Some(1),
            aim: None,
            spine: [None; 3],
            head_chain: [None; 2],
            torso: None,
            thighs: [None; 2],
            upper: vec![false; 2],
            by_crc: HashMap::from([(names[0], 0), (names[1], 1)]),
        };
        let meta = bfe_content::json::parse(r#"{"fps":1}"#).unwrap();
        // The body's place in each of three keys; the root above it stands still.
        let place = |keys: [[f32; 3]; 3], flags: u32, time: f64| {
            let mut bytes = Vec::new();
            for at in [[[0_f32; 3]; 3], keys].concat() {
                for value in [0., 0., 0., 1., at[0], at[1], at[2]] {
                    bytes.extend(value.to_le_bytes());
                }
            }
            let archive = Archive::new(&meta, &bytes).unwrap();
            let desc = bfe_content::json::parse(&format!(
                r#"{{"crc":"01","frames":3,"flags":{flags},"offset":0,"tracks":["{:08x}","{:08x}"]}}"#,
                names[0], names[1]
            ))
            .unwrap();
            let clip = Clip::read(&archive, &rig, &desc, 0, 1.).unwrap();
            let mut local = [Local::default(); 2];
            clip.apply(&rig, time, false, Mask::All, &mut local);
            assert_eq!(clip.speed, 0., "what the clip does to the pace of the feet is as it was");
            let p = local[1].position;
            [p.x, p.y, p.z]
        };
        // A roll that takes the body 5 m forward. Its dip and its sway to the side stay.
        let roll = [[0., 1., 0.25], [0.125, 0.5, 4.], [0., 0.75, 5.25]];
        assert_eq!(place(roll, 0, 0.), [0., 1., 0.25]);
        assert_eq!(place(roll, 0, 1.), [0.125, 0.5, 0.25]);
        assert_eq!(place(roll, 0, 2.), [0., 0.75, 0.25]);
        // The same the other way about, and between two keys.
        let back = roll.map(|[x, y, z]| [x, y, -z]);
        assert_eq!(place(back, 0, 1.5), [0.0625, 0.625, -0.25]);
        // Backward and to the side at once: all of the way comes off.
        let aside = [[0., 1., 0.], [1.5, 0.5, -2.], [3., 0.75, -4.]];
        assert!(place(aside, 0, 2.).iter().zip([0., 0.75, 0.]).all(|(a, b)| (a - b).abs() < 1e-9));
        // A body that falls over goes no farther than it stood high: drawn as it is.
        let fall = [[0., 1., 0.], [0., 0.75, 0.5], [0., 0.25, 1.]];
        assert_eq!(place(fall, 0, 2.), [0., 0.25, 1.]);
        // A clip with the travel mark keeps its body as it is: its root's travel is what comes off.
        assert_eq!(place(roll, 1, 1.), [0.125, 0.5, 4.]);
    }
}
