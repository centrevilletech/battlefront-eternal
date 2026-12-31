//! A hull's pose at the tick (aimTick, render, placeRoot,
//! aimSeats, seatEye, seatFrame, seatForward, poseSeat, recoilBarrels,
//! lookBasis, aimVector): its root placed between its last two substeps,
//! each manned seat's aim target (the first thing along its aim within
//! 512 m), its turret node and its aimers turned toward that target at
//! their rates, its barrels' kick, and one pass over the rig for the
//! muzzles, eyes and riders the rest of the tick reads.

use super::hull::{angle, approach, Hull, UP};
use super::VehicleWorld;
use crate::pose::{Clip, Pose};
use crate::rig::hull::{follows_seat_pitch, HullRig};
use crate::rig::math;
use three::{clamp, lerp, EulerOrder, Matrix4, NodeId, Quaternion, Vector3};
use v8math::hypot;

const RIGHT: Vector3 = Vector3::new(1.0, 0.0, 0.0);
const UNIT_SCALE: Vector3 = Vector3::new(1.0, 1.0, 1.0);
/// m along a seat's aim to the point its guns turn to.
const AIM_REACH: f64 = 512.0;
/// rad: a barrel this close to its target fires at it exactly (`DEG`).
const AIMED: f64 = std::f64::consts::PI / 180.0;

/// An aimer: its node, its turn (yaw, pitch) from its node's rest pose,
/// its rates and limits, where it points and whether it posed its node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Aimer {
    pub bone: Option<NodeId>,
    pub yaw: f64,
    pub pitch: f64,
    /// undefined until it first turns.
    pub in_limits: Option<bool>,
    pub on_target: bool,
    pub facing: Vector3,
    pub posed: bool,
    pub owner: i32,
    pub yaw_rate: f64,
    pub pitch_rate: f64,
    pub yaw_limits: [f64; 2],
    pub pitch_limits: [f64; 2],
    pub wrap_yaw: bool,
}

/// A muzzle's barrel and its kick (recoilBarrels).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kick {
    pub barrel: Option<NodeId>,
    pub rest: Option<Vector3>,
    pub recoil: Option<f64>,
    pub kick_at: Option<f64>,
}

/// A seat's weapon as its pose reads it: the barrel it fires next, its
/// aimers and its muzzles' barrels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponPose {
    pub barrel: f64,
    pub aimers: Vec<Aimer>,
    pub muzzles: Vec<Kick>,
}

/// A seat as its pose reads it (seatView and the seat's aim state).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeatPose {
    pub last_yaw: Option<f64>,
    pub yaw_rate: f64,
    pub target: Option<Vector3>,
    pub eye: Vector3,
    pub center: Vector3,
    pub offset: Vector3,
    pub tilt: f64,
    pub pivot: Vector3,
    pub up: Vector3,
    pub yaw_factor: f64,
    pub pitch_factor: f64,
    pub ring_corr: f64,
    pub turret: Option<NodeId>,
    pub weapons: Vec<WeaponPose>,
    /// The lease's frozen aim (SeatInput aiming, aim).
    pub aiming: bool,
    pub aim: Vector3,
}

impl SeatPose {
    pub(super) fn split_gun(&self, parent: NodeId, seat_pitch: [f64; 2], a: &Aimer) -> bool {
        follows_seat_pitch(self.turret, parent, [self.yaw_factor, self.pitch_factor],
            seat_pitch, a.owner, a.yaw_limits, a.pitch_limits)
    }
}

/// A clip of the hull's (its frames for the sampler, its length in seconds
/// and its stride).
#[derive(Clone)]
pub struct WalkClip {
    pub clip: std::rc::Rc<Clip>,
    pub duration: f64,
    pub stride: f64,
}

impl std::fmt::Debug for WalkClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WalkClip({} frames, {} s)", self.clip.frames, self.duration)
    }
}

/// The clips a hull's walk pose reads (`this.clips`: none without any).
#[derive(Clone, Debug, Default)]
pub struct WalkClips {
    pub idle: Option<WalkClip>,
    pub left: Option<WalkClip>,
    pub right: Option<WalkClip>,
    pub lift_left: Option<WalkClip>,
    pub lift_right: Option<WalkClip>,
}

/// A walker's leg pairs as its pose reads them (the class's `fx.legs`):
/// each foot's place in the hull's frame, each pair's leg bones by name,
/// the rays' length.
#[derive(Clone, Debug, Default)]
pub struct LegPairs {
    pub ray_length: f64,
    pub at: Vec<[[f64; 3]; 2]>,
    pub names: Vec<[String; 2]>,
}

/// What a hull's pose keeps beside its tick's state.
#[derive(Clone, Debug)]
pub struct HullPose {
    pub work: PoseWork,
    pub rig: HullRig,
    pub visual: Vector3,
    pub age: f64,
    pub hover_phase: f64,
    pub walk_phase: f64,
    pub walk_blend: f64,
    /// Whether it has a walk pose (`this.pose`: clips, not a flyer).
    pub has_pose: bool,
    /// Whether its class has legs (`def.fx.legs`).
    pub legs: bool,
    /// Its wheels' bones and axles, by wheel.
    pub wheel_bones: Vec<(Option<NodeId>, Vector3)>,
    pub seats: Vec<SeatPose>,
    /// Its clips (None: `this.clips` null) and its legs (a walker's).
    pub clips: Option<WalkClips>,
    pub leg_pairs: Option<LegPairs>,
}

/// applyPose, liftLegs and poseGearAt each retain their sampler. Leg bone
/// membership is compiled once; drawn poses never walk names or allocate it.
#[derive(Clone, Debug, Default)]
pub struct PoseWork {
    pub walk: Option<Pose>,
    pub lift: Option<Pose>,
    pub gear: Option<Pose>,
    leg_bones: Option<Vec<Vec<usize>>>,
}

/// Where a lift pose puts bone `i`. None: it leaves the bone alone.
pub(crate) fn lifted_bone(lift: &Pose, i: usize) -> Option<(Quaternion, Vector3)> {
    let w = lift.w[i] as f64;
    if w <= 1e-6 {
        return None;
    }
    let mut q = Quaternion::new(lift.q[i * 4] as f64, lift.q[i * 4 + 1] as f64, lift.q[i * 4 + 2] as f64, lift.q[i * 4 + 3] as f64);
    q.normalize();
    Some((q, Vector3::new(lift.t[i * 3] as f64 / w, lift.t[i * 3 + 1] as f64 / w, lift.t[i * 3 + 2] as f64 / w)))
}

impl HullPose {
    /// The idle clip at the hull's age under the walk clips at `phase`, by its blend.
    pub(crate) fn sample_walk(&self, pose: &mut Pose, phase: f64) {
        let blend = self.walk_blend;
        let clips = self.clips.as_ref();
        let (left, right) = (clips.and_then(|c| c.left.as_ref()), clips.and_then(|c| c.right.as_ref()));
        let length = left.map_or(0.0, |c| or_zero(c.duration)) + right.map_or(0.0, |c| or_zero(c.duration));
        pose.clear();
        add(pose, clips.and_then(|c| c.idle.as_ref()), self.age, 1.0 - blend, true);
        if let (true, Some(left), Some(right), true) = (blend > 0.0001, left, right, length > 0.0) {
            let (clip, time) = if phase < left.duration { (left, phase) } else { (right, phase - left.duration) };
            add(pose, Some(clip), time, blend, false);
        }
    }

    /// The pose a leg pair is drawn toward for its higher side (`sides`: Hull's leg_side), and how far. None: level.
    pub(crate) fn sample_lift(&self, pose: &mut Pose, sides: &[f64], pair: usize) -> Option<f64> {
        let clips = self.clips.as_ref()?;
        let (up_left, up_right) = (clips.lift_left.as_ref()?, clips.lift_right.as_ref()?);
        let side = or_zero(sides.get(pair).copied().unwrap_or(f64::NAN));
        let weight = v8math::min(1.0, v8math::abs(side));
        if weight < 1e-3 {
            return None;
        }
        pose.clear();
        add(pose, Some(if side < 0.0 { up_left } else { up_right }), 0.0, 1.0, false);
        Some(weight)
    }

    /// Vehicle construction resolves applyPose/liftLegs membership before a
    /// first tick or a respawn can request it. Keep samplers with the rig,
    /// including a flying hull whose takeoff clip starts only on another life.
    pub(crate) fn prepare_work(&mut self, flying: bool) {
        let count = self.rig.bones.len();
        if self.has_pose && self.work.walk.is_none() {
            self.work.walk = Some(Pose::new(count, self.rig.pose_root.unwrap_or(-1)));
        }
        if flying && self.work.gear.is_none() {
            self.work.gear = Some(Pose::new(count, -1));
        }
        let Some(legs) = self.leg_pairs.as_ref() else { return };
        let Some(clips) = self.clips.as_ref() else { return };
        if clips.lift_left.is_none() || clips.lift_right.is_none() { return; }
        if self.work.lift.is_none() {
            self.work.lift = Some(Pose::new(count, self.rig.pose_root.unwrap_or(-1)));
        }
        if self.work.leg_bones.is_none() {
            // liftLegs walks descendants in authored bone order. Compiling
            // that membership here preserves its order without live names.
            self.work.leg_bones = Some(legs.names.iter().map(|pair| {
                let mut under = Vec::new();
                for name in pair {
                    if let Some(node) = self.rig.by_name.get(name).map(|i| self.rig.bones[i]) {
                        self.rig.tree.traverse(node, &mut |bone| under.push(bone));
                    }
                }
                (0..count).filter(|&i| under.contains(&self.rig.bones[i])).collect()
            }).collect());
        }
    }
}

/// `aimVector(yaw, pitch, out)`: a direction from a yaw (positive to the
/// left, +X) and an up-positive pitch.
pub fn aim_vector(yaw: f64, pitch: f64) -> Vector3 {
    let x = math::sin(yaw) * math::cos(pitch);
    let y = math::sin(pitch);
    let z = math::cos(yaw) * math::cos(pitch);
    Vector3::new(x, y, z)
}

/// `lookBasis(forward, up, out)`: the rotation whose +Z is forward, keeping
/// up as near its +Y as it can.
pub fn look_basis(forward: &Vector3, up: &Vector3) -> Quaternion {
    let mut z = *forward;
    z.normalize();
    let mut x = Vector3::default();
    x.cross_vectors(up, &z);
    if x.length_sq() < 1e-10 {
        x.set(0.0, 0.0, 1.0).cross(&z);
    }
    if x.length_sq() < 1e-10 {
        x.set(1.0, 0.0, 0.0);
    }
    x.normalize();
    let mut y = Vector3::default();
    y.cross_vectors(&z, &x);
    let mut m = Matrix4::default();
    m.make_basis(&x, &y, &z);
    let mut q = Quaternion::default();
    q.set_from_rotation_matrix(&m);
    q
}

// Vehicle.seatFrame is shared by solver Hulls and canonical AI sensors.
// A read needs only these scalars and retained seat geometry, never a loaded
// physics working row. Keep compose/multiply order identical for both users.
pub(crate) fn seat_frame_values(position:&Vector3,quaternion:&Quaternion,flying:bool,yaw:f64,aim:Option<(f64,f64,&SeatPose)>)->Matrix4 {
    let mut out=Matrix4::default();let mut q=Quaternion::default();
    if flying {q=*quaternion;}else{q.set_from_axis_angle(&UP,yaw);}
    out.compose(position,&q,&UNIT_SCALE);
    if let Some((aim_yaw,pitch,view))=aim {
        let q2=look_basis(&aim_vector(angle(aim_yaw-yaw),pitch),&view.up);
        let mut m=Matrix4::default();m.compose(&view.pivot,&q2,&UNIT_SCALE);out.multiply(&m);
    }
    out
}

impl Hull {
    fn pose_mut(&mut self) -> &mut HullPose {
        self.pose.as_mut().expect("a posed hull's rig")
    }

    /// Whether `aimTick` and `render` leave the hull as it is.
    pub fn rests(&self, dt: f64) -> bool {
        let p = self.pose.as_ref().unwrap();
        dt > 0.0 && self.sleeping == Some(true) && !self.repulsor && !self.occupied() && !p.has_pose && self.health >= self.max_health * 0.35
    }

    /// `held(i)`: someone holds seat i (a lease, or the player).

    /// aimTick: the tick's part of the pose (a ground hull's).
    pub fn aim_tick<W: VehicleWorld>(&mut self, w: &mut W, alpha: f64, dt: f64) {
        if !self.alive || self.rests(dt) {
            return;
        }
        self.place_root(alpha);
        self.walk(dt);
        if self.pose.as_ref().unwrap().rig.aimed_by_pose {
            self.apply_pose();
        }
        // A craft's gear, doors and foils at its own gear, before its
        // aimers turn (crate::flight::gear).
        if self.flying {
            let gear = self.flight.gear;
            self.pose_gear_at(gear);
        }
        self.pose_mut().age += dt;
        if dt > 0.0 {
            self.aim_seats(w, dt);
        }
        self.pose_guns(dt);
        self.recoil_barrels(w);
        let p = self.pose_mut();
        let root = p.rig.root;
        p.rig.tree.update_matrix_world(root, true);
    }

    /// render: the drawn pose. ticked: aimTick has just posed
    /// the hull at this alpha (Vehicles.update; a spawn's render is not),
    /// and then a craft whose flight this world steps (no walk pose, no
    /// legs, its own gear) is drawn as aimTick posed it, only its barrels'
    /// kick read again.
    pub fn render<W: VehicleWorld>(&mut self, w: &mut W, alpha: f64, dt: f64, ticked: bool) {
        if !self.alive || self.rests(dt) {
            return;
        }
        if ticked && self.flying && !self.pose.as_ref().unwrap().has_pose && !self.pose.as_ref().unwrap().legs {
            self.recoil_barrels(w);
            let p = self.pose_mut();
            for seat in &p.seats {
                for weapon in &seat.weapons {
                    for m in &weapon.muzzles {
                        if let (Some(barrel), Some(_)) = (m.barrel, m.rest) {
                            p.rig.tree.update_matrix_world(barrel, true);
                        }
                    }
                }
            }
            return;
        }
        self.place_root(alpha);
        self.feel_legs(w, dt);
        self.apply_pose();
        self.pose_flight_gear();
        self.pose_guns(0.0);
        self.recoil_barrels(w);
        let p = self.pose_mut();
        let root = p.rig.root;
        p.rig.tree.update_matrix_world(root, true);
    }

    /// The pose a world seeds a hull it spawns with at load (the JavaScript
    /// world's seedPose: render(1, 0) of the drawn pose): at the tick, the
    /// walk pose with its legs lifted, a craft at its own gear, the player's
    /// and each crewed seat posed without time (no aimer turns, no leg
    /// casts), the barrels at rest or kicked by `now`, every world matrix.
    pub fn seed(&mut self, now: f64) {
        self.place_root(1.0);
        self.apply_pose();
        self.pose_flight_gear();
        self.pose_guns(0.0);
        self.recoil_barrels_at(now);
        let p = self.pose_mut();
        let root = p.rig.root;
        p.rig.tree.update_matrix_world(root, true);
    }

    /// placeRoot: the hull between its last two substeps, with
    /// the repulsor's bob, every bone back at its bind turn, and its wheels.
    fn place_root(&mut self, alpha: f64) {
        let hover = self.repulsor && !self.flying;
        let flyer = if self.flying { Some(self.flyer_frame(alpha)) } else { None };
        let (previous, position) = (self.previous, self.position);
        let (previous_tilt, tilt, previous_yaw, yaw, previous_roll, roll) = (self.previous_tilt, self.tilt, self.previous_yaw, self.yaw, self.previous_roll, self.roll);
        let p = self.pose.as_mut().unwrap();
        p.visual.lerp_vectors(&previous, &position, alpha);
        let root = p.rig.root;
        p.rig.tree.node_mut(root).position = p.visual;
        let phase = p.age * 1.7 + p.hover_phase;
        let bob = if hover { math::sin(phase) * 0.07 + math::sin(phase * 0.61) * 0.025 } else { 0.0 };
        p.rig.tree.node_mut(root).position.y += bob;
        if let Some((frame, bank)) = flyer {
            crate::flight::pose::draw_flyer(&mut p.rig, &mut self.flight.frame_q, &frame, bank);
        } else {
            let x = -lerp(previous_tilt, tilt, alpha);
            let y = previous_yaw + angle(yaw - previous_yaw) * alpha;
            let z = previous_roll + angle(roll - previous_roll) * alpha + if hover { math::sin(phase * 0.73) * 0.006 } else { 0.0 };
            p.rig.tree.node_mut(root).set_rotation(x, y, z, Some(EulerOrder::YXZ));
        }
        for i in 0..p.rig.bones.len() {
            let bind = p.rig.bind_q[i];
            let bone = p.rig.bones[i];
            p.rig.tree.node_mut(bone).copy_quaternion(&bind);
        }
        if p.has_pose {
            for i in 0..p.rig.bones.len() {
                let bone = p.rig.bones[i];
                p.rig.tree.node_mut(bone).position = p.rig.bind_p[i];
            }
        }
        // A wheel the rig has no bone for (a hull whose wheels were given
        // after its rig was made) turns nothing.
        for (k, wheel) in self.wheels.iter().enumerate() {
            let Some(&(Some(bone), axis)) = p.wheel_bones.get(k) else { continue };
            let Some(i) = p.rig.bone_index(bone) else { continue };
            let bind = p.rig.bind_q[i];
            let mut turn = Quaternion::default();
            turn.set_from_axis_angle(&axis, lerp(wheel.previous, wheel.phase, alpha));
            let node = p.rig.tree.node_mut(bone);
            node.copy_quaternion(&bind);
            node.with_quaternion(|q| {
                q.multiply(&turn);
            });
        }
    }

    /// seatFrame (at the tick): the frame a seat's camera and
    /// aim hang from: a flyer's own frame, a ground hull's heading.
    pub(crate) fn seat_frame(&self, i: usize) -> Matrix4 {
        let aim=if i==0 {None}else{let seat=&self.seats[i];Some((seat.aim_yaw,seat.pitch,&self.pose.as_ref().unwrap().seats[i]))};
        seat_frame_values(&self.position,&self.quaternion,self.flying,self.yaw,aim)
    }

    /// seatEye: a seat's eye in the world.
    pub(crate) fn seat_eye(&self, i: usize) -> Vector3 {
        let frame = self.seat_frame(i);
        let mut out = self.pose.as_ref().unwrap().seats[i].eye;
        out.apply_matrix4(&frame);
        out
    }

    /// Whether seat `i` is occupied by a human player (local or networked).
    pub(crate) fn is_human_seat(&self, i: usize) -> bool {
        let player = self.driver && i == self.seat_index;
        player || self.seats.get(i).is_some_and(|s| s.lease.is_some_and(|l| l.human || l.network_human))
    }

    /// aimOrigin: where a seat's aim ray starts. Bots aim from their eye;
    /// humans aim from their eye in first person, else from their chase
    /// camera's rest position brought forward along the aim to the eye's plane.
    pub(crate) fn aim_origin(&self, i: usize) -> Vector3 {
        if !self.is_human_seat(i) {
            return self.seat_eye(i);
        }
        let p = self.pose.as_ref().unwrap();
        let sp = &p.seats[i];
        let dir = if sp.aiming { sp.aim } else { self.seat_forward(i) };
        let first_person = self.seats[i].lease.is_some_and(|l| l.first_person);
        let drawn_q = if self.flying {
            p.rig.tree.node(p.rig.root).quaternion
        } else {
            let mut q = Quaternion::default();
            self.hull_quaternion(&mut q);
            q
        };
        seat_aim_origin(&SeatAimOrigin {
            seat: i,
            flying: self.flying,
            first_person,
            has_turret: sp.turret.is_some(),
            position: self.position,
            drawn_q,
            flight_q: self.quaternion,
            aim_yaw: self.seats[i].aim_yaw,
            pitch: self.seats[i].pitch,
            dir,
            eye: sp.eye,
            center: sp.center,
            offset: sp.offset,
            tilt: sp.tilt,
            pivot: sp.pivot,
            up: sp.up,
        })
    }

    /// seatForward: a seat's aim direction (a flyer's pilot's
    /// along its nose).
    pub(crate) fn seat_forward(&self, i: usize) -> Vector3 {
        if self.flying && i == 0 {
            let mut out = Vector3::new(0.0, 0.0, 1.0);
            out.apply_quaternion(&self.quaternion);
            return out;
        }
        let seat = self.seats.get(i).unwrap_or(&self.seats[0]);
        aim_vector(seat.aim_yaw, seat.pitch)
    }

    /// The gunner's sight sits above the AT-TE barrel. At short range a
    /// point directly under the reticle can be more than one degree from
    /// the pivot. Permit convergence only along the actual sight line,
    /// ahead of the muzzle and inside the gunner's elevation limits.
    pub(super) fn split_gun_converges(&self, i: usize, a: &Aimer, from: &Vector3, target: &Vector3) -> bool {
        if i == 0 || !a.posed { return false; }
        let p = self.pose.as_ref().unwrap();
        let Some(parent) = a.bone.and_then(|node| p.rig.tree.node(node).parent) else { return false };
        let limits = self.seats[i].pitch_limits;
        if !p.seats[i].split_gun(parent, limits, a) { return false; }
        let mut sight = *target;
        sight.sub(&self.aim_origin(i));
        if sight.dot(&a.facing) <= sight.length() * math::cos(AIMED) { return false; }
        let mut shot = *target;
        shot.sub(from);
        if shot.dot(&a.facing) <= 0. { return false; }
        let mut q = Quaternion::default();
        let (mut at, mut scale) = (Vector3::default(), Vector3::default());
        p.rig.tree.node(parent).matrix_world.decompose(&mut at, &mut q, &mut scale);
        split_gun_elevation_in_limits(&q, &shot, limits)
    }

    /// aimSeats: the point each manned seat's guns turn to, and
    /// how fast each seat's aim turns.
    fn aim_seats<W: VehicleWorld>(&mut self, w: &mut W, dt: f64) {
        for i in 0..self.seats.len() {
            let aim_yaw = self.seats[i].aim_yaw;
            {
                let sp = &mut self.pose.as_mut().unwrap().seats[i];
                if let Some(last) = sp.last_yaw {
                    sp.yaw_rate += (angle(aim_yaw - last) / dt - sp.yaw_rate) * (1.0 - math::exp(-12.0 * dt));
                }
                sp.last_yaw = Some(aim_yaw);
            }
            let player = self.driver && i == self.seat_index;
            debug_assert!(!player, "the page's player has no seat in a world");
            if !player && !self.crewed(i) {
                continue;
            }
            let origin = self.aim_origin(i);
            let sp = &self.pose.as_ref().unwrap().seats[i];
            let direction = if sp.aiming { sp.aim } else { self.seat_forward(i) };
            let hit = if self.is_human_seat(i) {
                w.cast_sight(&origin, &direction, AIM_REACH, self.body)
            } else {
                w.cast(&origin, &direction, AIM_REACH, Some(self.body))
            };
            let mut far = match hit {
                Some(h) => h.distance,
                None => AIM_REACH,
            };
            if let Some(distance) = w.raycast_units(&origin, &direction, far) {
                far = distance;
            }
            let mut target = origin;
            target.add_scaled_vector(&direction, far);
            self.pose.as_mut().unwrap().seats[i].target = Some(target);
        }
    }

    fn empty_gun(&self, i: usize) -> bool {
        self.keep_guns && self.seats[i].lease.is_none() && !(self.driver && i == self.seat_index)
    }

    fn pose_guns(&mut self, dt: f64) {
        if self.keep_guns {
            for i in 0..self.seats.len() {
                if self.empty_gun(i) { self.pose_seat(i, 0.0); }
            }
        }
        if !self.empty_gun(self.seat_index) { self.pose_seat(self.seat_index, dt); }
        for i in 0..self.seats.len() {
            if i != self.seat_index && self.crewed(i) { self.pose_seat(i, dt); }
        }
    }

    /// poseSeat: a seat's turret node swung to its aim, and its
    /// aimers turned toward its target (a turn only with time, dt > 0).
    fn pose_seat(&mut self, i: usize, dt: f64) {
        let (aim_yaw, pitch) = (self.seats[i].aim_yaw, self.seats[i].pitch);
        let empty = self.empty_gun(i);
        let human = self.is_human_seat(i);
        let seats = &self.seats; let driver = self.driver; let seat_index = self.seat_index;
        let p = self.pose.as_mut().unwrap();
        let root = p.rig.root;
        let turret = p.seats[i].turret;
        if empty { p.seats[i].target = None; }
        let target = p.seats[i].target;
        if let Some(turret) = turret {
            let root_q = p.rig.tree.node(root).quaternion;
            let mut inv_root = root_q;
            inv_root.invert();
            let aim_dir = aim_vector(aim_yaw, pitch);
            let mut local_aim = aim_dir;
            local_aim.apply_quaternion(&inv_root);
            let mut local_yaw = math::atan2(local_aim.x, local_aim.z);
            let local_pitch = math::atan2(local_aim.y, hypot(local_aim.x, local_aim.z));
            let has_split = i > 0 && p.seats[i].weapons.iter().any(|w| {
                w.aimers.iter().any(|a| {
                    a.bone.and_then(|b| p.rig.tree.node(b).parent)
                        .is_some_and(|parent| p.seats[i].split_gun(parent, seats[i].pitch_limits, a))
                })
            });
            if p.seats[i].pitch_factor == 0.0 && !has_split {
                // Only a person's target lies along the seat's aim. A bot's lies where
                // it wants to aim, and its ring still turns at the seat's own rate.
                let want_corr = target.filter(|_| human).and_then(|t| {
                    p.rig.tree.update_world_matrix(turret, true, false);
                    let mut at = Vector3::default();
                    p.rig.tree.get_world_position(turret, &mut at);
                    let mut to_target = t;
                    to_target.sub(&at);
                    if to_target.dot(&aim_dir) > 0.0 && to_target.length_sq() > 1e-6 {
                        to_target.apply_quaternion(&inv_root);
                        Some(angle(math::atan2(to_target.x, to_target.z) - local_yaw))
                    } else {
                        None
                    }
                }).unwrap_or(0.0);
                if !human {
                    p.seats[i].ring_corr = 0.0;
                } else if dt > 0.0 {
                    p.seats[i].ring_corr = approach(
                        p.seats[i].ring_corr,
                        want_corr,
                        bfe_presentation::vehicles::RING_CORR_RATE * dt,
                    );
                }
                local_yaw += p.seats[i].ring_corr;
            }
            let sp = &p.seats[i];
            let q2 = look_basis(&aim_vector(sp.yaw_factor * local_yaw, sp.pitch_factor * local_pitch), &sp.up);
            let parent = p.rig.tree.node(turret).parent.expect("a turret's parent");
            let mut q = Quaternion::default();
            p.rig.tree.get_world_quaternion(parent, &mut q);
            q.invert();
            q.multiply(&root_q).multiply(&q2);
            p.rig.tree.node_mut(turret).copy_quaternion(&q);
            p.rig.tree.update_matrix_world(turret, true);
        }
        for wi in 0..p.seats[i].weapons.len() {
            for ai in 0..p.seats[i].weapons[wi].aimers.len() {
                let Some(bone) = p.seats[i].weapons[wi].aimers[ai].bone else { continue };
                if Some(bone) == turret {
                    let m = p.rig.tree.node(bone).matrix_world;
                    let a = &mut p.seats[i].weapons[wi].aimers[ai];
                    a.facing.set(0.0, 0.0, 1.0).transform_direction(&m);
                    continue;
                }
                let rest = p.rig.bind_q[p.rig.bone_index(bone).expect("an aimer's bone")];
                let parent = p.rig.tree.node(bone).parent.expect("an aimer's parent");
                p.rig.tree.update_world_matrix(parent, true, false);
                let parent_world = p.rig.tree.node(parent).matrix_world;
                let bone_position = p.rig.tree.node(bone).position;
                let sp = &p.seats[i];
                let split = i > 0 && sp.split_gun(parent, seats[i].pitch_limits, &sp.weapons[wi].aimers[ai]);
                let a = &mut p.seats[i].weapons[wi].aimers[ai];
                if split {
                    let (mut at, mut q, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
                    parent_world.decompose(&mut at, &mut q, &mut scale);
                    q.multiply(&rest).invert();
                    let mut v = aim_vector(aim_yaw, pitch);
                    v.apply_quaternion(&q);
                    let [lo, hi] = seats[i].pitch_limits;
                    a.yaw = 0.0;
                    a.pitch = clamp(math::atan2(v.y, hypot(v.x, v.z)), lo, hi);
                    a.in_limits = Some(true);
                } else if empty || dt > 0.0 {
                    let mut v;
                    let mut q = Quaternion::default();
                    if let Some(target) = target {
                        v = target;
                        let mut to_local = parent_world;
                        to_local.invert();
                        q.copy(&rest).invert();
                        v.apply_matrix4(&to_local).sub(&bone_position).apply_quaternion(&q);
                    } else {
                        let (mut at, mut scale) = (Vector3::default(), Vector3::default());
                        parent_world.decompose(&mut at, &mut q, &mut scale);
                        v = aim_vector(aim_yaw, pitch);
                        q.multiply(&rest).invert();
                        v.apply_quaternion(&q);
                    }
                    let ([y0, y1], [p0, p1]) = (a.yaw_limits, a.pitch_limits);
                    let step = a.yaw_rate * dt;
                    let want_yaw = math::atan2(v.x, v.z);
                    let mut yaw = if empty { want_yaw } else { a.yaw + clamp(angle(want_yaw - a.yaw), -step, step) };
                    if a.wrap_yaw && yaw < 0.0 {
                        yaw += 2.0 * std::f64::consts::PI;
                    }
                    let want_pitch = if y0 == 0.0 && y1 == 0.0 && p0 < p1 && v.z > 1e-6 {
                        math::atan2(v.y, v.z)
                    } else {
                        math::atan2(v.y, hypot(v.x, v.z))
                    };
                    let pitch = if empty { want_pitch } else { approach(a.pitch, want_pitch, a.pitch_rate * dt) };
                    a.in_limits = Some((y0 == y1 || (yaw >= y0 && yaw <= y1)) && (p0 == p1 || (pitch >= p0 && pitch <= p1)));
                    a.yaw = clamp(yaw, y0, y1);
                    a.pitch = clamp(pitch, p0, p1);
                }
                let mut turn = rest;
                let mut q = Quaternion::default();
                q.set_from_axis_angle(&UP, a.yaw);
                turn.multiply(&q);
                let mut q2 = Quaternion::default();
                q2.set_from_axis_angle(&RIGHT, -a.pitch);
                turn.multiply(&q2);
                let parent_world = p.rig.tree.node(parent).matrix_world;
                a.facing.set(0.0, 0.0, 1.0).apply_quaternion(&turn).transform_direction(&parent_world);
                a.posed = a.owner < 0 || !(seats[a.owner as usize].lease.is_some() || driver && seat_index == a.owner as usize);
                if a.posed {
                    p.rig.tree.node_mut(bone).copy_quaternion(&turn);
                    p.rig.tree.update_matrix_world(bone, true);
                }
            }
            for ai in 0..p.seats[i].weapons[wi].aimers.len() {
                p.seats[i].weapons[wi].aimers[ai].on_target = false;
                let (Some(target), Some(bone)) = (target, p.seats[i].weapons[wi].aimers[ai].bone) else { continue };
                let mut v = Vector3::default();
                p.rig.tree.get_world_position(bone, &mut v);
                v.sub(&target).negate();
                let span = v.length();
                let a = &mut p.seats[i].weapons[wi].aimers[ai];
                a.on_target = span > 1e-3 && v.dot(&a.facing) > span * math::cos(AIMED);
            }
        }
    }

    /// recoilBarrels: each barrel back along its z by its kick.
    fn recoil_barrels<W: VehicleWorld>(&mut self, w: &mut W) {
        let now = w.clock();
        self.recoil_barrels_at(now);
    }

    /// recoilBarrels on the clock reading `now`.
    fn recoil_barrels_at(&mut self, now: f64) {
        let p = self.pose.as_mut().unwrap();
        for seat in &p.seats {
            for weapon in &seat.weapons {
                for m in &weapon.muzzles {
                    let (Some(barrel), Some(rest)) = (m.barrel, m.rest) else { continue };
                    let kick = match m.kick_at {
                        None => 0.0,
                        Some(at) => v8math::max(0.0, 1.0 - 4.0 * (now - at)),
                    };
                    p.rig.tree.node_mut(barrel).position = rest;
                    if kick > 0.0 {
                        if let Some(recoil) = m.recoil.filter(|&r| super::hull::truthy(r)) {
                            let mut axis = Vector3::new(0.0, 0.0, 1.0);
                            let q = p.rig.tree.node(barrel).quaternion;
                            axis.apply_quaternion(&q);
                            p.rig.tree.node_mut(barrel).position.add_scaled_vector(&axis, -recoil * kick);
                        }
                    }
                }
            }
        }
    }

    /// walk: the walk cycle advanced by a tick.
    pub fn walk(&mut self, dt: f64) {
        let speed = hypot(self.velocity.x, self.velocity.z);
        let (vx, vz, yaw, creature) = (self.velocity.x, self.velocity.z, self.yaw, self.creature);
        let p = self.pose.as_mut().unwrap();
        if !p.has_pose || dt <= 0.0 {
            return;
        }
        let clips = p.clips.as_ref();
        let (left, right) = (clips.and_then(|c| c.left.as_ref()), clips.and_then(|c| c.right.as_ref()));
        let length = left.map_or(0.0, |c| or_zero(c.duration)) + right.map_or(0.0, |c| or_zero(c.duration));
        let moving = speed > 0.05 && left.is_some() && right.is_some() && length > 0.0;
        p.walk_blend += ((if moving { 1.0 } else { 0.0 }) - p.walk_blend) * (1.0 - math::exp(-8.0 * dt));
        if let (true, Some(left), Some(right), true) = (p.walk_blend > 0.0001, left, right, length > 0.0) {
            let natural = v8math::max(0.1, (left.stride + right.stride) / length);
            let forward_speed = vx * math::sin(yaw) + vz * math::cos(yaw);
            let direction = if creature && forward_speed < 0.0 { -1.0 } else { 1.0 };
            p.walk_phase = ((p.walk_phase + dt * speed / natural * direction) % length + length) % length;
        }
    }

    /// applyPose: the bones from the walk cycle (the idle clip
    /// at the hull's age under the walk clips at its phase, by its blend),
    /// then the legs lifted toward the higher ground.
    fn apply_pose(&mut self) {
        let p = self.pose.as_mut().unwrap();
        if !p.has_pose {
            return;
        }
        let count = p.rig.bones.len();
        let root = p.rig.pose_root.unwrap_or(-1);
        let mut pose = p.work.walk.take().unwrap_or_else(|| Pose::new(count, root));
        p.sample_walk(&mut pose, p.walk_phase);
        apply(&mut pose, &mut p.rig);
        p.work.walk = Some(pose);
        self.lift_legs();
    }

    /// liftLegs: each leg pair's legs drawn toward the pose with
    /// the foot on the higher ground lifted, by how much higher it is.
    fn lift_legs(&mut self) {
        let Some(sides) = self.leg_side.as_ref() else { return };
        let p = self.pose.as_mut().unwrap();
        let (Some(legs), Some(clips)) = (p.leg_pairs.as_ref(), p.clips.as_ref()) else { return };
        if clips.lift_left.is_none() || clips.lift_right.is_none() { return }
        let count = p.rig.bones.len();
        // legBones: the bones under each pair's two leg bones, in bone order.
        p.work.leg_bones.get_or_insert_with(|| legs
            .names
            .iter()
            .map(|pair| {
                let mut under: Vec<NodeId> = Vec::new();
                for name in pair {
                    if let Some(node) = p.rig.by_name.get(name).map(|i| p.rig.bones[i]) {
                        p.rig.tree.traverse(node, &mut |b| under.push(b));
                    }
                }
                (0..count).filter(|&i| under.contains(&p.rig.bones[i])).collect()
            })
            .collect());
        let mut lp = p.work.lift.take().unwrap_or_else(|| Pose::new(count, p.rig.pose_root.unwrap_or(-1)));
        for n in 0..p.work.leg_bones.as_ref().map_or(0, Vec::len) {
            let Some(weight) = p.sample_lift(&mut lp, sides, n) else { continue };
            for &i in &p.work.leg_bones.as_ref().unwrap()[n] {
                let Some((q, target)) = lifted_bone(&lp, i) else { continue };
                let bone = p.rig.tree.node_mut(p.rig.bones[i]);
                bone.slerp_quaternion(&q, weight);
                bone.position.lerp(&target, weight);
            }
        }
        p.work.lift = Some(lp);
    }

    /// feelLegs: each leg pair's ground under its feet as drawn
    /// (legSide, from the placed root), the hull's own body out of the casts.
    fn feel_legs<W: VehicleWorld>(&mut self, w: &mut W, dt: f64) {
        let swbf2 = self.legs.as_ref().is_some_and(|l| l.swbf2);
        let p = self.pose.as_mut().unwrap();
        let Some(legs) = p.leg_pairs.as_ref() else { return };
        if self.creature || !(dt > 0.0) {
            return;
        }
        let l = legs.ray_length;
        let root = p.rig.root;
        let r = p.rig.tree.node_mut(root).rotation();
        let root_position = p.rig.tree.node(root).position;
        let mut q = Quaternion::default();
        q.set_from_euler(&three::Euler::new(r.x, r.y, r.z, EulerOrder::YXZ));
        if self.leg_side.is_none() {
            let mut sides = std::mem::take(&mut self.leg_side_scratch);
            sides.resize(legs.at.len(), 0.0);
            self.leg_side = Some(sides);
        }
        let enabled = w.body_enabled(self.body);
        w.enable_body(self.body, false);
        for (i, pair) in legs.at.iter().enumerate() {
            let mut h = [0.0; 2];
            for (j, at) in pair.iter().enumerate() {
                let mut from = Vector3::new(at[0], at[1], at[2]);
                from.apply_quaternion(&q).add(&root_position);
                from.y += l;
                h[j] = match super::walker::leg_ray(w, &from, 2.0 * l, swbf2) {
                    Some(distance) => l - distance,
                    None => -l,
                };
            }
            let sides = self.leg_side.as_mut().unwrap();
            sides[i] += (clamp(-0.6 * (h[0] - h[1]), -1.0, 1.0) - sides[i]) * v8math::min(1.0, 0.4 * dt * 60.0);
        }
        w.enable_body(self.body, enabled);
    }
}

/// `x || 0` for a clip's duration.
fn or_zero(x: f64) -> f64 {
    super::hull::or_zero(x)
}

/// Pose.add: nothing for a missing clip or a weight at or under 1e-4.
fn add(pose: &mut Pose, clip: Option<&WalkClip>, time: f64, weight: f64, looping: bool) {
    let Some(clip) = clip else { return };
    if weight <= 1e-4 {
        return;
    }
    pose.add(&clip.clip, time, weight, looping);
}

/// Pose.apply: each touched bone's normalized quaternion and its
/// translation over its weight.
fn apply(pose: &mut Pose, rig: &mut HullRig) {
    pose.apply_out();
    for i in 0..rig.bones.len() {
        if pose.w[i] as f64 <= 1e-6 {
            continue;
        }
        let o = i * 7;
        let node = rig.tree.node_mut(rig.bones[i]);
        node.set_quaternion(pose.out[o], pose.out[o + 1], pose.out[o + 2], pose.out[o + 3]);
        node.position = Vector3::new(pose.out[o + 4], pose.out[o + 5], pose.out[o + 6]);
    }
}

/// A hull class's walk clips, from its template (rust/content): the pose
/// sampler's copy of each, its length and its stride. None for a template
/// without clips (`this.clips` null).
pub fn walk_clips(template: &bfe_content::content::VehicleTemplate, def: &bfe_content::value::Value) -> Option<WalkClips> {
    let clips = template.clips_of(def)?;
    let get = |name: &str| {
        clips.get(name).map(|c| WalkClip { clip: std::rc::Rc::new(crate::rig::content::clip(c)), duration: c.duration, stride: c.stride })
    };
    Some(WalkClips {
        idle: get("idle"),
        left: get("walk_leftfoot_rightfoot"),
        right: get("walk_rightfoot_leftfoot"),
        lift_left: get("leftfoot_up"),
        lift_right: get("rightfoot_up"),
    })
}

/// A walker class's leg pairs (`def.fx.legs`), or None without legs.
pub fn leg_pairs(def: &bfe_content::value::Value) -> Option<LegPairs> {
    let legs = def.get("fx")?.get("legs")?;
    let num = |v: Option<&bfe_content::value::Value>| v.and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
    let mut out = LegPairs { ray_length: num(legs.get("rayLength")), at: Vec::new(), names: Vec::new() };
    for pair in legs.get("pairs").and_then(|p| p.as_array()).map(|a| a.iter().collect::<Vec<_>>()).unwrap_or_default() {
        let foot = |which: &str| {
            let f = pair.get(which);
            let at = f.and_then(|f| f.get("at"));
            let c = |i: usize| at.and_then(|a| a.as_array()).and_then(|a| a.get(i)).and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
            let name = f.and_then(|f| f.get("leg")).and_then(|l| l.as_str()).unwrap_or("").to_string();
            ([c(0), c(1), c(2)], name)
        };
        let (left, right) = (foot("left"), foot("right"));
        out.at.push([left.0, right.0]);
        out.names.push([left.1, right.1]);
    }
    Some(out)
}

/// ninePose(view, yaw, pitch, yawRate): where a 9-pose rider's
/// clip is sampled, (pitch, turn) each in -1..1: the seat's pitch across
/// its limits; its yaw across a limited arc (from the hull's heading, a
/// wrapped arc's back half past 2pi), else how fast it turns against the
/// seat's turn rate.
pub fn nine_pose(pitch_limits: [f64; 2], yaw_limits: Option<[f64; 2]>, wrap_yaw: bool, turn_rate: f64, yaw: f64, pitch: f64, yaw_rate: f64) -> (f64, f64) {
    let (low, high) = (pitch_limits[0], pitch_limits[1]);
    let p = if high > low { clamp(2.0 * ((high - pitch) / (high - low) - 0.5), -1.0, 1.0) } else { 0.0 };
    let t = match yaw_limits {
        Some([a, b]) if b - a < 1.5 * std::f64::consts::PI => {
            let y = if wrap_yaw && yaw < 0.0 { yaw + 2.0 * std::f64::consts::PI } else { yaw };
            if b > a {
                clamp(2.0 * ((y - a) / (b - a) - 0.5), -1.0, 1.0)
            } else {
                0.0
            }
        }
        _ => clamp(yaw_rate / v8math::max(turn_rate, 1e-3), -1.0, 1.0),
    };
    (p, t)
}

#[cfg(test)]
mod gunner_tests {
    use super::{aim_vector, seat_aim_origin, Matrix4, Quaternion, SeatAimOrigin, Vector3, UP};
    use crate::vehicles::build::{build, HullSource};
    use crate::vehicles::firing::WeaponGeometry;
    use bfe_content::{content::VehicleTemplate, json::parse};

    #[test]
    fn a_gunner_placed_by_his_pivot_alone_aims_from_the_cabin() {
        let level = Quaternion::default();
        let seat = SeatAimOrigin {
            seat: 1, flying: false, first_person: true, has_turret: false,
            position: Vector3::new(100.0, 20.0, -40.0), drawn_q: level, flight_q: level,
            aim_yaw: 0.6, pitch: -0.2, dir: aim_vector(0.6, -0.2),
            eye: Vector3::default(), center: Vector3::default(), offset: Vector3::default(),
            tilt: 0.0, pivot: Vector3::new(0.0, 8.0, 0.0), up: UP,
        };
        let from = seat_aim_origin(&seat);
        assert!((from.x - 100.0).abs() < 1e-9 && (from.y - 28.0).abs() < 1e-9 && (from.z + 40.0).abs() < 1e-9,
            "the side gunner aims from the cabin, not from between the walker's feet: {from:?}");
        // A rider with an eye of his own keeps it on the hull, whatever his pivot.
        let rider = seat_aim_origin(&SeatAimOrigin { eye: Vector3::new(0.5, 1.5, -1.0), ..seat });
        assert!((rider.x - 100.5).abs() < 1e-9 && (rider.y - 21.5).abs() < 1e-9, "{rider:?}");
    }

    #[test]
    fn a_split_turret_fires_from_the_elevated_tip_even_off_target() {
        // Build through the ordinary seat and muzzle bindings. No vehicle,
        // weapon or node names from a particular game's library are needed.
        let rig = parse(r#"{"bones":[
            {"name":"ring","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,3,0,1]},
            {"name":"tube","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
            {"name":"tip","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,8.5,1]}
        ]}"#).unwrap();
        let shape = parse(r#"{"positions":[-1,0,0,1,0,1,0,2,2],"indices":[]}"#).unwrap();
        let template = VehicleTemplate {
            name: "walker".into(), rig, parts: Default::default(), shape: bfe_content::collision::json_shape(&shape),
            clips: None, wheel_radii: vec![], muzzle_tips: vec![], gear_foot: None,
        };
        for (swbf2, down) in [(false, 10), (true, 15)] {
            let def = parse(&r#"{"base":"commandwalker","model":"walker","seats":[{},{
                "settings":{"TurretNodeName":"ring","PitchLimits":"-15 DOWN","PitchTurnFactor":"0"},
                "weapons":[{"aimers":[{"node":"tube","AimerPitchLimits":"-0 0","AimerYawLimits":"-0 0",
                     "FirePointName":"tip"}]}]}]}"#.replace("DOWN", &down.to_string())).unwrap();
            let src = HullSource { name: "walker", def: &def, template: &template, slot: 0,
                slot_matrix: &Matrix4::default().elements, swbf2 };
            let (mut h, _) = build(&src, 0, Default::default(), 0);
            h.yaw = 0.62;
            h.seat_index = 1;
            let tip = h.pose.as_ref().unwrap().rig.named(Some("tip")).unwrap();
            let keys = WeaponGeometry { direction_nodes: vec![Some(tip)], outside_limits: vec![0.], ..Default::default() };
            let [lo, hi] = h.seats[1].pitch_limits;
            assert!((lo.to_degrees() + f64::from(down)).abs() < 1e-8 && (hi.to_degrees() - 15.).abs() < 1e-8);
            for (yaw, pitch) in [(0.7, hi), (-0.8, lo), (3.4, 0.), (-3.5, hi)] {
                h.seats[1].aim_yaw = yaw;
                h.seats[1].pitch = pitch;
                let expected = aim_vector(yaw, pitch);
                // A target well off-axis exercises the firing node's +Z,
                // without the small on-target convergence correction.
                let target = Vector3::new(0., 100., 0.);
                h.pose.as_mut().unwrap().seats[1].target = Some(target);
                h.seed(0.);
                h.pose_seat(1, 1. / 60.);
                let mut from = Vector3::default();
                let m = h.muzzle_of_seat(1, 0, &keys, |_| 0., &mut from);
                assert_eq!((m.aimer, m.node), (Some(0), Some(tip)));
                assert!(!h.held_by_limits(1, 0, m.aimer, &keys));
                let direction = h.shot_direction(1, 0, m.aimer, &keys, &from, Some(&target), None);
                assert!(direction.dot(&expected) > 1. - 1e-10, "{direction:?} vs {expected:?}");
                let mut muzzle = Vector3::new(0., 4., 0.);
                muzzle.add_scaled_vector(&expected, 8.5);
                assert!(from.sub(&muzzle).length_sq() < 1e-10, "tip error {from:?}");
            }
            h.pose.as_mut().unwrap().seats[1].eye.set(0., 2., 5.);
            h.seats[1].aim_yaw = 0.;
            h.seats[1].pitch = 0.;
            for (distance, converges) in [(25., true), (4., false), (1., false)] {
                let mut target = h.seat_eye(1);
                target.z += distance;
                h.pose.as_mut().unwrap().seats[1].target = Some(target);
                h.seed(0.);
                let mut from = Vector3::default();
                let m = h.muzzle_of_seat(1, 0, &keys, |_| 0., &mut from);
                let fired = h.shot_direction(1, 0, m.aimer, &keys, &from, Some(&target), None);
                assert!(fired.z > 0.);
                if converges {
                    target.sub(&from).normalize();
                    assert!(target.dot(&fired) > 1. - 1e-10);
                } else {
                    assert!(fired.y.abs() < 1e-10, "point behind the muzzle or outside elevation limits");
                }
            }
        }
    }

    #[test]
    fn vehicle_aim_fixes_cover_barrels_pitched_turrets_split_axes_chase_origin_and_zero_aimers() {
        // 1. Empty-name barrel entry with BarrelLength keeps FirePointName and source_aimer,
        //    or places a BarrelLength marker along the aimer bone when no FirePointName exists.
        let rig = parse(r#"{"bones":[
            {"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"name":"gun","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.5,1,1]},
            {"name":"hp_fire","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.7,1]},
            {"name":"wing","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,2,0,0,1]},
            {"name":"ring","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,3,0,1]},
            {"name":"barrel_p","parent":4,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.5,1,1]},
            {"name":"lgun_x","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,1.5,1,0,1]},
            {"name":"lgun_y","parent":6,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,1,1]}
        ]}"#).unwrap();
        let shape = parse(r#"{"positions":[-1,0,0,1,0,1,0,2,2],"indices":[]}"#).unwrap();
        let template = VehicleTemplate {
            name: "test".into(), rig, parts: Default::default(), shape: bfe_content::collision::json_shape(&shape),
            clips: None, wheel_radii: vec![], muzzle_tips: vec![], gear_foot: None,
        };
        let def = parse(r#"{"base":"hover","model":"test",
            "settings":{"EyePointOffset":"0 1 0","TrackCenter":"0 5 0","TrackOffset":"0 0 8","TiltValue":"5"},
            "seats":[
                {"settings":{"EyePointOffset":"0 1 0","TrackCenter":"0 5 0","TrackOffset":"0 0 8","TiltValue":"5"},
                 "weapons":[
                    {"aimers":[{"node":"gun","FirePointName":"hp_fire","AimerYawLimits":"-25 25","AimerPitchLimits":"-15 15","barrels":[{"BarrelLength":"2.0"}]}]},
                    {"aimers":[{"node":"wing","AimerYawLimits":"-25 25","AimerPitchLimits":"-15 15","barrels":[{"BarrelLength":"2.5"}]}]},
                    {"aimers":[
                        {"node":"lgun_x","HierarchyLevel":"1","AimerYawLimits":"0 0","AimerPitchLimits":"-30 90"},
                        {"node":"lgun_y","AimerYawLimits":"-30 30","AimerPitchLimits":"0 0"}
                    ]},
                    {"aimers":[]}
                 ]},
                {"settings":{"TurretNodeName":"ring","PitchTurnFactor":"0","PitchLimits":"-30 30","EyePointOffset":"0 2 0"},
                 "weapons":[
                    {"aimers":[{"node":"barrel_p","AimerYawLimits":"0 0","AimerPitchLimits":"-30 60"}]}
                 ]}
            ]}"#).unwrap();
        let src = HullSource { name: "test", def: &def, template: &template, slot: 0,
            slot_matrix: &Matrix4::default().elements, swbf2: false };
        let (mut h, _) = build(&src, 0, Default::default(), 0);
        // Empty-name barrels preserve hp_fire + source_aimer=Some(0) on w0,
        // and create a BarrelLength=2.5 marker + source_aimer=Some(0) on w1.
        assert_eq!(h.pose.as_ref().unwrap().rig.seats[0].weapons[0].muzzles.len(), 1);
        assert_eq!(h.pose.as_ref().unwrap().rig.seats[0].weapons[0].muzzles[0].source_aimer, Some(0));
        assert_eq!(h.pose.as_ref().unwrap().rig.seats[0].weapons[1].muzzles.len(), 1);
        assert_eq!(h.pose.as_ref().unwrap().rig.seats[0].weapons[1].muzzles[0].source_aimer, Some(0));

        // 2. Chase camera aim_origin in 3P sits on the camera ray (higher than EyePointOffset).
        h.seats[0].lease = Some(super::super::hull::Lease { network_human: true, first_person: false, ..Default::default() });
        let o3 = h.aim_origin(0);
        h.seats[0].lease.as_mut().unwrap().first_person = true;
        let o1 = h.aim_origin(0);
        assert!(o3.y - o1.y > 3.5, "3P aim_origin should sit on elevated chase ray: o3={o3:?} o1={o1:?}");

        // 3. Pitched + banked hull: yaw-only turret ring (s1) + pitch-only child barrel_p hits target accurately.
        h.yaw = 0.7;
        h.tilt = 0.22;
        h.roll = 0.25;
        h.seat_index = 1;
        h.seats[1].aim_yaw = 1.1;
        h.seats[1].pitch = 0.12;
        let dir1 = aim_vector(1.1, 0.12);
        let mut target1 = h.seat_eye(1);
        target1.add_scaled_vector(&dir1, 80.0);
        h.pose.as_mut().unwrap().seats[1].target = Some(target1);
        h.seed(0.0);
        for _ in 0..120 { h.pose_seat(1, 1.0 / 60.0); }
        let a1 = &h.pose.as_ref().unwrap().seats[1].weapons[0].aimers[0];
        assert!(a1.on_target, "yaw-only turret + pitch-only aimer must stay on target when pitched and banked");

        // 4. Split-axis pure-pitch parent (lgun_x) + pure-yaw child (lgun_y) hits off-axis target.
        h.seat_index = 0;
        h.tilt = 0.0;
        h.roll = 0.0;
        h.yaw = 0.0;
        h.seats[0].aim_yaw = 0.2;
        h.seats[0].pitch = 0.35;
        let target2 = Vector3::new(10.0, 18.0, 40.0);
        h.pose.as_mut().unwrap().seats[0].target = Some(target2);
        h.seed(0.0);
        for _ in 0..120 { h.pose_seat(0, 1.0 / 60.0); }
        let a_child = &h.pose.as_ref().unwrap().seats[0].weapons[2].aimers[1];
        assert!(a_child.on_target, "pure-pitch parent + pure-yaw child must converge on off-axis target");

        // 5. 0-aimer weapon (w3): human converges on target ahead of muzzle, while a bot fires along fallback.
        let keys0 = WeaponGeometry::default();
        let from = Vector3::new(2.0, 0.0, 0.0);
        let tgt = Vector3::new(0.0, 0.0, 40.0);
        let fb = Vector3::new(0.0, 0.0, 1.0);
        let mut ideal = tgt; ideal.sub(&from).normalize();
        // Human seat: converges onto target.
        h.seats[0].lease = Some(super::super::hull::Lease { network_human: true, ..Default::default() });
        let shot_human = h.shot_direction(0, 3, None, &keys0, &from, Some(&tgt), Some(&fb));
        assert!(shot_human.dot(&ideal) > 1.0 - 1e-10, "human on 0-aimer weapon should converge on target ahead of muzzle");
        // Bot seat: fires strictly along fallback (bot_aim), exact pre-fix behaviour.
        h.seats[0].lease = Some(super::super::hull::Lease { human: false, network_human: false, ..Default::default() });
        let shot_bot = h.shot_direction(0, 3, None, &keys0, &from, Some(&tgt), Some(&fb));
        assert!(shot_bot.dot(&fb) > 1.0 - 1e-12, "bot on 0-aimer weapon must fire along fallback, not converge");

        // 6. Banking hull (14 deg roll) with sight 2.5 m above yaw-only turret ring:
        // when target distance jumps from 60 m to 5 m, the ring correction slews smoothly
        // at <= RING_CORR_RATE * dt per tick instead of snapping ~6.5 deg in one tick.
        h.yaw = 0.0;
        h.tilt = 0.0;
        h.roll = 14.0_f64.to_radians();
        h.seat_index = 1;
        h.seats[1].aim_yaw = 0.0;
        h.seats[1].pitch = 0.0;
        h.seats[1].lease = Some(super::super::hull::Lease { network_human: true, ..Default::default() });
        h.pose.as_mut().unwrap().seats[1].ring_corr = 0.0;
        let sight_origin = Vector3::new(0.0, 5.5, 0.0); // 2.5 m above ring at y=3
        let dt = 1.0 / 60.0;
        h.pose.as_mut().unwrap().seats[1].target = Some(Vector3::new(sight_origin.x, sight_origin.y, 60.0));
        h.seed(0.0);
        for _ in 0..30 { h.pose_seat(1, dt); }
        let corr_far = h.pose.as_ref().unwrap().seats[1].ring_corr;
        // Now target jumps from 60 m to 5 m in one tick.
        h.pose.as_mut().unwrap().seats[1].target = Some(Vector3::new(sight_origin.x, sight_origin.y, 5.0));
        h.pose_seat(1, dt);
        let corr_after_1 = h.pose.as_ref().unwrap().seats[1].ring_corr;
        let step1 = (corr_after_1 - corr_far).abs();
        let max_step = bfe_presentation::vehicles::RING_CORR_RATE * dt + 1e-9;
        assert!(step1 <= max_step, "ring correction jumped {step1:.4} rad in one tick (max {max_step:.4})");
        assert!(step1 > 0.01, "ring correction should start moving toward the near target");
        // Settles cleanly within ~15 ticks (0.25 s).
        for _ in 0..20 { h.pose_seat(1, dt); }
        let corr_settled = h.pose.as_ref().unwrap().seats[1].ring_corr;
        assert!((corr_settled - corr_far).abs() > 0.05, "ring should finish converging to the rolled near target");

        // 7. A bot that wants to aim 40 degrees off its seat's aim: its ring stays at the
        // seat's aim, which turns at the seat's own rate, and gains nothing from the target.
        h.seats[1].lease = Some(super::super::hull::Lease::default());
        let wanted = aim_vector(40.0_f64.to_radians(), 0.0);
        h.pose.as_mut().unwrap().seats[1].target = None;
        h.pose_seat(1, dt);
        let turret = h.pose.as_ref().unwrap().seats[1].turret.expect("a turret ring");
        let ring = |h: &super::super::hull::Hull| h.pose.as_ref().unwrap().rig.tree.node(turret).quaternion;
        let at_seat = ring(&h);
        h.pose.as_mut().unwrap().seats[1].target = Some(Vector3::new(wanted.x * 40.0, 5.5, wanted.z * 40.0));
        for _ in 0..30 { h.pose_seat(1, dt); }
        let (now, corr) = (ring(&h), h.pose.as_ref().unwrap().seats[1].ring_corr);
        assert_eq!(corr, 0.0, "a bot's ring takes no correction");
        assert_eq!([now.x, now.y, now.z, now.w], [at_seat.x, at_seat.y, at_seat.z, at_seat.w], "a bot's ring stays at the seat's aim");
    }
}

/// Shared inputs for computing a human seat's camera aim origin in both
/// simulation (`Hull::aim_origin`) and client prediction (`online::hulls`).
#[derive(Clone, Copy, Debug)]
pub struct SeatAimOrigin {
    pub seat: usize,
    pub flying: bool,
    pub first_person: bool,
    pub has_turret: bool,
    pub position: Vector3,
    pub drawn_q: Quaternion,
    pub flight_q: Quaternion,
    pub aim_yaw: f64,
    pub pitch: f64,
    pub dir: Vector3,
    pub eye: Vector3,
    pub center: Vector3,
    pub offset: Vector3,
    pub tilt: f64,
    pub pivot: Vector3,
    pub up: Vector3,
}

/// Whether a seat's first-person eye is a point on the whole hull (the pilot's, and a
/// rider's with no turret), not one turned about the seat's own pivot. A seat whose eye is
/// left at zero has its place in the pivot alone (the AT-ST's side gunner, eight metres up):
/// on the hull it would look and aim from the ground between the walker's feet.
pub fn eye_on_hull(seat: usize, has_turret: bool, eye: &Vector3, pivot: &Vector3) -> bool {
    seat == 0 || (!has_turret && !(eye.length_sq() == 0.0 && pivot.length_sq() > 0.0))
}

/// Camera aim origin shared between server simulation and client prediction:
/// the seat's eye in first person, else the chase camera's rest position
/// brought forward along the aim to the eye's plane.
pub fn seat_aim_origin(a: &SeatAimOrigin) -> Vector3 {
    let mut drawn_m = Matrix4::default();
    drawn_m.compose(&a.position, &a.drawn_q, &UNIT_SCALE);
    let mut drawn_e = three::Euler::default();
    drawn_e.set_from_quaternion(
        &a.drawn_q,
        Some(if a.flying { EulerOrder::XYZ } else { EulerOrder::YXZ }),
    );
    let drawn_yaw = drawn_e.y;
    let cam_seat_frame = || {
        let mut frame = Matrix4::default();
        let base_q = if a.flying {
            a.drawn_q
        } else {
            let mut q = Quaternion::default();
            q.set_from_axis_angle(&UP, drawn_yaw);
            q
        };
        frame.compose(&a.position, &base_q, &UNIT_SCALE);
        if a.seat != 0 {
            let q2 = look_basis(&aim_vector(angle(a.aim_yaw - drawn_yaw), a.pitch), &a.up);
            let mut m = Matrix4::default();
            m.compose(&a.pivot, &q2, &UNIT_SCALE);
            frame.multiply(&m);
        }
        frame
    };
    if a.first_person {
        let mut e = a.eye;
        if eye_on_hull(a.seat, a.has_turret, &a.eye, &a.pivot) {
            e.apply_matrix4(&drawn_m);
        } else {
            e.apply_matrix4(&cam_seat_frame());
        }
        return e;
    }
    let mut tilt_q = Quaternion::default();
    tilt_q.set_from_axis_angle(&RIGHT, -a.tilt);
    let mut rest = if a.flying && a.seat == 0 {
        let mut flight_m = Matrix4::default();
        flight_m.compose(&a.position, &a.flight_q, &UNIT_SCALE);
        let mut up = UP;
        up.apply_quaternion(&a.flight_q);
        let mut back = Vector3::new(0.0, 0.0, -1.0);
        back.apply_quaternion(&a.flight_q);
        let mut cam_q = look_basis(&back, &up);
        cam_q.multiply(&tilt_q);
        let mut pivot = a.center;
        pivot.apply_matrix4(&flight_m);
        let mut off = a.offset;
        off.apply_quaternion(&cam_q).add(&pivot);
        off
    } else {
        let track_frame = if a.seat == 0 { drawn_m } else { cam_seat_frame() };
        let e = &track_frame.elements;
        let up = Vector3::new(e[4], e[5], e[6]);
        let mut back = a.dir;
        back.negate();
        let mut cam_q = look_basis(&back, &up);
        cam_q.multiply(&tilt_q);
        let mut pivot = a.center;
        pivot.apply_matrix4(&track_frame);
        let mut off = a.offset;
        off.apply_quaternion(&cam_q).add(&pivot);
        off
    };
    let mut clamp_ref = a.eye;
    if a.seat == 0 {
        clamp_ref.apply_matrix4(&drawn_m);
    } else {
        clamp_ref.apply_matrix4(&cam_seat_frame());
    }
    let mut delta = clamp_ref;
    delta.sub(&rest);
    let d = delta.dot(&a.dir);
    if d > 0.0 {
        rest.add_scaled_vector(&a.dir, d);
    }
    rest
}

/// Whether a split-gun shot vector lies inside the seat's elevation limits
/// measured in its turret parent's local frame (used by both simulation and client).
pub fn split_gun_elevation_in_limits(parent_q: &Quaternion, shot: &Vector3, limits: [f64; 2]) -> bool {
    let mut q = *parent_q;
    q.invert();
    let mut local_shot = *shot;
    local_shot.apply_quaternion(&q);
    let elevation = math::atan2(local_shot.y, hypot(local_shot.x, local_shot.z));
    (limits[0]..=limits[1]).contains(&elevation)
}
