//! Display animation. Clip names and weapon banks are
//! resolved at load; a frame only reads numeric handles and reuses its poses.
//! The same sampler and transform tree serve the world's rider and gun rigs.

//! SoldierAnimator carries the legs relative to facing. At rest they stay
//! planted until a posture's turn limit starts an authored step; in motion
//! they ease toward travel, keeping the forward/backward gait hysteresis.
//! Alert rifle layers turn the torso onto the aim, while relaxed layers let
//! the weapon follow the legs and turn only the neck and head.
//!
//! Lower-body layers set timing in the rifle bank. Each upper-body layer
//! samples its bank's corresponding clip at that same phase, except idles
//! keep their real-time clock. Weapon actions replace the upper body, or the
//! whole body while standing still. Only root and weapon hardpoints accept
//! authored translations; other joints retain their own bind lengths.
//!
use crate::rig::skeleton::Skeleton;
use crate::{js_max as max, js_min as min, reach::Flesh, Clip, Pose};
use three::{Matrix4, NodeId, Quaternion, TransformNode, TransformTree, Vector3};
use v8math::{atan2, cos, hypot, pow, sin};

pub const NONE: usize = usize::MAX;
pub const IDLE: usize = 0;
pub const WALK: usize = 1;
pub const RUN: usize = 2;
pub const WALK_BACK: usize = 3;
pub const RUN_BACK: usize = 4;
pub const TURN_LEFT: usize = 5;
pub const TURN_RIGHT: usize = 6;
pub const WALK_LEFT: usize = 7;
pub const WALK_RIGHT: usize = 8;
pub const STAND: usize = 0;
pub const PRONE: usize = 2;

/// Clip plus the locomotion metadata prepared by src/anim.js Clip.
pub struct DisplayClip {
    pub sample: Clip,
    pub duration: f64,
    pub speed: f64,
    pub idle: bool,
}

// Tables::fling.
const FLY_LEFT: usize = 0;
const FLY_RIGHT: usize = 1;
const FLAIL: usize = 2;
const TUMBLE: usize = 3;
const GET_UP: usize = 5;
/// How long the pose of the push itself shows before he flails (seconds).
const FLYING: f64 = 0.3;

/// SoldierAnimator's named tables, resolved once by the content host.
/// An absent clip is NONE, including absent optional transition clips.
pub struct Tables {
    pub sets: [[usize; 9]; 3],
    pub alert: [usize; 9],
    pub transitions: [[usize; 3]; 3],
    pub jump: usize,
    pub fall: usize,
    pub land_soft: usize,
    pub land_hard: usize,
    pub dive: usize,
    pub jet: usize,
    /// Front/back, then flying/bounce/land/rest.
    pub thrown: [[usize; 4]; 2],
    /// The rest of a throw: FLY_LEFT, FLY_RIGHT, FLAIL, then tumble and get-up, front and back.
    pub fling: [usize; 7],
    /// [bank][base clip]. Missing bank clips already borrow the base clip.
    pub upper: Vec<Vec<usize>>,
}

/// The visual soldier state consumed by SoldierAnimator.updatePose.
#[derive(Clone, Copy, Default)]
pub struct SoldierState {
    pub yaw: f64,
    pub pitch: f64,
    pub velocity: Vector3,
    pub posture: usize,
    /// 0 grounded, 1 jump, 2 fall, 3 thrown, 4 jet.
    pub air: u32,
    pub dive: f64,
    pub dive_time: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Loco,
    Dive,
    Jet,
    Thrown,
    ThrownRest,
    ThrownLand,
    Tumble,
    GetUp,
    Dead,
    Jump,
    Fall,
    LandSoft,
    LandHard,
    Transition,
    Fidget,
}

#[derive(Clone, Copy)]
pub struct Gunning {
    pub clip: usize,
    pub pitch: f64,
    pub turn: f64,
    pub time: Option<f64>,
    pub seat: Option<Quaternion>,
}

#[derive(Clone, Copy)]
struct Layer {
    clip: usize,
    time: f64,
    weight: f64,
    looping: bool,
    rate: f64,
}

/// The reload slot in the soldier's weapon action table.
pub const RELOAD: u32 = 0;

/// Whether a jump, a fall or a prone transition cut into a reload.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    No,
    /// It gives way to that move's own pose.
    Held,
    /// It started over on the ground and plays to its end, though its weapon may be ready sooner.
    Replayed,
}

#[derive(Clone, Copy)]
struct WeaponLayer {
    clip: usize,
    action: u32,
    time: f64,
    weight: f64,
    blend: f64,
    stopping: bool,
    cut: Cut,
    // A clip borrowed from the standing posture (a crouched throw): it
    // plays on the whole body while the soldier stands still.
    whole: bool,
}

/// An actor's complete body hierarchy. Children such as weapon hardpoints
/// can be registered in this tree and receive the same native world walk.
pub struct DisplayRig {
    pub tree: TransformTree,
    pub root: NodeId,
    pub body: NodeId,
    pub bones: Vec<NodeId>,
    parent: NodeId,
    root_bone: usize,
    /// bone_root, the pelvis: a thrown soldier somersaults about it. The root bone is at his feet.
    spin_bone: usize,
    root_bind: Vector3,
    bind_lengths: Vec<(usize, Vector3)>,
    upper: Vec<usize>,
    head: [Option<usize>; 2],
    spine: [Option<usize>; 3],
}

impl DisplayRig {
    /// buildActor's root, body, and bones. Bone zero is reparented to the
    /// body even when the source model supplied another parent for it.
    pub fn new(skeleton: &Skeleton) -> Self {
        let mut tree = TransformTree::new();
        let root = tree.add_node(TransformNode::default());
        let body = tree.add_node(TransformNode::default());
        // buildActor's body node never changes its local bind transform.
        // Its world matrix still follows the animated root every frame.
        tree.node_mut(body).update_matrix();
        tree.node_mut(body).matrix_auto_update = false;
        tree.add_child(root, body);
        let bones: Vec<_> = skeleton
            .bind
            .iter()
            .map(|b| tree.add_node(b.clone()))
            .collect();
        for i in 0..bones.len() {
            let p = skeleton.parents[i];
            if p >= 0 {
                tree.add_child(bones[p as usize], bones[i]);
            } else if i == 0 {
                tree.add_child(body, bones[i]);
            }
            // buildActor only hangs bone zero from the body. Other roots
            // stay detached, with their own world chain when queried.
        }
        let index = |name: &str| skeleton.by_name(name);
        let upper = [
            "bone_a_spine",
            "bone_b_spine",
            "bone_ribcage",
            "bone_neck",
            "bone_head",
            "bone_l_clavicle",
            "bone_l_upperarm",
            "bone_l_forearm",
            "bone_l_hand",
            "bone_r_clavicle",
            "bone_r_upperarm",
            "bone_r_forearm",
            "bone_r_hand",
        ]
        .iter()
        .filter_map(|n| index(n))
        .collect();
        let mut bind_lengths = Vec::new();
        for name in [
            "bone_pelvis",
            "bone_a_spine",
            "bone_b_spine",
            "bone_ribcage",
            "bone_neck",
            "bone_head",
        ] {
            if let Some(i) = index(name) {
                bind_lengths.push((i, skeleton.bind_position(i)));
            }
        }
        for side in ["l", "r"] {
            for part in [
                "clavicle", "upperarm", "forearm", "hand", "thigh", "calf", "foot", "toe",
            ] {
                if let Some(i) = index(&format!("bone_{side}_{part}")) {
                    bind_lengths.push((i, skeleton.bind_position(i)));
                }
            }
        }
        let root_bone = index("DummyRoot")
            .or_else(|| skeleton.find_lower("dummyroot"))
            .expect("actor has root bone");
        let spin_bone = index("bone_root")
            .or_else(|| skeleton.find_lower("bone_root"))
            .unwrap_or(root_bone);
        let mut external = TransformNode::default();
        external.matrix_auto_update = false;
        external.children.reserve(1);
        let parent = tree.add_node(external);
        Self {
            tree,
            parent,
            root,
            body,
            bones,
            root_bone,
            spin_bone,
            root_bind: skeleton.bind_position(root_bone),
            bind_lengths,
            upper,
            head: [index("bone_neck"), index("bone_head")],
            spine: [
                index("bone_a_spine"),
                index("bone_b_spine"),
                index("bone_ribcage"),
            ],
        }
    }

    /// A scene or interface parent is a foreign input, never a callback.
    /// Keep its node after the bones so asset bone indices remain stable.
    pub fn set_parent(&mut self, matrix: Option<Matrix4>) -> bool {
        let attached = self.tree.node(self.root).parent.is_some();
        let changed = match matrix {
            Some(m) => {
                let different = !attached
                    || self
                        .tree
                        .node(self.parent)
                        .matrix_world
                        .elements
                        .iter()
                        .zip(m.elements)
                        .any(|(a, b)| a.to_bits() != b.to_bits());
                if !attached {
                    self.tree.add_child(self.parent, self.root);
                }
                let parent = self.tree.node_mut(self.parent);
                parent.matrix = m;
                parent.matrix_world = m;
                different
            }
            None => {
                if attached {
                    self.tree.remove_from_parent(self.root);
                }
                attached
            }
        };
        changed
    }

    fn apply(&mut self, pose: &mut Pose) {
        // Pose.apply's untouched bones retain their previous transform.
        pose.apply_out();
        for i in 0..self.bones.len() {
            if pose.w[i] <= 1e-6 {
                continue;
            }
            let o = i * 7;
            let b = self.tree.node_mut(self.bones[i]);
            b.set_quaternion(
                pose.out[o],
                pose.out[o + 1],
                pose.out[o + 2],
                pose.out[o + 3],
            );
            b.position
                .set(pose.out[o + 4], pose.out[o + 5], pose.out[o + 6]);
        }
    }
}

impl Tables {
    /// The clips a soldier flies with after a blast.
    fn flights(&self) -> [usize; 5] {
        let [front, back] = self.thrown.map(|way| first(way[0], self.fall));
        [front, back, self.fling[FLY_LEFT], self.fling[FLY_RIGHT], self.fling[FLAIL]]
    }

    /// The farthest `flesh` can be from `centre` (over the body's feet) while a blast turns the body about its
    /// pelvis. None for a body without such clips.
    pub fn thrown_reach(&self, skeleton: &Skeleton, clips: &[DisplayClip], flesh: &Flesh, centre: Vector3) -> Option<f64> {
        let mut rig = DisplayRig::new(skeleton);
        let mut pose = Pose::new(rig.bones.len(), rig.root_bone as i32);
        let parent = |i: usize| usize::try_from(skeleton.parents[i]).ok();
        let mut lengths = vec![0.; rig.bones.len()];
        let mut lead = None;
        for clip in self.flights().into_iter().filter_map(|clip| clips.get(clip)) {
            for frame in 0..clip.sample.frames {
                pose.clear();
                pose.add(&clip.sample, frame as f64 / clip.sample.fps, 1., false);
                rig.apply(&mut pose);
                for &(i, bind) in &rig.bind_lengths {
                    rig.tree.node_mut(rig.bones[i]).position = bind;
                }
                rig.tree.update_matrix_world(rig.root, true);
                let at = |i: usize| {
                    let mut p = Vector3::default();
                    p.set_from_matrix_position(&rig.tree.node(rig.bones[i]).matrix_world);
                    p
                };
                lead = Some(max(lead.unwrap_or(0.), at(rig.spin_bone).distance_to(&centre)));
                for (i, length) in lengths.iter_mut().enumerate() {
                    if let Some(p) = parent(i) {
                        *length = max(*length, at(i).distance_to(&at(p)));
                    }
                }
            }
        }
        Some(lead? + flesh.turned(rig.spin_bone, parent, &lengths))
    }
}

/// Persistent SoldierAnimator state. Layers reserve both looping and once
/// forms of every clip, so even a zero-dt burst of gait changes cannot grow it.
pub struct Animator {
    pub time: f64,
    pub facing: f64,
    pub legs: f64,
    pub action: Action,
    pub action_time: f64,
    pub gait: usize,
    pub posture: usize,
    pub alert: f64,
    pub aim_yaw: f64,
    pub aim_pitch: f64,
    /// How much of the aim his head or chest takes: none in the air, all 0.3 s after his landing.
    aim_share: f64,
    pub bank: usize,
    pub gunning: Option<Gunning>,
    action_clip: usize,
    turn: Option<usize>,
    turn_time: f64,
    turn_span: f64,
    airborne: bool,
    died: bool,
    jetted: bool,
    seated: bool,
    air_time: f64,
    dive_legs: f64,
    thrown_way: usize,
    /// The somersault of a throw: its angle and speed in radians, about this axis across his way.
    somersault: f64,
    somersault_rate: f64,
    somersault_axis: [f64; 2],
    upper_bank: usize,
    upper_blend: f64,
    upper_last: Vec<Quaternion>,
    upper_from: Vec<Quaternion>,
    layers: Vec<Layer>,
    weapon: Option<WeaponLayer>,
    pose: Pose,
    upper_pose: Pose,
    weapon_pose: Pose,
}

fn clamp(x: f64, a: f64, b: f64) -> f64 {
    max(a, min(b, x))
}
fn wrap(a: f64) -> f64 {
    atan2(sin(a), cos(a))
}
fn ease(share: f64, dt: f64) -> f64 {
    1.0 - pow(1.0 - share, dt * 30.0)
}
fn smoothstep(x: f64, lo: f64, hi: f64) -> f64 {
    if x <= lo {
        return 0.0;
    }
    if x >= hi {
        return 1.0;
    }
    let x = (x - lo) / (hi - lo);
    x * x * (3.0 - 2.0 * x)
}
fn scaled_rate(clips: &[DisplayClip], clip: usize, speed: f64) -> f64 {
    let authored = if clip == NONE { 0.0 } else { clips[clip].speed };
    clamp(
        ((1.0 - 0.05) * speed) / max(authored.abs(), 0.1) + 0.05,
        0.1,
        2.5,
    )
}
fn add(pose: &mut Pose, clips: &[DisplayClip], clip: usize, time: f64, weight: f64, looping: bool) {
    if clip != NONE && weight > 1e-4 {
        pose.add(&clips[clip].sample, time, weight, looping);
    }
}
fn first(a: usize, b: usize) -> usize {
    if a == NONE {
        b
    } else {
        a
    }
}

impl Animator {
    pub fn new(rig: &DisplayRig, clip_count: usize) -> Self {
        let n = rig.bones.len();
        let mut this = Self {
            time: 0.0,
            facing: 0.0,
            legs: 0.0,
            action: Action::Loco,
            action_time: 0.0,
            gait: IDLE,
            posture: STAND,
            alert: -1.0,
            aim_yaw: 0.0,
            aim_pitch: 0.0,
            aim_share: 1.0,
            bank: 0,
            gunning: None,
            action_clip: NONE,
            turn: None,
            turn_time: 0.0,
            turn_span: 0.0,
            airborne: false,
            died: false,
            jetted: false,
            seated: false,
            air_time: 0.0,
            dive_legs: 0.0,
            thrown_way: 1,
            somersault: 0.0,
            somersault_rate: 0.0,
            somersault_axis: [1.0, 0.0],
            upper_bank: 0,
            upper_blend: 1.0,
            upper_last: rig
                .upper
                .iter()
                .map(|&i| rig.tree.node(rig.bones[i]).quaternion)
                .collect(),
            upper_from: Vec::with_capacity(rig.upper.len()),
            layers: Vec::with_capacity(clip_count * 2),
            weapon: None,
            pose: Pose::new(n, rig.root_bone as i32),
            upper_pose: Pose::new(n, rig.root_bone as i32),
            weapon_pose: Pose::new(n, rig.root_bone as i32),
        };
        this.upper_from.extend_from_slice(&this.upper_last);
        this
    }

    /// Borrow the base blend's clip, seconds, weight and playback rate without
    /// advancing a clock or allocating an inspection copy.
    pub fn base_layers(&self) -> impl Iterator<Item = (usize, f64, f64, f64)> + '_ {
        self.layers
            .iter()
            .map(|layer| (layer.clip, layer.time, layer.weight, layer.rate))
    }

    /// SoldierAnimator.reset deliberately retains gunner and seated state.
    pub fn reset(&mut self, yaw: f64) {
        self.time = 0.0;
        self.facing = yaw;
        self.legs = 0.0;
        self.action = Action::Loco;
        self.action_time = 0.0;
        self.gait = IDLE;
        self.turn = None;
        self.turn_time = 0.0;
        self.turn_span = 0.0;
        self.posture = STAND;
        self.airborne = false;
        self.died = false;
        self.alert = -1.0;
        self.aim_yaw = 0.0;
        self.aim_pitch = 0.0;
        self.aim_share = 1.0;
        self.layers.clear();
        self.weapon = None;
        self.upper_bank = self.bank;
        self.upper_blend = 1.0;
    }

    /// SoldierAnimator.gunner. An explicit time loops; nine-pose samples clamp.
    /// SoldierAnimator.gunner. Explicit held time is distinct from a live
    /// nine-pose seat; retaining that distinction prevents a held body from
    /// advancing its clip while a creature carries it.
    pub fn gunner(&mut self, pose: Option<Gunning>) {
        self.gunning = pose.map(|mut p| {
            p.pitch = clamp(p.pitch, -1.0, 1.0);
            p.turn = clamp(p.turn, -1.0, 1.0);
            p
        });
    }
    /// SoldierAnimator.die; the host resolves direction and fallback once.
    /// SoldierAnimator.die marks death even when a class lacks the clip.
    /// A later thrown state can still take priority over that held death.
    pub fn die(&mut self, clip: usize) {
        // A soldier killed in the air or on the ground from a throw tumbles on to his rest.
        if clip != NONE && !self.flung() {
            self.start(Action::Dead, clip);
        }
        self.died = true;
        self.weapon = None;
    }
    /// SoldierAnimator.setBank; unknown names are resolved to rifle by the host.
    /// SoldierAnimator.setBank drops an active weapon layer on a bank
    /// change. Re-selecting the same bank must leave that layer alone.
    pub fn set_bank(&mut self, bank: usize) {
        if bank != self.bank {
            self.bank = bank;
            self.weapon = None;
        }
    }
    /// SoldierAnimator.weaponAction, with the selected clip already resolved.
    pub fn weapon_action(&mut self, action: u32, clip: usize, shooting: bool, whole: bool) {
        if clip == NONE || self.died {
            return;
        }
        let keep = self.weapon.map_or(0.0, |w| w.weight);
        self.weapon = Some(WeaponLayer {
            clip,
            action,
            time: 0.0,
            weight: keep,
            blend: if shooting { 0.02 } else { 0.5 },
            stopping: false,
            cut: Cut::No,
            whole,
        });
    }
    /// The weapon action under way (a reload, a charge, a shot or a throw),
    /// until its clip ends or it is told to stop.
    pub fn acting(&self) -> Option<u32> {
        self.weapon.filter(|w| !w.stopping).map(|w| w.action)
    }
    /// SoldierAnimator.endWeaponAction accepts any current action with None.
    pub fn end_weapon_action(&mut self, action: Option<u32>) {
        if let Some(w) = self.weapon.as_mut() {
            if action.is_none() || action == Some(w.action) && w.cut == Cut::No {
                w.stopping = true;
            }
        }
    }
    /// SoldierAnimator.fire starts the onset only from a relaxed stance.
    pub fn fire(&mut self) {
        self.alert = if self.alert <= 0.0 { 2.5 } else { 2.0 };
    }
    /// SoldierAnimator.holdAlert sustains a charge without cutting short
    /// the initial alert blend, including a recovered network firing edge.
    pub fn hold_alert(&mut self) {
        self.alert = if self.alert <= 0.0 {
            2.5
        } else {
            max(self.alert, 2.0)
        };
    }

    /// SoldierAnimator.updatePose, including the world-space torso aim. A
    /// caller may accumulate dt for distant actors without advancing twice.
    pub fn update(
        &mut self,
        dt: f64,
        s: &SoldierState,
        rig: &mut DisplayRig,
        t: &Tables,
        clips: &[DisplayClip],
    ) {
        self.time += dt;
        self.action_time += dt;
        self.alert -= dt;
        let airborne = s.air != 0;
        let turned = wrap(s.yaw - self.facing);
        self.facing = s.yaw;
        self.legs = wrap(self.legs - turned);
        self.update_action(dt, s, airborne, t, clips);
        let sn = sin(self.facing);
        let cs = cos(self.facing);
        let left = s.velocity.x * cs - s.velocity.z * sn;
        let forward = s.velocity.x * sn + s.velocity.z * cs;
        match self.action {
            Action::Dive => {
                let entry = smoothstep(self.action_time, 0.0, 0.1);
                self.legs = self.dive_legs
                    + wrap(-s.dive * (core::f64::consts::PI / 2.0) - self.dive_legs) * entry;
                let phase = min(self.action_time / max(s.dive_time, 1e-3), 1.0);
                self.play(
                    self.action_clip,
                    dt,
                    Some(phase * clips[self.action_clip].duration),
                    1.0,
                    clips,
                );
            }
            // Off the ground the whole body turns with the aim, and what turn the legs still had runs out.
            Action::Jump | Action::Fall | Action::Jet => {
                self.legs = wrap(self.legs + turned);
                self.legs -= self.legs * ease(0.25, dt);
                let at = (self.action != Action::Jet).then_some(self.action_time);
                self.play(self.action_clip, dt, at, 1.0, clips);
            }
            Action::LandSoft | Action::LandHard => {
                self.legs = wrap(self.legs + turned);
                self.legs -= self.legs * 0.1 * ease(0.25, dt);
                self.play(self.action_clip, dt, Some(self.action_time), 1.0, clips);
            }
            Action::Thrown => {
                self.legs += wrap(-self.legs) * ease(0.25, dt);
                let flails = self.action_clip == t.fling[FLAIL];
                self.somersault = (self.somersault + self.somersault_rate * dt).rem_euclid(core::f64::consts::TAU);
                self.play(self.action_clip, dt, (!flails).then_some(self.action_time), 1.0, clips);
            }
            Action::Tumble => {
                // He rolls the way he travels, front or back first, and keeps that heading as he slides.
                let speed = hypot(left, forward);
                if speed > 0.1 {
                    let back = if self.thrown_way == 1 { core::f64::consts::PI } else { 0.0 };
                    self.legs = wrap(atan2(left, forward) + back);
                }
                self.play(self.action_clip, dt, None, scaled_rate(clips, self.action_clip, speed), clips);
            }
            Action::GetUp => {
                self.legs += wrap(-self.legs) * ease(0.1, dt);
                self.play(self.action_clip, dt, Some(self.action_time), 1.0, clips);
            }
            Action::Loco => {
                let (gait, legs, rate) = self.pick(left, forward, s.posture, t, clips);
                if gait == IDLE {
                    self.turn_in_place(dt, s.posture, t, clips);
                } else {
                    self.turn = None;
                    let step = wrap(legs - self.legs) * ease(0.25, dt);
                    self.legs += clamp(step, -8.0 * dt, 8.0 * dt);
                }
                self.gait = gait;
                if let Some(turn) = self.turn {
                    self.play(
                        self.clip_for(s.posture, turn, t),
                        dt,
                        Some(self.turn_time),
                        1.0,
                        clips,
                    );
                } else {
                    self.play(self.clip_for(s.posture, gait, t), dt, None, rate, clips);
                }
            }
            _ => self.play(self.action_clip, dt, Some(self.action_time), 1.0, clips),
        }
        self.pose.clear();
        if let Some(g) = self.gunning {
            if let Some(time) = g.time {
                add(&mut self.pose, clips, g.clip, time, 1.0, true);
            } else {
                let fps = clips[g.clip].sample.fps;
                add(
                    &mut self.pose,
                    clips,
                    g.clip,
                    (4.0 + g.turn) / fps,
                    1.0 - g.pitch.abs(),
                    false,
                );
                add(
                    &mut self.pose,
                    clips,
                    g.clip,
                    ((if g.pitch > 0.0 { 7.0 } else { 1.0 }) + g.turn) / fps,
                    g.pitch.abs(),
                    false,
                );
            }
            self.legs = 0.0;
        } else {
            for l in &self.layers {
                add(&mut self.pose, clips, l.clip, l.time, l.weight, l.looping);
            }
        }
        rig.apply(&mut self.pose);
        if self.gunning.is_some() {
            rig.tree.node_mut(rig.bones[rig.root_bone]).position = rig.root_bind;
        }
        if self.action == Action::Thrown && self.somersault != 0.0 && self.gunning.is_none() {
            let (half, [x, z]) = (self.somersault * 0.5, self.somersault_axis);
            let turn = Quaternion::new(sin(half) * x, 0.0, sin(half) * z, cos(half));
            // The game writes this turn over the clip's own.
            rig.tree.node_mut(rig.bones[rig.spin_bone]).copy_quaternion(&turn);
        }
        let seat = self.gunning.and_then(|g| g.seat);
        if let Some(q) = seat {
            rig.tree.node_mut(rig.root).copy_quaternion(&q);
        } else if self.seated {
            rig.tree
                .node_mut(rig.root)
                .set_rotation(0.0, self.facing + self.legs, 0.0, None);
        } else {
            rig.tree
                .node_mut(rig.root)
                .set_rotation_y(self.facing + self.legs);
        }
        self.seated = seat.is_some();
        if self.gunning.is_none() {
            self.overlay_upper(dt, rig, t, clips);
            if self.action != Action::Dive && !self.flung() {
                self.overlay_weapon(dt, rig, clips);
            }
        }
        for &(i, p) in &rig.bind_lengths {
            rig.tree.node_mut(rig.bones[i]).position = p;
        }
        if self.gunning.is_some() || self.action == Action::Dive || self.flung() {
            for (joint, &i) in rig.upper.iter().enumerate() {
                self.upper_last[joint] = rig.tree.node(rig.bones[i]).quaternion;
            }
            return;
        }
        self.aim_upper_body(dt, s, rig);
    }

    /// SoldierAnimator.overlayUpper retargets every fading leg layer. The
    /// upper fade restarts only for a bank change, never for a gait change.
    fn overlay_upper(&mut self, dt: f64, rig: &mut DisplayRig, t: &Tables, clips: &[DisplayClip]) {
        if self.upper_bank != self.bank {
            self.upper_bank = self.bank;
            self.upper_blend = 0.0;
            self.upper_from.copy_from_slice(&self.upper_last);
        }
        self.upper_blend = min(self.upper_blend + dt / 0.15, 1.0);
        self.upper_pose.clear();
        for l in &self.layers {
            let id = t.upper[self.bank][l.clip];
            let c = &clips[id];
            let phase = if clips[l.clip].duration > 0.0 {
                l.time / clips[l.clip].duration
            } else {
                0.0
            };
            add(
                &mut self.upper_pose,
                clips,
                id,
                if c.idle {
                    self.time
                } else {
                    phase * c.duration
                },
                l.weight,
                c.idle || l.looping,
            );
        }
        for (joint, &i) in rig.upper.iter().enumerate() {
            if self.upper_pose.w[i] <= 1e-6 {
                continue;
            }
            let p = &self.upper_pose.q[i * 4..];
            let mut q = Quaternion::new(p[0] as f64, p[1] as f64, p[2] as f64, p[3] as f64);
            q.normalize();
            let b = rig.tree.node_mut(rig.bones[i]);
            b.copy_quaternion(&self.upper_from[joint]);
            b.slerp_quaternion(&q, self.upper_blend);
            self.upper_last[joint] = b.quaternion;
        }
    }

    /// SoldierAnimator.overlayWeapon; standing idle replaces every bone but
    /// DummyRoot. Translation is blended before bind lengths are restored.
    fn overlay_weapon(&mut self, dt: f64, rig: &mut DisplayRig, clips: &[DisplayClip]) {
        let Some(mut w) = self.weapon else {
            return;
        };
        let duration = clips[w.clip].duration;
        let held = (w.action == RELOAD || w.blend < 0.5) && matches!(
            self.action,
            Action::Jump | Action::Fall | Action::LandSoft | Action::LandHard | Action::Transition
        );
        if held {
            // A shot, or an action already ending, is over with the jump.
            w.stopping |= w.action != RELOAD || w.time >= duration;
            if !w.stopping {
                w.cut = Cut::Held;
            }
        } else {
            if w.cut == Cut::Held && !w.stopping {
                w.cut = Cut::Replayed;
                w.time = 0.0;
            }
            w.time += dt;
        }
        let ending = w.stopping || w.time >= duration;
        w.weight += if held {
            -dt / 0.4
        } else if ending {
            -dt / 0.5
        } else {
            dt / max(w.blend, 1e-3)
        };
        w.weight = clamp(w.weight, 0.0, 1.0);
        if ending && w.weight <= 0.0 {
            self.weapon = None;
            return;
        }
        self.weapon = Some(w);
        self.weapon_pose.clear();
        add(
            &mut self.weapon_pose,
            clips,
            w.clip,
            min(w.time, duration),
            1.0,
            false,
        );
        let whole = self.action == Action::Loco
            && self.gait == IDLE
            && self.turn.is_none()
            && (self.posture == STAND || w.whole);
        let count = if whole {
            rig.bones.len()
        } else {
            rig.upper.len()
        };
        for at in 0..count {
            let i = if whole { at } else { rig.upper[at] };
            if whole && i == rig.root_bone {
                continue;
            }
            let weight = self.weapon_pose.w[i] as f64;
            if weight <= 1e-6 {
                continue;
            }
            let p = &self.weapon_pose.q[i * 4..];
            let mut q = Quaternion::new(p[0] as f64, p[1] as f64, p[2] as f64, p[3] as f64);
            q.normalize();
            let p = &self.weapon_pose.t[i * 3..];
            let p = Vector3::new(
                p[0] as f64 / weight,
                p[1] as f64 / weight,
                p[2] as f64 / weight,
            );
            let b = rig.tree.node_mut(rig.bones[i]);
            b.slerp_quaternion(&q, w.weight);
            b.position.lerp(&p, w.weight);
        }
    }

    /// SoldierAnimator.pick preserves both speed and heading hysteresis.
    /// SoldierAnimator.pick keeps separate start/stop and walk/run limits.
    /// Contact-speed noise must not repeatedly restart the authored cycle.
    fn pick(
        &self,
        left: f64,
        forward: f64,
        posture: usize,
        t: &Tables,
        clips: &[DisplayClip],
    ) -> (usize, f64, f64) {
        let speed = hypot(left, forward);
        let idle = if self.gait == IDLE { 0.3 } else { 0.18 };
        if speed < idle {
            return (IDLE, 0.0, 1.0);
        }
        let set = &t.sets[posture];
        let angle = atan2(left, forward);
        let alert = self.alert > 0.0;
        if set[WALK_LEFT] != NONE && set[WALK_RIGHT] != NONE {
            if left.abs() > forward.abs() {
                return if left > 0.0 {
                    (
                        WALK_LEFT,
                        wrap(angle - core::f64::consts::PI / 2.0),
                        scaled_rate(clips, set[WALK_LEFT], left),
                    )
                } else {
                    (
                        WALK_RIGHT,
                        wrap(angle + core::f64::consts::PI / 2.0),
                        scaled_rate(clips, set[WALK_RIGHT], -left),
                    )
                };
            }
            if forward > 0.0 || forward.abs() < left.abs() * 0.1 {
                return (WALK, angle, scaled_rate(clips, set[WALK], speed));
            }
            return (
                WALK_BACK,
                wrap(angle + core::f64::consts::PI),
                scaled_rate(clips, set[WALK_BACK], speed),
            );
        }
        let ft = wrap(angle - self.legs).abs();
        let bt = wrap(angle + core::f64::consts::PI - self.legs).abs();
        let going = self.gait == WALK || self.gait == RUN || (self.gait == IDLE && ft <= bt + 1e-5);
        let lo = if going {
            -1.8849558
        } else if alert {
            -1.8064158
        } else {
            -1.2566371
        };
        let hi = if going {
            1.8849558
        } else if alert {
            1.1780972
        } else {
            1.2566371
        };
        // Rounded angle threshold ported verbatim from SoldierAnimator.gaitFor.
        #[allow(clippy::approx_constant)]
        let ll = if alert { -0.7853982 } else { -1.2566371 };
        let lh = if alert { 0.5497787 } else { 1.2566371 };
        if angle > lo && angle < hi {
            let legs = clamp(angle, ll, lh);
            let run_at = if self.gait == RUN { 5.0 } else { 5.5 };
            if set[RUN] != NONE && speed > run_at {
                return (RUN, legs, scaled_rate(clips, set[RUN], speed));
            }
            return (WALK, legs, scaled_rate(clips, set[WALK], speed));
        }
        let legs = clamp(wrap(angle + core::f64::consts::PI), ll, lh);
        if set[RUN_BACK] != NONE {
            return (RUN_BACK, legs, scaled_rate(clips, set[RUN_BACK], speed));
        }
        (WALK_BACK, legs, scaled_rate(clips, set[WALK_BACK], speed))
    }

    /// SoldierAnimator.clipFor chooses alert rifle clips only where the
    /// standing bank supplies them. Other postures keep their normal cycle.
    fn clip_for(&self, posture: usize, gait: usize, t: &Tables) -> usize {
        let set = if self.alert > 0.0 && posture == STAND {
            &t.alert
        } else {
            &t.sets[posture]
        };
        first(set[gait], set[IDLE])
    }

    /// SoldierAnimator.turnInPlace: the turn's total angle is captured once,
    /// but its clip follows the current posture and alert table each frame.
    /// SoldierAnimator.turnInPlace overshoots the aim a little when a foot
    /// step ends. Snapping straight to zero would change the next turn edge.
    fn turn_in_place(&mut self, dt: f64, posture: usize, t: &Tables, clips: &[DisplayClip]) {
        if self.turn.is_none() {
            // Rounded posture turn thresholds ported verbatim from SoldierAnimator.turnInPlace.
            #[allow(clippy::approx_constant)]
            let (lo, hi) = match posture {
                0 => (-0.7068, 0.3927),
                1 => (-1.1781, 0.3927),
                _ => (-0.4712, 0.4712),
            };
            if self.legs > hi {
                self.turn = Some(TURN_RIGHT);
                self.turn_span = -self.legs - 0.2;
            } else if self.legs < lo {
                self.turn = Some(TURN_LEFT);
                self.turn_span = 0.2 - self.legs;
            } else {
                return;
            }
            self.turn_time = 0.0;
        }
        let c = self.clip_for(posture, self.turn.unwrap(), t);
        // SoldierAnimator.turnInPlace leaves a missing authored turn alone.
        // A turret can rotate a body whose clip bank contains only a 9-pose.
        let Some(clip) = clips.get(c) else {
            self.turn = None;
            return;
        };
        let duration = clip.duration;
        let step = min(dt, duration - self.turn_time);
        self.legs += (self.turn_span / duration) * max(step, 0.0);
        self.turn_time += dt;
        if self.turn_time >= duration {
            self.turn = None;
        }
    }

    /// SoldierAnimator.updateAction. Blast flight takes priority over death;
    /// a jet landing remains soft regardless of its total airborne time.
    fn update_action(
        &mut self,
        dt: f64,
        s: &SoldierState,
        airborne: bool,
        t: &Tables,
        clips: &[DisplayClip],
    ) {
        if s.air == 3 {
            if self.action != Action::Thrown {
                self.thrown_way = if s.velocity.x * sin(s.yaw) + s.velocity.z * cos(s.yaw) < 0.0 {
                    1
                } else {
                    0
                };
                let ahead = s.velocity.x * sin(s.yaw) + s.velocity.z * cos(s.yaw);
                let left = s.velocity.x * cos(s.yaw) - s.velocity.z * sin(s.yaw);
                let side = t.fling[if left > 0.0 { FLY_LEFT } else { FLY_RIGHT }];
                let flying = if left.abs() > ahead.abs() { side } else { NONE };
                self.start(Action::Thrown, first(flying, first(t.thrown[self.thrown_way][0], t.fall)));
                let span = hypot(ahead, left);
                self.somersault = 0.0;
                self.somersault_axis = if span > 1e-4 { [ahead.abs() / span, left.abs() / span] } else { [1.0, 0.0] };
                // Any somersault from 10 radians a second backward to 10 forward.
                let mix = ((s.velocity.x as f32).to_bits() ^ (s.velocity.z as f32).to_bits().rotate_left(13)).wrapping_mul(0x9e37_79b9);
                self.somersault_rate = f64::from(mix >> 8) / f64::from(1u32 << 24) * 20.0 - 10.0;
                self.turn = None;
                self.weapon = None;
                self.jetted = false;
            }
            if self.action_time > FLYING && t.fling[FLAIL] != NONE {
                self.set_action(Action::Thrown, t.fling[FLAIL]);
            }
            self.airborne = true;
            self.posture = s.posture;
            return;
        }
        if self.flung() {
            self.airborne = false;
            self.posture = s.posture;
            if self.come_down(airborne, s, t, clips) {
                return;
            }
        }
        if self.action == Action::Dead {
            return;
        }
        if s.dive != 0.0 && self.action != Action::Dive && t.dive != NONE {
            self.dive_legs = self.legs;
            self.start(Action::Dive, t.dive);
            self.turn = None;
            self.weapon = None;
        } else if s.dive == 0.0 && self.action == Action::Dive {
            self.action = Action::Loco;
            self.gait = WALK;
            self.turn = None;
        }
        if self.action == Action::Dive {
            self.posture = s.posture;
            self.airborne = airborne;
            return;
        }
        if airborne && !self.airborne {
            // A planted foot's unfinished turn no longer applies after the jump.
            self.turn = None;
            self.start(
                if s.air == 1 {
                    Action::Jump
                } else {
                    Action::Fall
                },
                if s.air == 1 { t.jump } else { t.fall },
            );
            self.air_time = 0.0;
            self.jetted = false;
        }
        if airborne {
            self.air_time += dt;
            if s.air == 4 && t.jet != NONE {
                if self.action != Action::Jet {
                    self.start(Action::Jet, t.jet);
                }
                self.jetted = true;
            } else if self.action == Action::Jet {
                self.start(Action::Fall, t.fall);
            }
            if self.action == Action::Jump && (self.action_time > 0.3 || s.air != 1) {
                self.set_action(Action::Fall, t.fall);
            }
        } else if self.airborne {
            if self.air_time > 2.0 && !self.jetted {
                self.start(Action::LandHard, t.land_hard);
            } else {
                self.start(Action::LandSoft, t.land_soft);
            }
        }
        self.airborne = airborne;
        if !airborne && s.posture != self.posture {
            let clip = t.transitions[self.posture][s.posture];
            if clip != NONE {
                self.start(Action::Transition, clip);
            }
            self.posture = s.posture;
        }
        if matches!(
            self.action,
            Action::LandSoft | Action::LandHard | Action::Transition
        ) {
            let moving = hypot(s.velocity.x, s.velocity.z) > 1.0;
            let duration = if self.action_clip == NONE {
                0.0
            } else {
                clips[self.action_clip].duration
            };
            let done = self.action_time >= duration;
            if done
                || (self.action == Action::LandSoft
                    && self.action_time > 0.15
                    && moving)
            {
                self.action = Action::Loco;
            }
        }
    }
    /// Whether a throw still moves him: not yet back on his feet or at rest.
    pub fn tossed(&self) -> bool {
        self.flung() && self.action != Action::ThrownRest
    }
    /// Whether a throw still has him: in the air, tumbling, sliding, getting up or at rest.
    fn flung(&self) -> bool {
        matches!(self.action, Action::Thrown | Action::Tumble | Action::ThrownLand | Action::GetUp | Action::ThrownRest)
    }

    /// A thrown soldier back on the ground: fast he tumbles, then he slides and gets up, or stays
    /// where he stopped if he is dead. False once he is on his feet.
    fn come_down(&mut self, airborne: bool, s: &SoldierState, t: &Tables, clips: &[DisplayClip]) -> bool {
        let speed = hypot(s.velocity.x, s.velocity.z);
        // The battle holds him crouched while he tumbles and slides.
        let down = self.died || (!airborne && s.posture == 1);
        if self.action == Action::Thrown {
            self.thrown_way = usize::from(self.somersault > core::f64::consts::PI);
            if down && speed > 3.0 && t.fling[TUMBLE + self.thrown_way] != NONE {
                self.start(Action::Tumble, t.fling[TUMBLE + self.thrown_way]);
            } else {
                let c = t.thrown[self.thrown_way];
                let pose = if self.action_time >= 0.5 { first(c[1], c[2]) } else { first(c[2], c[1]) };
                self.start(Action::ThrownLand, first(pose, t.land_soft));
            }
        }
        if self.action == Action::Tumble && down
            && (self.action_time > 2.5 || (self.action_time > 0.5 && speed < 4.0))
        {
            // Halfway through a roll he lies on his other side.
            let duration = clips[self.action_clip].duration;
            let rolled = self.layers.last().map_or(0.0, |l| if duration > 0.0 { (l.time / duration).rem_euclid(1.0) } else { 0.0 });
            if rolled > 0.4 && rolled < 0.9 {
                self.thrown_way = 1 - self.thrown_way;
                self.legs = wrap(self.legs + core::f64::consts::PI);
            }
            self.start(Action::ThrownLand, first(t.thrown[self.thrown_way][2], t.land_soft));
        }
        if self.died {
            if self.action == Action::GetUp
                || (self.action == Action::ThrownLand && (self.action_time > 1.0 || (self.action_time > 0.25 && speed < 0.6)))
            {
                let c = t.thrown[self.thrown_way];
                self.start(Action::ThrownRest, first(c[3], first(c[2], t.land_soft)));
            }
            return true;
        }
        if down {
            return true;
        }
        if self.action != Action::GetUp && !airborne && t.fling[GET_UP + self.thrown_way] != NONE {
            self.start(Action::GetUp, t.fling[GET_UP + self.thrown_way]);
        }
        if self.action == Action::GetUp && !airborne && self.action_time < clips[self.action_clip].duration {
            return true;
        }
        self.action = Action::Loco;
        self.gait = IDLE;
        self.turn = None;
        false
    }

    /// SoldierAnimator.start restarts the action clock. setAction below
    /// deliberately preserves it for jump/fall and thrown/rest continuation.
    pub fn start(&mut self, action: Action, clip: usize) {
        self.action = action;
        self.action_clip = clip;
        self.action_time = 0.0;
    }
    fn set_action(&mut self, action: Action, clip: usize) {
        self.action = action;
        self.action_clip = clip;
    }

    /// SoldierAnimator.play keeps fading layers in birth order and moves the
    /// selected one last, including when it reuses a fading reverse cycle.
    fn play(&mut self, clip: usize, dt: f64, at: Option<f64>, rate: f64, clips: &[DisplayClip]) {
        if clip == NONE {
            return;
        }
        let looping = at.is_none();
        let k = min(dt / 0.15, 1.0);
        let from = self.layers.last().copied();
        let from_index = self.layers.len().checked_sub(1);
        let current = self
            .layers
            .iter()
            .position(|l| l.clip == clip && l.looping == looping)
            .unwrap_or_else(|| {
                let at = self.layers.len();
                assert!(at < self.layers.capacity(), "animation layer capacity");
                self.layers.push(Layer {
                    clip,
                    time: 0.0,
                    weight: if at > 0 { 0.0 } else { 1.0 },
                    looping,
                    rate,
                });
                at
            });
        if let Some(f) = from {
            if Some(current) != from_index
                && looping
                && f.looping
                && clips[f.clip].sample.root_motion
                && clips[clip].sample.root_motion
                && clips[f.clip].duration > 0.0
            {
                self.layers[current].time =
                    (f.time / clips[f.clip].duration % 1.0) * clips[clip].duration;
            }
        }
        let mut selected = self.layers[current];
        selected.rate = rate;
        selected.time = if let Some(at) = at {
            at
        } else if clips[clip].idle {
            self.time
        } else {
            selected.time + dt * rate
        };
        let next = min(selected.weight + k, 1.0);
        let remaining = if selected.weight < 1.0 {
            (1.0 - next) / (1.0 - selected.weight)
        } else {
            0.0
        };
        selected.weight = next;
        let mut kept = 0;
        let mut weight = 0.0;
        for i in 0..self.layers.len() {
            if i == current {
                continue;
            }
            let mut l = self.layers[i];
            l.weight *= remaining;
            if l.looping {
                l.time += dt * l.rate;
            }
            if l.weight > 0.001 {
                self.layers[kept] = l;
                kept += 1;
                weight += l.weight;
            }
        }
        self.layers.truncate(kept);
        self.layers.push(selected);
        weight += selected.weight;
        for l in &mut self.layers {
            l.weight /= weight;
        }
    }

    /// SoldierAnimator.aimUpperBody. Parent quaternions come from the native
    /// hierarchy, including the root transform used for this displayed frame.
    fn aim_upper_body(&mut self, dt: f64, s: &SoldierState, rig: &mut DisplayRig) {
        let k = ease(0.15, dt);
        self.aim_yaw += (clamp(0.0, -0.6283185, 0.6283185) - self.aim_yaw) * k;
        let mut pitch = clamp(s.pitch, -1.0995574, 1.0995574);
        if s.posture == PRONE && pitch < 0.0 {
            pitch = 0.0;
        }
        self.aim_pitch += (pitch - self.aim_pitch) * k;
        self.aim_share = if matches!(self.action, Action::Jump | Action::Fall | Action::LandSoft | Action::LandHard) {
            max(self.aim_share - dt / 0.15, 0.0)
        } else {
            min(self.aim_share + dt / 0.3, 1.0)
        };
        let yaw = (self.aim_yaw - self.legs) / 8.0 * self.aim_share;
        let tilt = self.aim_pitch / 8.0 * self.aim_share;
        let t = self.alert;
        let mut mix = if t > -0.5 {
            if t > 2.0 {
                1.0 - 2.0 * (t - 2.0)
            } else if t > 0.0 {
                1.0
            } else {
                1.0 + 2.0 * t
            }
        } else {
            0.0
        };
        let prone = s.posture == PRONE;
        if prone {
            mix = 1.0;
        }
        if s.air == 4 {
            mix = 0.0;
        }
        let right = Vector3::new(-cos(self.facing), 0.0, sin(self.facing));
        if !prone && mix <= 0.5 {
            let w = 1.0 - 2.0 * mix;
            let bones = rig.head;
            let mut done = 0;
            for (i, share) in [2, 5].into_iter().enumerate() {
                self.rotate_world(
                    rig,
                    bones[i],
                    yaw * w * (share - done) as f64,
                    tilt * w * (share - done) as f64,
                    &right,
                );
                done = share;
            }
        } else {
            let w = if prone { 1.0 } else { 2.0 * mix - 1.0 };
            let bones = rig.spine;
            let mut done = 0;
            for (i, share) in [1, 4, 8].into_iter().enumerate() {
                self.rotate_world(
                    rig,
                    bones[i],
                    yaw * w * (share - done) as f64,
                    tilt * w * (share - done) as f64,
                    &right,
                );
                done = share;
            }
        }
    }

    /// SoldierAnimator.rotateWorld: parent^-1 * R * parent * local, yaw
    /// before tilt, with exactly one parent quaternion read for both turns.
    /// SoldierAnimator.rotateWorld resolves the current parent orientation
    /// before applying an aim delta, including a foreign scene parent.
    fn rotate_world(
        &self,
        rig: &mut DisplayRig,
        bone: Option<usize>,
        yaw: f64,
        tilt: f64,
        right: &Vector3,
    ) {
        let turn_yaw = yaw.abs() >= 1e-5;
        let turn_tilt = tilt.abs() >= 1e-5;
        let Some(i) = bone else {
            return;
        };
        if !(turn_yaw || turn_tilt) {
            return;
        }
        let node = rig.bones[i];
        let parent = rig.tree.node(node).parent.expect("bone parent");
        let mut pq = Quaternion::default();
        rig.tree.get_world_quaternion(parent, &mut pq);
        let mut inv = pq;
        inv.invert();
        for (active, axis, angle) in [
            (turn_yaw, Vector3::new(0.0, 1.0, 0.0), yaw),
            (turn_tilt, *right, tilt),
        ] {
            if !active {
                continue;
            }
            let mut twist = Quaternion::default();
            twist.set_from_axis_angle(&axis, angle);
            let mut delta = inv;
            delta.multiply(&twist).multiply(&pq);
            rig.tree.node_mut(node).with_quaternion(|q| {
                q.premultiply(&delta);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::skeleton::BoneDesc;

    #[test]
    fn a_jump_holds_a_reload_and_the_ground_starts_it_over() {
        let id = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        let bone = |name: &str, parent| BoneDesc { name: name.into(), parent, local: id };
        let skel = Skeleton::actor(&[bone("DummyRoot", -1), bone("bone_pelvis", 0), bone("bone_a_spine", 1)]);
        let clip = |frames: usize| DisplayClip {
            sample: Clip { frames, fps: 30.0, root_motion: false, tracks: vec![2], data: [0., 0., 0., 1., 0., 0., 0.].repeat(frames) },
            duration: (frames - 1) as f64 / 30.0,
            speed: 0.,
            idle: false,
        };
        // Clip 0 is every body move, 0.2 s long. Clip 1 is a reload of 2 s.
        let clips = [clip(7), clip(61)];
        let tables = Tables {
            sets: [[0; 9]; 3], alert: [0; 9], transitions: [[NONE; 3]; 3], jump: 0, fall: 0, land_soft: 0, land_hard: 0,
            dive: NONE, jet: 0, thrown: [[0; 4]; 2], fling: [0; 7], upper: vec![vec![0, 1], vec![0, 1]],
        };
        let mut rig = DisplayRig::new(&skel);
        let mut anim = Animator::new(&rig, clips.len());
        let mut run = |anim: &mut Animator, ticks: usize, air: u32| {
            for _ in 0..ticks {
                anim.update(1.0 / 60.0, &SoldierState { air, ..Default::default() }, &mut rig, &tables, &clips);
            }
            anim.weapon.map(|w| (w.time, w.weight))
        };
        anim.weapon_action(RELOAD, 1, false, false);
        let (time, weight) = run(&mut anim, 60, 0).unwrap();
        assert!((time - 1.0).abs() < 1e-9 && weight == 1.0, "half way: {time} {weight}");
        // Every jump holds it, out of sight before he lands, and every landing starts it over.
        for jump in 0..2 {
            run(&mut anim, 6, 1);
            assert!(run(&mut anim, 30, 2).is_some_and(|(_, weight)| weight == 0.0), "jump {jump}");
            assert_eq!(anim.acting(), Some(RELOAD));
            let (time, weight) = run(&mut anim, 24, 0).unwrap();
            assert!(time < 0.25 && weight < 0.5, "jump {jump}: {time} {weight}");
        }
        // The weapon is ready while he is in the air once more: the pose still plays through on the ground.
        run(&mut anim, 30, 1);
        anim.end_weapon_action(Some(RELOAD));
        assert!(run(&mut anim, 90, 0).is_some_and(|(_, weight)| weight == 1.0));
        assert!(run(&mut anim, 90, 0).is_none(), "and ends with its clip");
        // A shot is over with the jump, a jet carries a reload on, and on the ground a ready weapon ends it.
        anim.weapon_action(2, 1, true, false);
        run(&mut anim, 6, 0);
        assert!(run(&mut anim, 30, 1).is_none());
        run(&mut anim, 30, 0);
        anim.weapon_action(RELOAD, 1, false, false);
        run(&mut anim, 1, 4);
        assert!(run(&mut anim, 59, 4).is_some_and(|(time, weight)| (time - 1.0).abs() < 1e-9 && weight == 1.0));
        anim.end_weapon_action(Some(RELOAD));
        assert!(run(&mut anim, 31, 4).is_none());
        for cancel in 0..3 {
            anim.reset(0.);
            anim.weapon_action(RELOAD, 1, false, false);
            run(&mut anim, 30, 1);
            match cancel {
                0 => anim.set_bank(1),
                1 => {
                    anim.die(0);
                    anim.weapon_action(RELOAD, 1, false, false);
                }
                _ => anim.end_weapon_action(None),
            }
            assert!(run(&mut anim, 30, 0).is_none());
        }
        // A charge has its own clock and never restarts as a reload.
        anim.reset(0.);
        anim.weapon_action(1, 1, false, false);
        run(&mut anim, 30, 0);
        run(&mut anim, 30, 1);
        let (time, _) = run(&mut anim, 24, 0).unwrap();
        assert!((time - 1.4).abs() < 1e-9, "charge clock: {time}");
    }

    // A 2004 soldier's shooting overlay blends in at its own short blend and
    // fades out over half a second after its clip ends, as every overlay does:
    // a Classic look not to be changed without the 2004 game to compare with.
    #[test]
    fn shoot_overlay_fades_out_over_half_a_second_like_every_overlay() {
        let id = [
            1., 0., 0., 0.,
            0., 1., 0., 0.,
            0., 0., 1., 0.,
            0., 0., 0., 1.,
        ];
        let skel = Skeleton::actor(&[
            BoneDesc { name: "DummyRoot".into(), parent: -1, local: id },
            BoneDesc { name: "bone_pelvis".into(), parent: 0, local: id },
            BoneDesc { name: "bone_a_spine".into(), parent: 1, local: id },
        ]);
        let mut rig = DisplayRig::new(&skel);
        let mut anim = Animator::new(&rig, 1);
        let clips = vec![DisplayClip {
            sample: Clip {
                frames: 4,
                fps: 30.0,
                root_motion: false,
                tracks: vec![2],
                data: [0., 0., 0., 1., 0., 0., 0.].repeat(4),
            },
            duration: 0.1,
            speed: 0.,
            idle: false,
        }];
        let dt = 1.0 / 60.0;

        // The shooting action (its blend 0.02) is still fading three ticks after its 0.1 s clip.
        anim.weapon_action(1, 0, true, false);
        for _ in 0..9 {
            anim.overlay_weapon(dt, &mut rig, &clips);
        }
        assert!(anim.weapon.is_some(), "the shooting overlay fades out over half a second");
        for _ in 0..40 {
            anim.overlay_weapon(dt, &mut rig, &clips);
        }
        assert!(anim.weapon.is_none(), "and is gone half a second after its clip");

        // Non-shooting action (reload, w.blend = 0.5) keeps its smooth 0.5 s fade-out.
        anim.weapon_action(2, 0, false, false);
        for _ in 0..6 {
            anim.overlay_weapon(dt, &mut rig, &clips);
        }
        for _ in 0..3 {
            anim.overlay_weapon(dt, &mut rig, &clips);
        }
        assert!(anim.weapon.is_some(), "reload overlay must keep its 0.5 s fade-out");
    }

    /// A soldier's root, pelvis, spine, neck and head, all on one spot, with one clip that holds them still.
    fn standing() -> (DisplayRig, Vec<DisplayClip>, Tables) {
        let id = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        let bone = |name: &str, parent| BoneDesc { name: name.into(), parent, local: id };
        let skel = Skeleton::actor(&[
            bone("DummyRoot", -1), bone("bone_pelvis", 0), bone("bone_a_spine", 1), bone("bone_neck", 2), bone("bone_head", 3),
        ]);
        let clip = DisplayClip {
            sample: Clip { frames: 2, fps: 1.0, root_motion: false, tracks: vec![1, 2, 3, 4], data: [0., 0., 0., 1., 0., 0., 0.].repeat(8) },
            duration: 1.0,
            speed: 0.,
            idle: false,
        };
        let tables = Tables {
            sets: [[0; 9]; 3], alert: [0; 9], transitions: [[NONE; 3]; 3], jump: 0, fall: 0, land_soft: 0, land_hard: 0,
            dive: NONE, jet: 0, thrown: [[0; 4]; 2], fling: [0; 7], upper: vec![vec![0]],
        };
        (DisplayRig::new(&skel), vec![clip], tables)
    }

    #[test]
    fn the_whole_body_turns_with_the_aim_through_a_jump_and_its_landing() {
        let (mut rig, clips, tables) = standing();
        let mut anim = Animator::new(&rig, clips.len());
        let heading = |rig: &DisplayRig| {
            let q = rig.tree.node(rig.root).quaternion;
            2.0 * atan2(q.y, q.w)
        };
        let dt = 1.0 / 60.0;
        for side in [1.0, -1.0] {
            anim.reset(0.0);
            // He looks to one side and strafes that way from take-off to the end of his landing.
            for tick in 1..=50 {
                let yaw = side * 0.03 * f64::from(tick);
                let air = match tick { 1..=15 => 1, 16..=40 => 2, _ => 0 };
                let velocity = Vector3::new(side * 5. * cos(yaw), 0., -side * 5. * sin(yaw));
                anim.update(dt, &SoldierState { yaw, air, velocity, ..Default::default() }, &mut rig, &tables, &clips);
                if tick < 50 {
                    assert!((heading(&rig) - yaw).abs() < 1e-9, "tick {tick}: body {} aim {yaw}", heading(&rig));
                }
            }
        }
    }

    #[test]
    fn landing_does_not_resume_a_turn_started_before_takeoff() {
        let (mut rig, clips, tables) = standing();
        for hz in [15, 60, 144] {
            let mut anim = Animator::new(&rig, clips.len());
            let dt = 1. / f64::from(hz);
            let mut state = SoldierState { yaw: 1.2, ..Default::default() };
            anim.update(dt, &state, &mut rig, &tables, &clips);
            assert!(anim.turn.is_some());
            for frame in 0..3 * hz {
                state.air = if frame < hz { 4 } else { 0 };
                state.yaw = wrap(state.yaw + if frame < hz { 3. * dt } else { 0. });
                anim.update(dt, &state, &mut rig, &tables, &clips);
                if frame >= hz {
                    assert!(anim.legs.abs() < 0.001, "at {hz} fps frame {frame}: {}", anim.legs);
                }
            }
        }
    }

    #[test]
    fn legs_turned_by_a_strafe_come_round_to_the_aim_in_the_air() {
        let (mut rig, clips, tables) = standing();
        let mut anim = Animator::new(&rig, clips.len());
        anim.legs = 0.8;
        let state = SoldierState { air: 1, ..Default::default() };
        anim.update(1.0 / 30.0, &state, &mut rig, &tables, &clips);
        assert!((anim.legs - 0.6).abs() < 1e-9, "a quarter of the way each thirtieth of a second: {}", anim.legs);
        for _ in 0..30 {
            anim.update(1.0 / 30.0, &state, &mut rig, &tables, &clips);
        }
        assert!(anim.legs.abs() < 1e-3);
    }

    #[test]
    fn head_and_chest_aim_only_from_the_ground_and_come_back_after_a_landing() {
        let (mut rig, clips, tables) = standing();
        let mut anim = Animator::new(&rig, clips.len());
        // How far his head tips from his body as he looks down, relaxed.
        let mut tip = |ticks: usize, air: u32| {
            for _ in 0..ticks {
                anim.update(1.0 / 60.0, &SoldierState { pitch: -0.8, air, ..Default::default() }, &mut rig, &tables, &clips);
            }
            let turn = |i: usize| rig.tree.node(rig.bones[i]).quaternion;
            2.0 * (turn(3).x.abs() + turn(4).x.abs())
        };
        let ground = tip(120, 0);
        assert!(ground > 0.4, "{ground}");
        let first = tip(1, 1);
        assert!(first < ground && first > ground * 0.8, "the aim blends out with the jump: {first} of {ground}");
        assert!(tip(30, 2) < 1e-9 && tip(5, 0) < 1e-9, "through the fall and the landing");
        // The one second landing clip ends, then the aim eases in over 0.3 s.
        assert!(tip(54, 0) < 1e-9);
        let half = tip(9, 0);
        assert!(half > ground * 0.2 && half < ground * 0.8, "{half} of {ground}");
        assert!((tip(20, 0) - ground).abs() < 1e-3);
    }

    // A blast from each side throws him: his pelvis keeps the place its clip gives it over his feet, and
    // the rest of him turns about it from the first moment, never about his feet.
    #[test]
    fn a_thrown_soldier_somersaults_about_his_pelvis() {
        let place = |y: f64| [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., y, 0., 1.];
        let bone = |name: &str, parent, y| BoneDesc { name: name.into(), parent, local: place(y) };
        let skel = Skeleton::actor(&[
            bone("DummyRoot", -1, 0.),
            bone("bone_root", 0, 1.2),
            bone("bone_pelvis", 1, 0.),
            bone("bone_head", 1, 0.6),
        ]);
        // Every clip leans the pelvis a little and holds it 1.3 m over his feet.
        let (lean, upright) = (sin(0.2) as f32, cos(0.2) as f32);
        let clip = || DisplayClip {
            sample: Clip {
                frames: 2,
                fps: 30.0,
                root_motion: false,
                tracks: vec![0, 1],
                data: [[0., 0., 0., 1., 0., 0., 0.].repeat(2), [lean, 0., 0., upright, 0., 1.3, 0.].repeat(2)].concat(),
            },
            duration: 1.0 / 30.0,
            speed: 0.,
            idle: false,
        };
        let clips = [clip(), clip()];
        let tables = Tables {
            sets: [[0; 9]; 3], alert: [0; 9], transitions: [[NONE; 3]; 3], jump: 0, fall: 0, land_soft: 0, land_hard: 0,
            dive: 0, jet: 0, thrown: [[0; 4]; 2], fling: [0, 0, 1, 0, 0, 0, 0], upper: vec![vec![0, 1]],
        };
        let at = |rig: &mut DisplayRig, i: usize| {
            rig.tree.update_matrix_world(rig.root, true);
            let e = rig.tree.node(rig.bones[i]).matrix_world.elements;
            Vector3::new(e[12], e[13], e[14])
        };
        // The sphere for this reaches from its middle to the pelvis, and from there to the top of his head.
        let rest = [0., 1.2, 1.2, 1.8].map(|y| Matrix4 { elements: place(y) });
        let crown = Vector3::new(0., 2., 0.);
        let flesh = Flesh::new(&rest, [(3, crown)].into_iter());
        let middle = Vector3::new(0., 0.9, 0.);
        let reach = tables.thrown_reach(&skel, &clips, &flesh, middle).unwrap();
        assert!((reach - (0.4 + 0.6 + 0.2)).abs() < 1e-6, "{reach}");
        assert!(tables.thrown_reach(&skel, &[], &flesh, middle).is_none());
        for (x, z) in [(0., -6.5), (0., 6.5), (6.5, 0.), (-6.5, 0.)] {
            let mut rig = DisplayRig::new(&skel);
            let mut anim = Animator::new(&rig, clips.len());
            let state = SoldierState { velocity: Vector3::new(x, 6., z), air: 3, ..Default::default() };
            let mut lowest = 1.0f64;
            for tick in 1..=60 {
                anim.update(1. / 60., &state, &mut rig, &tables, &clips);
                let (pelvis, head) = (at(&mut rig, 1), at(&mut rig, 3));
                assert!(hypot(pelvis.x, pelvis.z) < 1e-6 && (pelvis.y - 1.3).abs() < 1e-6, "({x}, {z}) tick {tick}: {pelvis:?}");
                let up = (head.y - pelvis.y) / 0.6;
                let turned = f64::from(tick) / 60. * anim.somersault_rate;
                assert!((up - cos(turned)).abs() < 1e-5, "({x}, {z}) tick {tick}: head {up}, turned {turned}");
                // Forward or back he goes head over heels, sideways he cartwheels.
                assert!(if x == 0. { head.x.abs() } else { head.z.abs() } < 1e-6, "({x}, {z}) tick {tick}: {head:?}");
                lowest = lowest.min(up);
            }
            assert!(lowest < 0., "({x}, {z}) must turn: {lowest}");
            // Back on the ground he is upright on his clip again at once.
            anim.update(1. / 60., &SoldierState { posture: 1, ..Default::default() }, &mut rig, &tables, &clips);
            assert!((at(&mut rig, 3).y - 1.3 - 0.6 * cos(0.4)).abs() < 1e-5);
        }
    }
}
