//! A hull and its tick on the ground (`Vehicle`: tick,
//! aimCrew, steer, aimPlayerSeat, clampAim, holdYaw, syncBody, damage,
//! setHealth, the wheels and sleeping; src/vehicle-water.js
//! waterDamageStep).
//!
//! Field names are the JavaScript's, in snake case; what the hull holds for
//! the battle (its class's speeds, its box, its probes, its springs) sits
//! beside what it does (its pose, its rates, its seats' aim). A hull's
//! flight (`fly`) is the flight package's and not here.

use super::{hover, walker, BodyId, VehicleWorld};
use super::damage::HullDamageWorld;
use crate::gen::OrdnanceOwner;
use crate::rig::math;
use three::{clamp, Euler, EulerOrder, Matrix4, Quaternion, Vector3};
use v8math::{abs, sign};

pub(crate) const UP: Vector3 = Vector3::new(0.0, 1.0, 0.0);
pub(crate) const DOWN: Vector3 = Vector3::new(0.0, -1.0, 0.0);
const UNIT_SCALE: Vector3 = Vector3::new(1.0, 1.0, 1.0);
/// HOVER_REST: a hull at rest on its springs keeps a
/// tick's gravity in its velocity, and sleeps below this speed (m/s).
const HOVER_REST: f64 = 0.15;
/// UPDATES_PER_SECOND.
const UPDATES_PER_SECOND: f64 = 60.0;

/// `const angle = (v) => Math.atan2(Math.sin(v), Math.cos(v))` (vehicles.js 35).
#[inline(always)]
pub fn angle(v: f64) -> f64 {
    let s = math::sin(v);
    let c = math::cos(v);
    math::atan2(s, c)
}

/// `const approach = (v, target, delta) => v + clamp(target - v, -delta, delta)` (vehicles.js 36).
#[inline(always)]
pub fn approach(v: f64, target: f64, delta: f64) -> f64 {
    v + clamp(target - v, -delta, delta)
}

/// The side of a hull of side `team` that nobody is aboard: nobody's (0) for a class that is `neutral` while
/// empty, its own for a mobile command post. None before it first spawned.
pub fn left_team(neutral: bool, team: Option<f64>) -> Option<f64> {
    team.map(|team| if neutral { 0.0 } else { team })
}

/// JavaScript's truthiness of a number: false for 0, -0 and NaN.
#[inline(always)]
pub fn truthy(x: f64) -> bool {
    !(x == 0.0 || x.is_nan())
}

/// `x || 0` for a number: 0 (+0) for 0, -0 and NaN.
#[inline(always)]
pub fn or_zero(x: f64) -> f64 {
    if truthy(x) {
        x
    } else {
        0.0
    }
}

/// A seat's lease as the hull's tick reads it (SeatLease): a
/// person's (the player's own, `human`) or a unit's, a network player's
/// (`network_human`) or a bot's, and its frozen input's analogs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lease {
    pub human: bool,
    pub network_human: bool,
    pub first_person: bool,
    pub forward: f64,
    pub right: f64,
    pub turn: f64,
    pub pitch: f64,
    pub brake: bool,
    /// The unit on the seat (a tripped walker's credit).
    pub unit: Option<crate::store::Ref<crate::gen::Unit>>,
}

/// A seat: its aim's rates for a bot (aimCrew, from its section's TurnRate
/// and PitchRate over the class's) and limits (seatView), its aim, and who
/// holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seat {
    pub turn_rate: f64,
    pub pitch_rate: f64,
    pub pitch_limits: [f64; 2],
    pub yaw_limits: Option<[f64; 2]>,
    pub wrap_yaw: bool,
    pub aim_yaw: f64,
    pub pitch: f64,
    pub look_yaw: Option<f64>,
    pub look_pitch: Option<f64>,
    pub lease: Option<Lease>,
}

/// A wheel (the Hailfire's): its place across the hull, its radius, its turn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wheel {
    pub x: f64,
    pub radius: f64,
    pub phase: f64,
    pub previous: f64,
    /// Its turn at the start of the world tick (captureTick).
    pub tick_from: Option<f64>,
}

/// A walker's water damage (waterDamageRule).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterRule {
    pub interval: f64,
    pub amount: f64,
}

/// A hover spring (hoverClass: an AddSpringBody
/// sphere in the hull's frame, its travel and its six factors).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    pub at: Vector3,
    pub radius: f64,
    pub length: f64,
    pub factors: [f64; 6],
}

/// A hover class's keys (hoverClass).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HoverClass {
    pub altitude: f64,
    pub gravity_scale: f64,
    pub lift_spring: f64,
    pub lift_damp: f64,
    pub traction: f64,
    pub level_spring: f64,
    pub level_damp: f64,
    pub velocity_spring: f64,
    pub velocity_damp: f64,
    pub omega_x_spring: f64,
    pub omega_x_damp: f64,
    pub omega_z_spring: f64,
    pub omega_z_damp: f64,
    /// CollisionThreshold and CollisionScale (`crate::movement::soldier::contact_damage`).
    pub collision_threshold: [f64; 3],
    pub collision_scale: [f64; 3],
    /// Water carries it (`FloatsOnWater`, on unless the class turns it off).
    pub floats: bool,
    pub springs: Vec<Spring>,
}

/// A stick pushes a 2005 walker when its square is over this.
const THRUST_SQUARED: f64 = 0.01;

/// A walker's legs (the class's `fx.legs`, tools/zero_vehicle.py): each
/// pair's feet in the hull's frame, the rays' length, whether the pair
/// stands at its feet's mean (WalkerOrientRoll), the walker's width, and
/// whether it walks by the 2005 game's rules (`walker::stand_on_legs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Legs {
    pub ray_length: f64,
    pub orient_roll: bool,
    pub width: f64,
    pub pairs: Vec<[[f64; 3]; 2]>,
    pub swbf2: bool,
}

/// What a hull's tick reads of its input (an idle stick, the player's
/// keys or a bot pilot's frozen SeatInput): `|| 0` and `Boolean()` are
/// applied where the tick reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Input {
    pub forward: f64,
    pub right: f64,
    pub turn: f64,
    pub brake: bool,
    /// The driver asks to boost (a 2005 ground hull with a boost of its class).
    pub boost: bool,
    /// The request is a bot's, which a hover takes whatever its stick (the 2005 unit controller's).
    pub boost_free: bool,
}

/// A 2005 ground hull's boost as its class gives it (the content's
/// `boost` record): the speed it boosts to, a hover's acceleration while it
/// does (a walker has none of its own), and its energy: the bar, the balance
/// a spent bar must refill to before the hull boosts again, and what boosting
/// spends and the bar refills a second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Boost {
    pub speed: f64,
    pub acceleration: Option<f64>,
    pub bar: f64,
    pub threshold: f64,
    pub drain: f64,
    pub restore: f64,
}

/// A hover keeps boosting while its forward stick is held at least this far.
const BOOST_STICK: f64 = 0.9;
/// A walker boosts walking forward with its stick pushed at least 0.9 of the way
/// (the squared length the walker reads).
const BOOST_STICK_SQUARED: f64 = 0.81;

#[derive(Clone, Debug, Default)]
pub struct Hull {
    /// Its place in the battle's list (Vehicles.vehicles), and its handle in the store.
    pub index: usize,
    pub f2_revision: std::cell::Cell<u64>,
    pub id: crate::store::Ref<crate::gen::Vehicle>,
    // What it is, for the battle.
    pub flying: bool,
    pub walking: bool,
    /// Whether it is nobody's while empty: every vehicle but a mobile command post.
    pub neutral_empty: bool,
    /// The side its pad made it for. Its current side is `flight.team`.
    pub pad_team: Option<f64>,
    pub creature: bool,
    pub wheeled: bool,
    pub repulsor: bool,
    pub speed: f64,
    pub reverse_speed: f64,
    pub strafe_speed: f64,
    pub acceleration: f64,
    pub deceleration: f64,
    pub turn_rate: f64,
    pub hover: f64,
    pub bounds_min: Vector3,
    pub bounds_max: Vector3,
    pub center: Vector3,
    pub size: Vector3,
    pub bound_radius: f64,
    pub probe_radius: f64,
    pub probes: Vec<Vector3>,
    /// hoverContacts retains gathered polygon storage between substeps.
    pub support_heights: Vec<f64>,
    pub target_scratch: crate::flight::targeting::TargetScratch,
    pub spring_polygons: Vec<super::Polygon>,
    pub support_probes: Vec<Vector3>,
    pub max_health: f64,
    pub water_rule: Option<WaterRule>,
    pub water_depth: f64,
    pub hover_class: Option<HoverClass>,
    pub legs: Option<Legs>,
    /// A 2005 walker's turn speeds (radians a second): standing, pushed by
    /// its stick, boosting. None: it turns at `walker_turn`, or at its turn rate.
    pub turn_speeds: Option<[f64; 3]>,
    /// A 2004 walker's `HullClass::walker_turn`.
    pub walker_turn: Option<f64>,
    /// How far a walker's driver looks away from its heading (`HullClass::steer_arc`). None: not a walker.
    pub steer_arc: Option<[f64; 2]>,
    /// A 2005 walker's `HullClass::side_bearing`.
    pub side_bearing: f64,
    /// A 2005 ground hull's boost (its class's), its energy, whether it boosts
    /// this tick and whether its bar is spent (it boosts again only once the
    /// bar has refilled to the class's threshold).
    pub boost: Option<Boost>,
    pub energy: f64,
    pub boosting: bool,
    pub energy_spent: bool,
    pub body: BodyId,
    /// Its class's dying animation's length (`fx.dying.span || 0`).
    pub dying_span: f64,
    /// Its class's ExplosionOffset in its frame, and whether it has an explosion.
    pub explosion_offset: Option<[f64; 3]>,
    pub has_explosion: bool,
    // What it does.
    pub position: Vector3,
    pub previous: Vector3,
    pub velocity: Vector3,
    pub yaw: f64,
    pub previous_yaw: f64,
    pub tilt: f64,
    pub roll: f64,
    pub previous_tilt: f64,
    pub previous_roll: f64,
    pub yaw_rate: f64,
    pub tilt_rate: f64,
    pub roll_rate: f64,
    pub support: f64,
    pub forward_input: f64,
    pub right_input: f64,
    pub alive: bool,
    /// None: not set yet (a hull that never spawned).
    pub sleeping: Option<bool>,
    pub health: f64,
    pub dying: f64,
    pub water_clock: f64,
    pub quaternion: Quaternion,
    pub matrix: Matrix4,
    /// Its item target's centre (its box's centre in the world).
    pub item_center: Vector3,
    pub support_normal: Vector3,
    /// A walker's legs' sides (standOnLegs), once it has stood on them.
    pub leg_side: Option<Vec<f64>>,
    /// A private correction can omit leg history repeatedly. Preserve its
    /// capacity while retaining None's first-contact initialization semantics.
    pub leg_side_scratch: Vec<f64>,

    pub seat_index: usize,
    /// Whether the client's player drives it (VehicleDriver; never in a world).
    pub driver: bool,
    /// Empty ground guns in the second game keep their aim relative to the hull.
    pub keep_guns: bool,
    pub wheels: Vec<Wheel>,
    pub seats: Vec<Seat>,
    /// Its pose at the start of the world tick (captureTick).
    pub tick_from: Option<Vector3>,
    pub tick_from_yaw: Option<f64>,
    pub tick_from_tilt: Option<f64>,
    pub tick_from_roll: Option<f64>,
    /// Whether its rig shows (root.visible: a destroyed walker while it dies).
    pub visible: bool,
    /// Who last damaged it, for kill credit (`lastAttacker`).
    pub last_attacker: OrdnanceOwner,
    /// Its tow cable: the walker it holds (-1 none), the anchor in that
    /// walker's frame, the leg's name, the angle round it, the winding.
    pub tow_target: f64,
    pub tow_local: Vector3,
    pub tow_leg: Option<crate::store::StrId>,
    pub tow_angle: f64,
    pub tow_winding: f64,
    /// What its dying and its final blast read of its class.
    pub has_final_explosion: bool,
    pub final_offset: [f64; 3],
    /// Its spawn pad (its place in the battle's list of pads), and its
    /// entry in the units registry: its number there and the life it is on.
    pub slot_index: usize,
    pub target_id: f64,
    pub target_generation: f64,
    /// Its pose (its rig, its seats' aim state): `pose.rs`.
    pub pose: Option<super::pose::HullPose>,
    /// Its flight (a craft's; every hull's flight state): crate::flight.
    pub flight: crate::flight::Flight,
}

impl Hull {
    /// A bot holds seat i (`crewed`).
    pub fn crewed(&self, i: usize) -> bool {
        matches!(self.seats.get(i).and_then(|s| s.lease), Some(lease) if !lease.human)
    }

    /// Anyone aboard (`occupied`): the player or a lease on any seat.
    pub fn occupied(&self) -> bool {
        self.driver || self.seats.iter().any(|s| s.lease.is_some())
    }

    /// A ground hull's frame as the physics reads it (src/vehicle-hover.js
    /// hullQuaternion): heading, then pitch and roll.
    pub fn hull_quaternion(&self, out: &mut Quaternion) {
        out.set_from_euler(&Euler::new(-self.tilt, self.yaw, self.roll, EulerOrder::YXZ));
    }

    /// 970: one substep. A flyer's tick is the flight
    /// package's (crate::flight::fly, `flyer_tick`), taken at 1/60 s.
    pub fn tick<W: VehicleWorld>(&mut self, w: &mut W, dt: f64, input: &Input) {
        self.previous = self.position;
        self.previous_yaw = self.yaw;
        self.previous_tilt = self.tilt;
        self.previous_roll = self.roll;
        for wheel in &mut self.wheels {
            wheel.previous = wheel.phase;
        }
        if !self.alive {
            return;
        }
        if self.sleeping == Some(true) && !self.occupied() {
            self.step_regions(w, dt);
            return;
        }
        self.aim_crew(dt);
        debug_assert!(!self.flying, "a flyer's tick is flight's");
        let old_yaw = self.yaw;
        let mut walked = *input;
        let turn = match self.steer_arc.filter(|_| self.driven_by_person()) {
            Some(arc) => walker::steer_by_person(self, dt, &mut walked, arc),
            None => {
                self.steer(dt, input, self.strafe_speed == 0.0);
                None
            }
        };
        let response = 1.0 - math::exp(-10.0 * dt);
        self.forward_input += (or_zero(walked.forward) - self.forward_input) * response;
        self.right_input += (or_zero(input.right) - self.right_input) * response;
        let driving = (self.seat_index == 0 || self.crewed(0)) && !input.brake;
        if let Some(boost) = self.boost {
            let forward = or_zero(input.forward);
            let pushed = if self.walking {
                forward > 0.0 && forward * forward + or_zero(input.right) * or_zero(input.right) > BOOST_STICK_SQUARED
            } else {
                forward >= BOOST_STICK || input.boost_free
            };
            self.boost_step(&boost, driving && input.boost && pushed, dt);
        }
        let mut impact = 0.0;
        if !self.walking {
            // A hover: its physics, then the collision pass (its wall
            // spheres, then its springs), then its springs' forces.
            let (fwd, side) = if driving { (self.forward_input, self.right_input) } else { (0.0, 0.0) };
            hover::hover_physics(self, w, dt, fwd, side, input.brake);
            w.enable_body(self.body, false);
            let mut q = Quaternion::default();
            self.hull_quaternion(&mut q);
            let (at, incoming) = (self.position, self.velocity);
            self.push_walls(w, old_yaw, &q, true);
            impact = hover::wall_damage(self, w, &at, &incoming, &q);
            let (compression, bottomed) = hover::hover_contacts(self, w);
            // The wall a probe and a spring both met hurts once.
            impact = v8math::max(impact, bottomed);
            w.enable_body(self.body, self.alive);
            hover::hover_springs(self, w, dt, &compression);
        } else {
            walker::walk_ground(self, w, dt, input, driving, old_yaw);
            // A wall can veto the walker's rotation. Do not bank the blocked
            // turn: the driver's view stays where it was on the hull.
            if let Some(aim) = turn.filter(|_| self.yaw == old_yaw) {
                self.yaw_rate = 0.0;
                self.set_driver_aim(aim, 0.0);
            }
        }
        if self.keep_guns { self.carry_empty_guns(); }
        if self.wheeled {
            let dx = self.position.x - self.previous.x;
            let dz = self.position.z - self.previous.z;
            let distance = dx * math::sin(self.yaw) + dz * math::cos(self.yaw);
            let turned = angle(self.yaw - self.previous_yaw);
            for wheel in &mut self.wheels {
                wheel.phase += (distance - turned * wheel.x) / wheel.radius;
            }
        }
        self.sync_body(w);
        if impact > 0.0 {
            self.damage(w, impact, OrdnanceOwner::Null);
        }
        self.step_regions(w, dt);
        // Deep water wears a walker down.
        if self.walking && self.alive {
            let hurt = self.water_damage_step(w, dt);
            if hurt > 0.0 {
                self.damage(w, hurt, OrdnanceOwner::Null);
            }
        }
        let rest = if self.walking { 0.0001 } else { HOVER_REST * HOVER_REST };
        self.sleeping = Some(
            !self.occupied()
                && self.velocity.length_sq() < rest
                && self.previous.distance_to_squared(&self.position) < 0.000001
                && abs(self.tilt - self.previous_tilt) + abs(self.roll - self.previous_roll) < 1e-5,
        );
    }

    fn step_regions<W: VehicleWorld>(&mut self, w: &mut W, dt: f64) {
        if w.in_death_region(&self.position) || self.position.y < -300.0 {
            self.damage(w, f64::INFINITY, OrdnanceOwner::Null);
        }
        // A Battlefront II damage region hurts a living hull whose bounding sphere reaches into it, each step.
        if self.alive {
            let center = Vector3::new(self.position.x, self.position.y + self.center.y, self.position.z);
            let rate = w.region_damage(self.index, &center, self.bound_radius);
            if rate > 0.0 && dt > 0.0 {
                self.damage(w, rate * dt, OrdnanceOwner::Null);
            }
        }
    }

    /// waterDamageStep, for this hull's clock.
    fn water_damage_step<W: VehicleWorld>(&mut self, w: &mut W, dt: f64) -> f64 {
        let Some(rule) = self.water_rule else { return 0.0 };
        if !w.has_water() || !(dt > 0.0) {
            return 0.0;
        }
        let under = w.water_over(self.position.x, self.position.z) && w.water_level() >= self.position.y + self.water_depth;
        if !under {
            self.water_clock = rule.interval;
            return 0.0;
        }
        self.water_clock -= dt;
        if self.water_clock < 0.0 {
            rule.amount * UPDATES_PER_SECOND * dt
        } else {
            0.0
        }
    }

    /// aimCrew: bot seats turn by their analogs. A network gunner can
    /// also turn a ground gun with the keys between mouse samples.
    pub(crate) fn aim_crew(&mut self, dt: f64) {
        for i in 0..self.seats.len() {
            let seat = &mut self.seats[i];
            let Some(lease) = seat.lease else { continue };
            if lease.human || lease.network_human {
                if lease.network_human && i > 0 && !self.flying && truthy(lease.turn) {
                    seat.aim_yaw -= lease.turn * seat.turn_rate * dt;
                    if seat.look_yaw.is_some() { seat.look_yaw = Some(seat.aim_yaw); }
                    self.clamp_aim(i);
                }
                continue;
            }
            if i > 0 {
                seat.aim_yaw -= lease.turn * seat.turn_rate * dt;
            }
            if self.flying && i == 0 {
                continue;
            }
            seat.pitch += lease.pitch * seat.pitch_rate * dt;
            self.clamp_aim(i);
        }
    }

    /// Seat angles are world directions, including in snapshots. Rotate an
    /// unattended gun by the change of the full hull frame, including bank.
    fn carry_empty_guns(&mut self) {
        if (self.previous_yaw, self.previous_tilt, self.previous_roll) == (self.yaw, self.tilt, self.roll) { return; }
        let mut previous = Quaternion::default();
        previous.set_from_euler(&Euler::new(-self.previous_tilt, self.previous_yaw, self.previous_roll, EulerOrder::YXZ));
        let mut turn = Quaternion::default();
        self.hull_quaternion(&mut turn);
        turn.multiply(previous.invert());
        for (i, seat) in self.seats.iter_mut().enumerate() {
            if seat.lease.is_some() || self.driver && i == self.seat_index { continue; }
            [seat.aim_yaw, seat.pitch] = turned_aim([seat.aim_yaw, seat.pitch], &turn);
        }
    }

    /// aimPlayerSeat: the player's look is his seat's aim.
    pub(crate) fn aim_player_seat(&mut self) {
        let i = self.seat_index;
        if let Some(look_yaw) = self.seats[i].look_yaw {
            self.seats[i].aim_yaw = look_yaw;
            // `this.pitch = this.lookPitch`. A look is set whole (seatLook,
            // restAim): a yaw without a pitch never happens; were it to, the
            // JavaScript's pitch would be null where this keeps 0.
            self.seats[i].pitch = self.seats[i].look_pitch.unwrap_or(0.0);
        }
        if self.driver {
            self.clamp_aim(i);
        }
    }

    /// A person holds the controls: the predicted driver, who has no lease, or the lease on seat 0.
    fn driven_by_person(&self) -> bool {
        match self.seats.first().and_then(|s| s.lease) {
            Some(lease) => lease.human || lease.network_human,
            None => self.driver && self.seat_index == 0 && !self.seats.is_empty(),
        }
    }

    /// The driver's view before a tick: his look, a walker's no further off its heading than its arc.
    pub(crate) fn driver_view(&self) -> f64 {
        let aim = self.seats[0].aim_yaw;
        self.steer_arc.map_or(aim, |arc| walker::within(arc, self.yaw, aim))
    }

    /// The driver's aim, and in the look it came from (where one is kept) the turn he has asked for past it.
    pub(crate) fn set_driver_aim(&mut self, aim: f64, owed: f64) {
        let seat = &mut self.seats[0];
        seat.aim_yaw = aim;
        if seat.look_yaw.is_some() {
            seat.look_yaw = Some(aim + owed);
        }
    }

    /// The hull follows its pilot's aim.
    fn steer(&mut self, dt: f64, input: &Input, keyboard_steers: bool) {
        self.aim_player_seat();
        let crewed = self.crewed(0);
        if !crewed && (self.seat_index != 0 || self.keep_guns && !self.driver) {
            self.yaw_rate *= math::exp(-10.0 * dt);
            return;
        }
        let keys = clamp(or_zero(input.turn) + if keyboard_steers { or_zero(input.right) } else { 0.0 }, -1.0, 1.0);
        let rate = self.turn_speed(input);
        let delta = -keys * rate * dt;
        self.seats[0].aim_yaw += delta;
        let network = self.seats[0].lease.is_some_and(|l| l.network_human);
        let i = self.seat_index;
        if !crewed || network {
            if let Some(look_yaw) = self.seats[i].look_yaw {
                self.seats[i].look_yaw = Some(look_yaw + delta);
            }
        }
        let error = angle(self.seats[0].aim_yaw - self.yaw);
        let wanted = clamp(error * 5.0, -rate, rate);
        self.yaw_rate += (wanted - self.yaw_rate) * (1.0 - math::exp(-9.0 * dt));
        let step = self.yaw_rate * dt;
        let turned = if sign(step) == sign(error) && abs(step) > abs(error) { error } else { step };
        self.yaw += turned;
        // A turret's arc turns with the hull under it.
        if self.driver && self.seat_index != 0 {
            self.clamp_aim(self.seat_index);
        }
    }

    /// The most a hull turns a second. A 2004 walker always turns at twice its
    /// StoppedTurnSpeed. A 2005 walker turns as that game
    /// turns one: at twice its StoppedTurnSpeed with no thrust on its stick,
    /// its ForwardTurnSpeed while the stick pushes it (more than a tenth of
    /// the way), its BoostTurnSpeed while it boosts.
    pub(crate) fn turn_speed(&self, input: &Input) -> f64 {
        let Some([stopped, forward, boost]) = self.turn_speeds else { return self.walker_turn.unwrap_or(self.turn_rate) };
        2.0 * if self.boosting { boost } else if pushed(input) { forward } else { stopped }
    }

    /// One step of a 2005 ground hull's boost energy, as the hover and walker
    /// do it each frame: asked to boost (`wanted`), it spends drain x dt and
    /// boosts, unless its bar is spent; a spend that goes below empty spends the
    /// bar (it still boosts that step) and leaves it at empty. Not boosting, the
    /// bar refills restore x dt, and a spent bar is ready again once it reaches
    /// the class's threshold; it never fills past the bar.
    pub fn boost_step(&mut self, boost: &Boost, wanted: bool, dt: f64) {
        if wanted && boost.speed > 0.0 {
            let spend = boost.drain * dt;
            if !(spend > 0.0) {
                self.boosting = true;
                return;
            }
            if !self.energy_spent {
                self.energy -= spend;
                if self.energy < 0.0 {
                    self.energy_spent = true;
                    self.energy = 0.0;
                }
                self.boosting = true;
                return;
            }
        }
        self.boosting = false;
        self.energy += boost.restore * dt;
        if boost.threshold <= self.energy {
            self.energy_spent = false;
            if boost.bar < self.energy {
                self.energy = boost.bar;
            }
        }
    }

    /// clampAim: a seat's aim held inside its limits.
    pub fn clamp_aim(&mut self, i: usize) {
        if self.flying && i == 0 {
            return;
        }
        let yaw = self.yaw;
        let seat = &mut self.seats[i];
        let (low, high) = (seat.pitch_limits[0], seat.pitch_limits[1]);
        seat.pitch = clamp(seat.pitch, low, high);
        if let Some(look_pitch) = seat.look_pitch {
            seat.look_pitch = Some(clamp(look_pitch, low, high));
        }
        let Some(limits) = seat.yaw_limits else { return };
        seat.aim_yaw = hold_yaw(yaw, limits, seat.wrap_yaw, seat.aim_yaw);
        if let Some(look_yaw) = seat.look_yaw {
            seat.look_yaw = Some(seat.aim_yaw + angle(hold_yaw(yaw, limits, seat.wrap_yaw, look_yaw) - seat.aim_yaw));
        }
    }

    /// pushWalls: the hull's wall probes, through the world.
    pub(crate) fn push_walls<W: VehicleWorld>(&mut self, w: &mut W, old_yaw: f64, q: &Quaternion, terrain: bool) {
        let own = if self.walking {
            let mut own = Quaternion::default();
            own.set_from_axis_angle(&UP, self.previous_yaw);
            Some(own)
        } else {
            None
        };
        let previous = self.previous;
        if w.push_walls(self.index, &self.probes, self.probe_radius, q, own.as_ref(), &previous, &mut self.position, &mut self.velocity, terrain) {
            self.yaw = old_yaw;
        }
    }

    /// syncBody: the collision body and the matrix gameplay
    /// reads, with the hull's pitch and roll; its quaternion stays its
    /// heading alone.
    pub fn sync_body<W: VehicleWorld>(&mut self, w: &mut W) {
        if !self.flying {
            self.quaternion.set_from_euler(&Euler::new(0.0, self.yaw, 0.0, EulerOrder::YXZ));
        }
        let mut q = Quaternion::default();
        let rotation = if self.flying {
            self.quaternion
        } else {
            self.hull_quaternion(&mut q);
            q
        };
        let position = self.position;
        self.matrix.compose(&position, &rotation, &UNIT_SCALE);
        w.move_body(self.body, &self.matrix);
        self.item_center.copy(&self.center).apply_matrix4(&self.matrix);
    }

    /// alignGround: tilt and roll toward a ground normal.
    pub fn align_ground(&mut self, normal: &Vector3, blend: f64) {
        let sin = math::sin(self.yaw);
        let cos = math::cos(self.yaw);
        let x = cos * normal.x - sin * normal.z;
        let z = sin * normal.x + cos * normal.z;
        self.tilt += (-math::atan2(z, normal.y) - self.tilt) * blend;
        self.roll += (-math::atan2(x, v8math::hypot(normal.y, z)) - self.roll) * blend;
    }

    /// damage: `attacker` (Null: nobody) is credited.
    pub fn damage<W: HullDamageWorld>(&mut self, w: &mut W, amount: f64, attacker: OrdnanceOwner) {
        if !w.accepts_damage() { return; }
        if !self.alive || !(amount > 0.0) {
            return;
        }
        if attacker != OrdnanceOwner::Null {
            self.last_attacker = attacker;
        }
        w.commit_hull(self);
        w.damaged_hull(self.index, amount, &attacker);
        w.resume_hull(self);
        let next = if amount.is_finite() { self.health - amount } else { 0.0 };
        self.set_health(w, next);
    }

    /// captureTick: the pose at the start of a world tick, for
    /// drawing between ticks (a flyer's quaternion is the flight package's).
    pub fn capture_tick(&mut self) {
        self.tick_from = Some(self.position);
        self.tick_from_yaw = Some(self.yaw);
        self.tick_from_tilt = Some(self.tilt);
        self.tick_from_roll = Some(self.roll);
        for wheel in &mut self.wheels {
            wheel.tick_from = Some(wheel.phase);
        }
    }

    /// dyingTick: a destroyed walker's death animation plays
    /// out; once it has, its final blast goes off and it is gone.
    pub fn dying_tick<W: HullDamageWorld>(&mut self, w: &mut W, dt: f64) {
        if !(self.dying > 0.0) {
            return;
        }
        self.dying = v8math::max(0.0, self.dying - dt);
        if self.dying > 0.0 {
            return;
        }
        self.visible = false;
        if !self.has_final_explosion {
            return;
        }
        let o = self.final_offset;
        let mut at = Vector3::new(o[0], o[1], o[2]);
        apply_axis_angle(&mut at, &UP, self.yaw);
        at.add(&self.position);
        w.commit_hull(self);
        w.explode_hull(self.index, true, &at);
        w.resume_hull(self);
    }

    /// setHealth: down to 0, the hull is destroyed.
    pub fn set_health<W: HullDamageWorld>(&mut self, w: &mut W, value: f64) {
        if !self.alive || !value.is_finite() || !self.max_health.is_finite() {
            return;
        }
        self.health = clamp(value, 0.0, self.max_health);
        if self.health > 0.0 {
            return;
        }
        w.set_damage_body(self.body, false);
        self.alive = false;
        // A walker with a death animation plays it out before it is gone.
        self.dying = self.dying_span;
        self.visible = self.dying > 0.0;
        if self.flying {
            self.flight.state = Some(crate::flight::FlightState::Destroyed);
        }
        // Its pad's respawn clock starts.
        w.start_respawn(self.index);
        w.commit_hull(self);
        w.destroy_hull_crew(self.index);
        w.resume_hull(self);
        w.commit_hull(self);
        w.destroyed_hull(self.index);
        w.resume_hull(self);
        // Its own tow cable lets go with it (releaseTow 'destroyed': no sound).
        if self.tow_target >= 0.0 {
            self.tow_target = -1.0;
            self.tow_winding = 0.0;
            self.tow_leg = None;
        }
        self.driver = false;
        w.release_hull_crew(self.index);
        for seat in &mut self.seats {
            seat.lease = None;
        }
        self.flight.team = left_team(self.neutral_empty, self.flight.team);
        self.velocity.set(0.0, 0.0, 0.0);
        let at = match self.explosion_offset {
            Some(o) => {
                let mut at = Vector3::new(o[0], o[1], o[2]);
                apply_axis_angle(&mut at, &UP, self.yaw);
                at.add(&self.position);
                at
            }
            None => self.position,
        };
        if self.has_explosion {
            w.commit_hull(self);
            w.explode_hull(self.index, false, &at);
            w.resume_hull(self);
        } else if !self.creature {
            w.hull_effect("explosion", &at);
        }
    }
}

/// Whether the stick pushes a 2005 walker, along or across: more than a tenth of the way.
pub(crate) fn pushed(input: &Input) -> bool {
    let (forward, right) = (or_zero(input.forward), or_zero(input.right));
    forward * forward + right * right > THRUST_SQUARED
}

/// A world aim (yaw, pitch) turned as a rigid part of a hull is.
pub fn turned_aim([yaw, pitch]: [f64; 2], turn: &Quaternion) -> [f64; 2] {
    let mut dir = super::pose::aim_vector(yaw, pitch);
    dir.apply_quaternion(turn);
    [math::atan2(dir.x, dir.z), math::atan2(dir.y, v8math::hypot(dir.x, dir.z))]
}

/// holdYaw: a yaw held inside a seat's limited arc, measured
/// from the hull's heading (`arcYaw` folded in).
pub fn hold_yaw(hull_yaw: f64, limits: [f64; 2], wrap_yaw: bool, yaw: f64) -> f64 {
    let a = angle(yaw - hull_yaw);
    let relative = if wrap_yaw && a < 0.0 { a + 2.0 * std::f64::consts::PI } else { a };
    hull_yaw + clamp(relative, limits[0], limits[1])
}

/// three's Vector3.applyAxisAngle: applyQuaternion of setFromAxisAngle.
pub fn apply_axis_angle(v: &mut Vector3, axis: &Vector3, angle: f64) {
    let mut q = Quaternion::default();
    q.set_from_axis_angle(axis, angle);
    v.apply_quaternion(&q);
}

#[cfg(test)]
pub(crate) mod boost_tests {
    use super::{Boost, Hull};

    fn invented() -> Boost {
        Boost { speed: 23.0, acceleration: Some(77.0), bar: 40.0, threshold: 15.0, drain: 16.0, restore: 6.0 }
    }

    #[test]
    fn a_boost_spends_its_bar_and_a_spent_bar_waits_for_its_threshold() {
        let b = invented();
        let mut hull = Hull { boost: Some(b), energy: 40.0, ..Hull::default() };
        // Half-second steps spend 8 of the 40: the fifth leaves it at exactly empty and the sixth, going below,
        // spends the bar yet still boosts.
        let mut steps = 0;
        while !hull.energy_spent {
            hull.boost_step(&b, true, 0.5);
            assert!(hull.boosting);
            steps += 1;
        }
        assert_eq!((steps, hull.energy), (6, 0.0));
        // Spent, it does not boost however long it is asked to, and refills 3 a step until the threshold.
        for refilled in [3.0, 6.0, 9.0, 12.0] {
            hull.boost_step(&b, true, 0.5);
            assert!(!hull.boosting && hull.energy_spent);
            assert_eq!(hull.energy, refilled);
        }
        hull.boost_step(&b, true, 0.5);
        assert!(!hull.boosting && !hull.energy_spent && hull.energy == 15.0);
        hull.boost_step(&b, true, 0.5);
        assert!(hull.boosting && hull.energy == 7.0);
        // Not asked, it refills and never past the bar.
        for _ in 0..40 {
            hull.boost_step(&b, false, 0.5);
        }
        assert!(!hull.boosting && hull.energy == 40.0);
    }

    #[test]
    fn a_boost_that_costs_nothing_never_runs_out() {
        let b = Boost { drain: 0.0, ..invented() };
        let mut hull = Hull { boost: Some(b), energy: 1.0, ..Hull::default() };
        for _ in 0..100 {
            hull.boost_step(&b, true, 0.5);
        }
        assert!(hull.boosting && hull.energy == 1.0);
    }

    pub(crate) mod tick_world {
        use crate::flight::{FlightWorld, Member, Tuning};
        use crate::gen::OrdnanceOwner;
        use crate::vehicles::{Ground, Hit, Polygon, SpringPolygons, VehicleWorld};
        use three::{Matrix4, Quaternion, Vector3};

        #[derive(Default)]
        pub(crate) struct RegionWorld {
            pub(crate) wall: bool,
            pub(crate) death: bool,
            pub(crate) script_death: bool,
            pub(crate) dmg_rate: f64,
            pub(crate) dmg_queries: usize,
            pub(crate) env: crate::flight::Environment,
            /// The terrain's height at (x, z). None: a map without terrain.
            pub(crate) terrain: Option<Box<dyn Fn(f64, f64) -> f64>>,
        }
        impl VehicleWorld for RegionWorld {
            fn cast(&mut self, from: &Vector3, direction: &Vector3, far: f64, _: Option<u32>) -> Option<Hit> {
                let height = self.ground(from.x, from.z, from.y)?.height;
                let distance = from.y - height;
                (direction.y == -1.0 && (0.0..=far).contains(&distance))
                    .then(|| Hit { distance, point: Vector3::new(from.x, height, from.z), normal: crate::vehicles::hull::UP, terrain: true, body: None })
            }
            fn push_walls(&mut self, _: usize, _: &[Vector3], _: f64, _: &Quaternion, _: Option<&Quaternion>, _: &Vector3, _: &mut Vector3, _: &mut Vector3, _: bool) -> bool { self.wall }
            fn ground(&mut self, x: f64, z: f64, _: f64) -> Option<Ground> {
                self.terrain.as_ref().map(|height| Ground { height: height(x, z), normal: crate::vehicles::hull::UP })
            }
            fn spring_polygons<'a>(&'a mut self, _: usize, _: usize, _: &Vector3, _: f64, _: &'a mut Vec<Polygon>) -> SpringPolygons<'a> { SpringPolygons::Native(&[]) }
            fn move_body(&mut self, _: u32, _: &Matrix4) {}
            fn enable_body(&mut self, _: u32, _: bool) {}
            fn body_enabled(&mut self, _: u32) -> bool { false }
            fn water_over(&mut self, _: f64, _: f64) -> bool { false }
            fn water_level(&mut self) -> f64 { 0.0 }
            fn has_water(&mut self) -> bool { false }
            fn in_death_region(&mut self, _: &Vector3) -> bool { self.death }
            fn region_damage(&mut self, _: usize, _: &Vector3, _: f64) -> f64 { self.dmg_queries += 1; self.dmg_rate }
            fn in_script_death_region(&mut self, _: &Vector3) -> bool { self.script_death }
            fn damaged(&mut self, _: usize, _: f64, _: &OrdnanceOwner) {}
            fn destroyed_crew(&mut self, _: usize) {}
            fn destroyed(&mut self, _: usize) {}
            fn explosion(&mut self, _: usize, _: bool, _: &Vector3) {}
            fn effect(&mut self, _: &str, _: &Vector3) {}
            fn raycast_units(&mut self, _: &Vector3, _: &Vector3, _: f64) -> Option<f64> { None }
            fn clock(&mut self) -> f64 { 0.0 }
            fn tow_released(&mut self, _: usize, _: &str) {}
        }
        impl FlightWorld for RegionWorld {
            fn environment(&mut self) -> &crate::flight::Environment { &self.env }
            fn tuning(&mut self, c: crate::flight::FlightClass) -> Tuning { Tuning::of(c) }
            fn member_count(&mut self) -> usize { 0 }
            fn member(&mut self, _: usize) -> Member { unreachable!() }
            fn relation(&mut self, _: crate::flight::Team, _: crate::flight::Team) -> f64 { 0.0 }
            fn aim_point(&mut self, _: usize) -> Vector3 { Vector3::default() }
            fn body_is_hull(&mut self, _: u32) -> bool { false }
            fn system_death_region(&mut self, _: &Vector3) -> bool { self.death }
        }
    }

    #[test]
    fn empty_ground_guns_keep_their_local_direction_through_slopes_and_yaw_wrap() {
        use super::{Input, Lease, Seat};
        use crate::vehicles::pose::aim_vector;
        let mut h = Hull {
            keep_guns: true, walking: true, alive: true, yaw: 3.1, tilt: 0.18, roll: -0.27,
            seats: vec![
                Seat { aim_yaw: -2.75, pitch: 0.12, ..Seat::default() },
                Seat { lease: Some(Lease { network_human: true, ..Default::default() }), aim_yaw: -1., pitch: 0.3, ..Seat::default() },
            ],
            ..Hull::default()
        };
        let local = |h: &Hull| {
            let mut q = three::Quaternion::default();
            h.hull_quaternion(&mut q);
            let mut dir = aim_vector(h.seats[0].aim_yaw, h.seats[0].pitch);
            dir.apply_quaternion(q.invert());
            dir
        };
        let left = local(&h);
        (h.previous_yaw, h.previous_tilt, h.previous_roll) = (h.yaw, h.tilt, h.roll);
        (h.yaw, h.tilt, h.roll) = (-3.0, -0.13, 0.1);
        h.carry_empty_guns();
        assert!(left.distance_to_squared(&local(&h)) < 1e-18);
        assert_eq!((h.seats[1].aim_yaw, h.seats[1].pitch), (-1., 0.3));
        // An unattended driver's gun must not steer the hull.
        h.turn_rate = 1.;
        h.tick(&mut tick_world::RegionWorld::default(), 1. / 120., &Input::default());
        assert_eq!(h.yaw, -3.);
        assert!(left.distance_to_squared(&local(&h)) < 1e-18);
    }

    #[test]
    fn a_blocked_walker_can_turn_away_without_unwinding_the_blocked_input() {
        use super::{Input, Lease, Seat};
        for (rate, keys) in [(0.4, false), (0.065, true)] {
            for predicted in [false, true] {
                let mut world = tick_world::RegionWorld { wall: true, ..Default::default() };
                let seat = Seat { lease: (!predicted).then_some(Lease { network_human: true, ..Default::default() }),
                    look_yaw: Some(0.0), look_pitch: Some(0.0), ..Default::default() };
                let mut hull = Hull { alive: true, walking: true, driver: predicted, steer_arc: Some(if keys { [0.0; 2] } else { [-0.3, 0.3] }), side_bearing: 1.5,
                    turn_speeds: Some([rate; 3]), seats: vec![seat], ..Default::default() };
                let turn = |key| if !keys { Input { right: key, ..Default::default() } }
                    else { Input { turn: key, ..Default::default() } };
                for _ in 0..240 { hull.tick(&mut world, 1.0 / 120.0, &turn(1.0)); }
                assert_eq!(hull.yaw, 0.0);
                assert_eq!(hull.seats[0].look_yaw, Some(0.0));
                world.wall = false;
                hull.tick(&mut world, 1.0 / 120.0, &turn(-1.0));
                assert!(hull.yaw > 0.0, "the first free step must turn away");
            }
        }
    }

    #[test]
    fn only_a_bot_is_turned_back_at_the_edge_of_the_maps_collision() {
        use super::Lease;
        use crate::flight::{model::FlightInput, Config, Environment, FlightState};
        let class = bfe_content::json::parse(r#"{"settings":{"MinSpeed":"50","MidSpeed":"50","MaxSpeed":"50"}}"#).unwrap();
        let square = Some(([-100.0, -300.0, -100.0], [100.0, 200.0, 100.0]));
        let extent = Environment { max_fly_height: 200.0, extent: square, ..Default::default() };
        let authored = Environment { bounds: square, extent: None, ..extent.clone() };
        // How far north the craft gets in ten seconds of level flight from the middle of the map.
        let flown = |env: &Environment, family, seat: Lease| {
            let mut w = tick_world::RegionWorld { env: env.clone(), ..Default::default() };
            let mut hull = Hull { alive: true, flying: true, health: 100.0, max_health: 100.0,
                position: three::Vector3::new(0.0, 50.0, 0.0), seats: vec![super::Seat { lease: Some(seat), ..Default::default() }], ..Hull::default() };
            hull.flight.config = Config::for_family(&class, family);
            hull.flight.state = Some(FlightState::Flying);
            hull.velocity.z = 50.0;
            let keys = FlightInput { forward: 0.0, right: 0.0, turn: 0.0, ..FlightInput::default() };
            let mut far = 0f64;
            for _ in 0..600 {
                hull.flyer_tick(&mut w, 1.0 / 60.0, &keys, seat.network_human.then_some(&keys));
                far = crate::collision::js_max(far, hull.position.z);
            }
            assert!(hull.alive);
            far
        };
        let (player, bot) = (Lease { network_human: true, ..Default::default() }, Lease::default());
        for family in [bfe_family::GameFamily::Swbf1, bfe_family::GameFamily::Swbf2] {
            let straight = flown(&extent, family, player);
            assert!(straight > 490.0, "a player's craft keeps the course he gave it: {straight}");
            let turned = flown(&extent, family, bot);
            assert!((100.0..200.0).contains(&turned), "a bot turns back at the edge: {turned}");
            // A box the map itself names holds for everyone.
            let turned = flown(&authored, family, player);
            assert!((100.0..200.0).contains(&turned), "a player turns back at an authored box: {turned}");
        }
    }

    #[test]
    fn sleeping_hulls_and_pilotless_craft_still_meet_regions() {
        use super::Input;
        use crate::flight::{model::FlightInput, FlightState};
        use tick_world::RegionWorld;

        // Sleeping unoccupied ground hull in a damage region takes damage.
        let mut ground = Hull { alive: true, health: 100.0, max_health: 100.0, sleeping: Some(true), ..Hull::default() };
        let mut w = RegionWorld { dmg_rate: 200.0, ..Default::default() };
        ground.tick(&mut w, 0.25, &Input::default());
        assert_eq!(ground.health, 50.0, "sleeping ground hull must take damage-region damage");

        // Sleeping unoccupied ground hull killed by a death region skips region_damage.
        w.death = true;
        w.dmg_queries = 0;
        ground.tick(&mut w, 0.25, &Input::default());
        assert!(!ground.alive, "sleeping ground hull must die in newly added death region");
        assert_eq!(w.dmg_queries, 0, "killed hull must not scan damage regions");

        // Sleeping landed flyer in a damage region takes damage; in a script death region dies.
        let mut landed = Hull { alive: true, flying: true, health: 100.0, max_health: 100.0, sleeping: Some(true), ..Hull::default() };
        landed.flight.state = Some(FlightState::Landed);
        let mut w = RegionWorld { dmg_rate: 100.0, ..Default::default() };
        landed.flyer_tick(&mut w, 0.25, &FlightInput::default(), None);
        assert_eq!(landed.health, 75.0, "sleeping landed craft must take damage-region damage");
        w.script_death = true;
        landed.flyer_tick(&mut w, 0.25, &FlightInput::default(), None);
        assert!(!landed.alive, "sleeping landed craft must die in script death region");

        // Pilotless flying craft inside a damage region takes damage.
        let mut pilotless = Hull { alive: true, flying: true, health: 100.0, max_health: 100.0, sleeping: Some(false), ..Hull::default() };
        pilotless.flight.state = Some(FlightState::Flying);
        pilotless.position = three::Vector3::new(0.0, 50.0, 0.0);
        let mut w = RegionWorld { dmg_rate: 200.0, ..Default::default() };
        pilotless.fly(&mut w, 0.25, &FlightInput::default(), None);
        assert_eq!(pilotless.health, 50.0, "pilotless craft must take damage-region damage");
    }
}

#[cfg(test)]
mod turn_speed_tests {
    use super::{Hull, Input};

    #[test]
    fn a_ground_gunners_turn_keys_move_only_the_gun_and_respect_its_arc() {
        use super::{Lease, Seat};
        let gun = Seat { turn_rate: 2.0, yaw_limits: Some([-0.2, 0.2]), look_yaw: Some(0.0), look_pitch: Some(0.0),
            lease: Some(Lease { network_human: true, turn: 1.0, ..Default::default() }), ..Default::default() };
        let mut hull = Hull { seats: vec![Seat::default(), gun], ..Default::default() };
        hull.aim_crew(0.05);
        assert!((hull.seats[1].look_yaw.unwrap() + 0.1).abs() < 1e-12);
        hull.aim_crew(0.2);
        assert_eq!(hull.seats[1].aim_yaw, -0.2);
        assert_eq!(hull.seats[1].look_yaw, Some(-0.2));
        assert_eq!(hull.seats[0].aim_yaw, 0.0);
        hull.seats[1].lease.as_mut().unwrap().turn = -1.0;
        hull.aim_crew(0.05);
        assert!((hull.seats[1].aim_yaw + 0.1).abs() < 1e-12);
    }

    #[test]
    fn a_2005_walker_turns_at_its_standing_pushed_and_boosting_speeds() {
        let mut hull = Hull { turn_rate: 2.0, turn_speeds: Some([0.8, 0.6, 0.4]), ..Hull::default() };
        let still = Input::default();
        let pushed = Input { forward: 1.0, ..Input::default() };
        let barely = Input { forward: 0.05, ..Input::default() };
        let across = Input { right: 1.0, ..Input::default() };
        assert_eq!(hull.turn_speed(&still), 1.6);
        assert_eq!(hull.turn_speed(&barely), 1.6, "a stick under a tenth does not push it");
        assert_eq!(hull.turn_speed(&pushed), 1.2);
        assert_eq!(hull.turn_speed(&across), 1.2);
        hull.boosting = true;
        assert_eq!(hull.turn_speed(&pushed), 0.8);
        // A hull without them turns at its turn rate.
        let other = Hull { turn_rate: 2.0, ..Hull::default() };
        assert_eq!(other.turn_speed(&pushed), 2.0);
    }

    #[test]
    fn vehicle_damage_and_set_health_never_leave_non_finite_health() {
        use super::super::damage::HullDamageWorld;
        use crate::gen::OrdnanceOwner;

        struct StubDamage { damaged: u32, destroyed: u32 }
        impl HullDamageWorld for StubDamage {
            fn commit_hull(&mut self, _: &Hull) {}
            fn resume_hull(&mut self, _: &mut Hull) {}
            fn damaged_hull(&mut self, _: usize, _: f64, _: &OrdnanceOwner) { self.damaged += 1; }
            fn set_damage_body(&mut self, _: u32, _: bool) {}
            fn start_respawn(&mut self, _: usize) {}
            fn destroy_hull_crew(&mut self, _: usize) {}
            fn destroyed_hull(&mut self, _: usize) { self.destroyed += 1; }
            fn release_hull_crew(&mut self, _: usize) {}
            fn explode_hull(&mut self, _: usize, _: bool, _: &three::Vector3) {}
            fn hull_effect(&mut self, _: &str, _: &three::Vector3) {}
        }

        let mut hull = Hull { alive: true, health: 500.0, max_health: 500.0, ..Hull::default() };
        let mut w = StubDamage { damaged: 0, destroyed: 0 };
        for bad in [f64::NAN, 0.0, -50.0, f64::NEG_INFINITY] {
            hull.damage(&mut w, bad, OrdnanceOwner::Null);
        }
        assert!(hull.alive && hull.health == 500.0 && w.damaged == 0 && w.destroyed == 0);

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            hull.set_health(&mut w, bad);
        }
        assert!(hull.alive && hull.health == 500.0 && hull.health.is_finite() && w.destroyed == 0);

        // Instant kill (+Inf) still destroys the hull cleanly with finite 0.0 health.
        hull.damage(&mut w, f64::INFINITY, OrdnanceOwner::Null);
        assert!(!hull.alive && hull.health == 0.0 && hull.health.is_finite() && w.destroyed == 1);
    }
}
