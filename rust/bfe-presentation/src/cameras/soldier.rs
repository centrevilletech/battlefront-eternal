//! SoldierCamera.update and its first-person and responsive chase paths
//!. Collision is the host-neutral world's native query.
// Third-person chase camera, following the 2004 engine.
//
// The camera looks along the soldier's aim, pitched down by the section's
// TiltValue, and sits at TrackCenter (the pivot, in the soldier's frame) plus
// TrackOffset (in the camera's own frame: right, up, back). With no sideways
// offset that puts the pivot dead center.
//
// With no room behind him both games pull the camera toward a point inside the
// soldier's chest (`chase_pivots`), not toward TrackCenter above his head:
// rays run from beside that point to beside the wanted eye, and the camera's
// near distance is added back, so a wall stops the near plane. A camera pulled
// right in sits half a metre behind that point, and the soldier near it fades
// and is then not drawn (the client's near rule).
//
// A droideka's camera (and a soldier definition the host gave no body scale)
// keeps the released engine's solver: five rays fanned from TrackCenter; it
// snaps in and eases back out.
//
// ThirdPersonFOV is the horizontal field of view: the engine keeps
// tan(fov / 2) on x and scales y by the window's height over width. Zoomed in,
// the camera takes the posture's ZOOM section and the field of view narrows
// by the weapon's zoom factor.
//
// In first person the camera sits at the eye the soldier's aim gives it (see
// PlayerCombat.eye), or at the one its caller gives, and looks straight
// along the aim with no tilt or easing. (A turret's views are its own seat
// camera's, src/gunner.js TurretCamera.) First person, and
// zoomed in from either view, the field of view is FirstPersonFOV.
//
// In first person the eye also plays the game's camera motions (see
// FirstPersonMotion): diving, lying down and getting up, landing, and the
// head bob.
//
// When the soldier dies, DeathCamera takes over from whichever view he had:
// it looks down on the body, then over it at the killer.

use super::{math::*, motion::Motion, Camera, Cast};
use serde::Deserialize;
use three::Vector3 as V;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub struct Section {
    pub eye: [f64; 3],
    pub center: [f64; 3],
    pub offset: [f64; 3],
    pub tilt: f64,
}
impl Default for Section {
    fn default() -> Self {
        Self {
            eye: [0.0, 1.8, 0.0],
            center: [0.0, 1.8, 0.0],
            offset: [0.0, 0.0, 3.5],
            tilt: 5.0 * DEG,
        }
    }
}
#[derive(Deserialize)]
pub struct Def {
    pub third: f64,
    pub first: f64,
    pub sections: [Section; 6],
}
impl Default for Def {
    fn default() -> Self {
        Self {
            third: 65.0 * DEG,
            first: 70.0 * DEG,
            sections: [Section::default(); 6],
        }
    }
}
#[derive(Default)]
pub struct Soldier {
    pub fresh: bool,
    pub reach: f64,
    pub fov: f64,
    pub center: V,
    pub offset: V,
    pub definition: usize,
    /// The place the chase camera would take this frame, and how far the
    /// drawn camera trails it (`Input::follow`).
    pub rest: V,
    pub lag: V,
    /// True for 2005 soldiers: the obstruction rays are cast one a drawn frame
    /// in turn (the 2004 game casts all five every frame), and the followed
    /// TrackCenter trails at the 2005 game's MoveTension.
    pub near_clearance: bool,
    /// The class's CollisionRootScale, when the host gave one: the chase camera
    /// then pulls in toward the point inside a soldier of that size
    /// (`chase_pivots`) and stops its near plane at walls (`Soldier::pull`).
    /// None keeps the pull-in toward `TrackCenter` (2005) or the released
    /// engine's fanned solver (2004).
    pub chase: Option<f64>,
    /// 2005 soldiers: the followed TrackCenter, trailing the soldier's at the game's MoveTension.
    pub tracked: V,
    /// How the horizontal angle becomes the drawn one (`lens.rs`); the released rule by default.
    pub lens: super::lens::Lens,
    /// The posture's point inside the soldier, eased with the camera section.
    inner: V,
    clear_slots: [f64; 5],
    clear_slot: u8,
    clear_smooth: f64,
    /// The feet of the last frame (`Input::rise`).
    feet: V,
    /// The 2004 soldier's camera as last placed, before walls pull it in, and
    /// its view: where the tether (`Input::tension`) goes on from.
    place: V,
    view: three::Quaternion,
    /// The last frame was tethered.
    tethered: bool,
    /// What is left of the tether's trail in place and view after it was
    /// switched off, so the picture closes on its place without a jump.
    leftover: Option<(V, three::Quaternion)>,
}
/// The near distance of both games' scene camera on foot, in metres (their
/// maps' NearSceneRange sets it).
pub const CHASE_NEAR: f64 = 0.5;
/// The nearest a prone soldier's chase camera draws when the ground is right at its lens, as a cockpit's does.
const LEAST_NEAR: f64 = 0.03;
/// Where each posture's chase camera pulls in from (stand, crouch, prone), in
/// the soldier's frame: a point inside the body of a soldier of the class's
/// CollisionRootScale, the same for every class of that size in both games. The
/// 2005 game keeps a very small soldier's point at a floor of 0.627 m.
pub fn chase_pivots(scale: f64, swbf2: bool) -> [[f64; 3]; 3] {
    let raised = |height: f64| {
        let up = height * scale - 0.57;
        if swbf2 && up <= 0.57 + 1e-6 {
            0.627
        } else {
            up + 0.15
        }
    };
    [[0.0, raised(1.9), 0.15], [0.0, raised(1.6), 0.15], [0.0, 0.3465, 0.8 * scale - 0.1925]]
}
pub struct Input {
    pub feet: V,
    pub yaw: f64,
    pub pitch: f64,
    pub posture: usize,
    pub zoom: f64,
    pub first: bool,
    pub responsive: bool,
    pub eye: Option<V>,
    /// 0 to 1: how far the camera has gone from the posture's section to the
    /// crouched one (a droideka going down into its ball and up again).
    pub crouch: f64,
    /// 1/s: the rate at which the chase camera's place follows its rest place
    /// along the aim and up and down (0: it keeps up at once).
    pub follow: f64,
    /// 1/s: with no `follow`, the rate at which the chase camera catches up
    /// with the soldier's rise (halved when prone): in height when he rises
    /// above it (a jump, a step up, a slope); when he drops below it, and
    /// across and along the ground, the camera keeps up at once. Turning the
    /// view is never trailed (0: it always keeps up at once).
    pub rise: f64,
    /// 1/s: the 2004 soldier's tether (Classic; it replaces `rise`), the rate at which the chase camera's
    /// place eases to the place it wants, on every axis (halved when prone).
    /// Moving and turning both move that place. The view eases too, at
    /// `TETHER_AIM_TENSION`. A zoomed camera keeps up at once in both (0: so
    /// does an unzoomed one).
    pub tension: f64,
}
pub fn v(a: [f64; 3]) -> V {
    V::new(a[0], a[1], a[2])
}
impl Soldier {
    pub fn new() -> Self {
        Self {
            fresh: true,
            reach: 1.0,
            fov: 65.0 * DEG,
            definition: usize::MAX,
            clear_slots: [1.0; 5],
            clear_slot: 0,
            clear_smooth: 1.0,
            ..Self::default()
        }
    }
    // Another class's camera sections and fields of view (the player's next
    // body); the first-person motions stay.

    pub fn reset(&mut self, def: &Def) {
        self.fresh = true;
        self.reach = 1.0;
        self.fov = def.third;
        self.clear_slots = [1.0; 5];
        self.clear_slot = 0;
        self.clear_smooth = 1.0;
    }
    // The renderer's vertical FOV for a horizontal one at this window shape.
    // The field of view eases toward FirstPersonFOV (first person or zoomed) or
    // ThirdPersonFOV, narrowed by the zoom.
    // eye: the first-person eye, if the caller has one.
    // Pivot: TrackCenter in the soldier's frame (position and facing).
    // Look along the aim, tipped down by the tilt; ease toward it.
    // Wanted position: the pivot plus TrackOffset in the camera's frame.
    // Ease each camera-frame axis of the move separately.
    // Easing from last frame can leave the actual view behind a new wall even
    // though the desired boom is clear. Resolve the position we will render.
    // The player's aim/orbit and interpolated feet already have their own
    // timing. Filtering those again adds mouse lag and makes the character
    // slide across the screen on every start/stop/turn. Ease only changes to
    // the stance's local rig and the boom's release from an obstruction.
    // At the eye, looking along the aim; the chase camera starts afresh after.
    // The camera motion: the eye moved in the view's frame, then the view
    // turned in its own.
    // Fraction of the boom that is clear: the nearest hit of the center ray and
    // four rays to the camera's corners. The engine runs the corner rays
    // parallel to the boom; here they fan out from the pivot, so a ray never
    // starts inside a wall the soldier is pressed against.
    // Include the safety skin in the query. Testing only to the endpoint
    // then subtracting skin after a hit makes the camera jump by 8 cm each
    // time a pitched corner crosses a floor/wall (and repeat on easing out).

    pub fn frame<M: Math, C: Cast>(
        &mut self,
        dt: f64,
        input: &Input,
        def: &Def,
        motion: &Motion,
        cam: &mut Camera,
        world: &mut C,
    ) {
        let mut section = def.sections[input.posture.min(2) + if input.zoom > 1.0 { 3 } else { 0 }];
        if input.crouch > 0.0 {
            let (low, k) = (def.sections[1], input.crouch.min(1.0));
            let mix = |a: [f64; 3], b: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k) };
            section = Section {
                eye: mix(section.eye, low.eye),
                center: mix(section.center, low.center),
                offset: mix(section.offset, low.offset),
                tilt: section.tilt + (low.tilt - section.tilt) * k,
            };
        }
        let base = if input.first || input.zoom > 1.0 {
            def.first
        } else {
            def.third
        };
        let want = 2.0 * M::atan(M::tan(base / 2.0) / input.zoom);
        self.fov += (want - self.fov) * (1.0 - M::exp(-25.0 * dt));
        cam.fov = self.lens.vertical::<M>(self.fov, cam.aspect, cam.aspect, super::lens::Group::Foot);
        if input.first {
            cam.q = euler::<M>(input.pitch, input.yaw + PI, 0.0, false);
            cam.p = input
                .eye
                .unwrap_or_else(|| pivot::<M>(input.feet, input.yaw, v(section.eye)));
            cam.p = add(cam.p, rotate(motion.offset(), cam.q));
            cam.q = mul(cam.q, motion.turn::<M>());
            self.fresh = true;
            return;
        }
        if input.responsive {
            // The player's look is already timed by prediction. Follow only
            // changes in the local stance and recovery from an obstruction.
            let fresh = self.fresh || cam.p.distance_to(&input.feet) > 80.0;
            // The soldier's own chase camera: a droideka's tracker (a
            // following camera) keeps its own solver.
            let chase = self.chase.filter(|_| input.follow <= 0.0);
            let tethered = !self.near_clearance && chase.is_some() && input.tension > 0.0;
            let released = self.tethered && !tethered && !fresh;
            self.tethered = tethered;
            if fresh || input.follow > 0.0 || tethered {
                // A following or tethered camera eases its place instead
                // (below), as the 2004 tracker does: once, not on top of this.
                self.center = v(section.center);
                self.offset = v(section.offset);
                if fresh {
                    self.reach = 1.0;
                }
            } else {
                let k = 1.0 - M::exp(-15.0 * if input.posture == 2 { 0.5 } else { 1.0 } * dt);
                self.center = mix(self.center, v(section.center), k);
                self.offset = mix(self.offset, v(section.offset), k);
            }
            let mut torso = self.inner;
            let mut fan_lower = false;
            if let Some(scale) = chase {
                cam.near = CHASE_NEAR;
                let pivots = chase_pivots(scale, self.near_clearance);
                let want = v(pivots[input.posture.min(2)]);
                let k = 1.0 - M::exp(-15.0 * if input.posture == 2 { 0.5 } else { 1.0 } * dt);
                self.inner = if fresh { want } else { mix(self.inner, want, k) };
                torso = self.inner;
                if !self.near_clearance {
                    // A mouse turn uphill can put the head below ground before
                    // the next collision step lifts the body. Keep casting
                    // from the torso all the way to the shared upright offset,
                    // even when the pivot is high enough for parallel rays.
                    torso.z = v8math::min(torso.z, pivots[0][2]);
                    fan_lower = input.posture == 2
                        || (self.inner.z - pivots[2][2]).abs() < (self.inner.z - pivots[1][2]).abs();
                }
            }
            let pivot = pivot::<M>(input.feet, input.yaw, self.center);
            cam.q = euler::<M>(input.pitch - section.tilt, input.yaw + PI, 0.0, false);
            if tethered {
                // The boom hangs off the eased view, as the 2004 tracker's does.
                if !fresh && input.zoom <= 1.0 {
                    cam.q = slerp::<M>(self.view, cam.q, 1.0 - M::exp(-TETHER_AIM_TENSION * dt));
                }
                self.view = cam.q;
            }
            if fresh || tethered || input.zoom > 1.0 {
                self.leftover = None;
            }
            let boom = rotate(self.offset, cam.q);
            if self.near_clearance || chase.is_some() {
                if fresh {
                    self.clear_slots = [1.0; 5];
                    self.clear_slot = 0;
                    self.clear_smooth = 1.0;
                }
                let moved = sub(input.feet, self.feet);
                self.feet = input.feet;
                let trail = if self.near_clearance {
                    // The game eases the camera's place toward its target at the section's MoveTension on each of
                    // the camera's signed axes: 30 a second on all six for every 2005 soldier class (none sets
                    // it), half when prone, and a target more than 250 m away is taken at once. With one rate on
                    // every axis that is a plain ease, and the part of the target that moves is the soldier: so
                    // the followed point (TrackCenter) trails him at that rate, while turning the view stays
                    // immediate.
                    let rate = SWBF2_MOVE_TENSION * if input.posture == 2 { 0.5 } else { 1.0 };
                    if fresh || self.tracked.distance_to(&pivot) > SWBF2_SNAP_DISTANCE {
                        self.tracked = pivot;
                    } else {
                        self.tracked = mix(self.tracked, pivot, 1.0 - M::exp(-rate * dt));
                    }
                    self.lag = V::new(0.0, 0.0, 0.0);
                    sub(self.tracked, pivot)
                } else if tethered {
                    // The 2004 tracker: the camera's place, not the point it
                    // looks past, eases to where the soldier and the aim put it.
                    let wanted = plus(pivot, boom, 1.0);
                    if fresh || input.zoom > 1.0
                        || self.place.distance_to(&wanted) > TETHER_SNAP_DISTANCE
                    {
                        self.place = wanted;
                    } else {
                        let rate = input.tension * if input.posture == 2 { 0.5 } else { 1.0 };
                        self.place = mix(self.place, wanted, 1.0 - M::exp(-rate * dt));
                    }
                    self.lag = sub(self.place, wanted);
                    self.lag
                } else {
                    if fresh || released {
                        self.lag = V::new(0.0, 0.0, 0.0);
                    }
                    if !fresh {
                        self.lag = rise_lag::<M>(self.lag, moved, input, dt);
                    }
                    let place = plus(add(pivot, self.lag), boom, 1.0);
                    if released && input.zoom <= 1.0 && self.place.distance_to(&place) <= TETHER_SNAP_DISTANCE {
                        let mut aim = cam.q;
                        aim.conjugate();
                        self.leftover = Some((sub(self.place, place), mul(self.view, aim)));
                    }
                    let mut trail = self.lag;
                    if let Some((left, turn)) = self.leftover {
                        let rate = SOLDIER_TENSION * if input.posture == 2 { 0.5 } else { 1.0 };
                        let left = scale(left, M::exp(-rate * dt));
                        let turn = slerp::<M>(turn, three::Quaternion::default(), 1.0 - M::exp(-TETHER_AIM_TENSION * dt));
                        trail = add(trail, left);
                        cam.q = mul(turn, cam.q);
                        // A tenth of a millimetre and of a pixel: closed.
                        let closed = left.length_sq() < 1e-8 && turn.w.abs() > 1.0 - 1e-9;
                        self.leftover = (!closed).then_some((left, turn));
                    }
                    self.place = plus(add(pivot, trail), boom, 1.0);
                    self.view = cam.q;
                    trail
                };
                let followed = add(pivot, trail);
                // The rays and the pull-in start inside the body as it stands
                // now, never at a trailed point behind a wall.
                let from = match chase {
                    Some(_) => self::pivot::<M>(input.feet, input.yaw, torso),
                    None => followed,
                };
                let rail = match chase {
                    Some(_) => sub(plus(followed, boom, 1.0), from),
                    None => boom,
                };
                self.reach = self.pull::<M, _>(world, from, rail, cam, dt, fan_lower);
                cam.p = plus(from, rail, self.reach);
                if chase.is_none() {
                    // Trailing the soldier must not bring the eye nearer his own TrackCenter than the near distance
                    // (or than the rule itself puts it, for a boom shorter than that).
                    let floor = (boom.length() * self.reach).min(cam.near);
                    let from_pivot = sub(cam.p, pivot);
                    let length = from_pivot.length();
                    if length < floor && length > 1e-9 {
                        cam.p = plus(pivot, from_pivot, floor / length);
                    }
                }
                self.rest = cam.p;
                self.fresh = false;
                return;
            }
            let clear = clearance(world, pivot, boom, cam.q, 0.08, false);
            if fresh || clear < self.reach {
                self.reach = clear
            } else {
                self.reach += (clear - self.reach) * (1.0 - M::exp(-6.0 * dt));
            }
            cam.p = plus(pivot, boom, self.reach);
            // The 2004 tracker eases the camera's place toward this rest
            // place, so it glides to rest when the body stops dead (a
            // droideka unfolding at speed). A droideka's camera keeps up
            // sideways at once: the reticle stays in the middle across, on the
            // shot's line.
            let rest = cam.p;
            let moved = sub(input.feet, self.feet);
            self.feet = input.feet;
            self.lag = if fresh || (input.follow <= 0.0 && input.rise <= 0.0) {
                V::new(0.0, 0.0, 0.0)
            } else if input.follow <= 0.0 {
                rise_lag::<M>(self.lag, moved, input, dt)
            } else {
                let (sin, cos) = (M::sin(input.yaw), M::cos(input.yaw));
                let left = add(self.lag, sub(self.rest, rest));
                let k = M::exp(-input.follow * dt);
                let along = (left.x * sin + left.z * cos) * k;
                V::new(along * sin, left.y * k, along * cos)
            };
            self.rest = rest;
            if self.lag.length_sq() > 1e-8 {
                let boom = sub(add(rest, self.lag), pivot);
                let clear = clearance(world, pivot, boom, cam.q, 0.08, false);
                if clear < 1.0 {
                    cam.p = plus(pivot, boom, clear);
                } else {
                    cam.p = plus(pivot, boom, 1.0);
                }
            }
            self.fresh = false;
            return;
        }
        let pivot = pivot::<M>(input.feet, input.yaw, v(section.center));
        let want = euler::<M>(input.pitch - section.tilt, input.yaw + PI, 0.0, false);
        cam.q = if self.fresh || cam.p.distance_to(&pivot) > 80.0 {
            want
        } else {
            slerp::<M>(cam.q, want, 1.0 - M::exp(-30.0 * dt))
        };
        let boom = rotate(v(section.offset), cam.q);
        let clear = clearance(world, pivot, boom, cam.q, 0.08, false);
        if clear < self.reach {
            self.reach = clear
        } else {
            self.reach += (clear - self.reach) * (1.0 - M::exp(-6.0 * dt));
        }
        let target = plus(pivot, boom, self.reach);
        if self.fresh || cam.p.distance_to(&target) > 80.0 {
            cam.p = target;
            self.fresh = false;
            return;
        }
        cam.p = ease_axes::<M>(
            cam.p,
            cam.q,
            target,
            V::default(),
            [15.0 * if input.posture == 2 { 0.5 } else { 1.0 }; 6],
            dt,
        );
        let boom = sub(cam.p, pivot);
        let clear = clearance(world, pivot, boom, cam.q, 0.08, false);
        if clear < 1.0 {
            cam.p = plus(pivot, boom, clear)
        }
    }
}
/// The 2004 game's own soldier, Enhanced: the camera trails his rise (`Input::rise`), so
/// he climbs up the screen in a jump and the camera catches up as he comes
/// down; it never hangs above him (he lands on his place). Across and along the
/// ground it keeps up at once: a trail there is a world-space offset that the
/// instant turn of the view swings to the side, so every start, stop, strafe
/// and turn slid the soldier across the screen, and online it filtered the
/// prediction's own correction easing a second time (the body felt late).
fn rise_lag<M: Math>(lag: V, moved: V, input: &Input, dt: f64) -> V {
    if input.rise <= 0.0 {
        return V::new(0.0, 0.0, 0.0);
    }
    let k = M::exp(-input.rise * if input.posture == 2 { 0.5 } else { 1.0 } * dt);
    let left = sub(lag, moved);
    if left.length_sq() > 100.0 {
        V::new(0.0, 0.0, 0.0)
    } else {
        // Never above him: only a lag below his feet is kept.
        let below = if left.y < 0.0 { left.y } else { 0.0 };
        V::new(0.0, below * k, 0.0)
    }
}
pub fn pivot<M: Math>(feet: V, yaw: f64, center: V) -> V {
    let sin = M::sin(yaw);
    let cos = M::cos(yaw);
    V::new(
        feet.x + sin * center.z - cos * center.x,
        feet.y + center.y,
        feet.z + cos * center.z + sin * center.x,
    )
}
pub fn clearance<C: Cast>(
    world: &mut C,
    pivot: V,
    boom: V,
    q: three::Quaternion,
    skin: f64,
    static_only: bool,
) -> f64 {
    if boom.length_sq() < 1e-8 {
        return 1.0;
    }
    let right = rotate(V::new(0.4, 0.0, 0.0), q);
    let up = rotate(V::new(0.0, 0.4, 0.0), q);
    let mut reach: f64 = 1.0;
    // SoldierCamera.clearance's rays fan from one pivot, with the safety
    // skin included in each query, so touching a floor cannot jump 8 cm.
    for (a, b) in [
        (0.0, 0.0),
        (1.0, 1.0),
        (1.0, -1.0),
        (-1.0, 1.0),
        (-1.0, -1.0),
    ] {
        let dir = plus(plus(boom, right, a), up, b);
        let far = dir.length();
        let dir = scale(dir, 1.0 / far);
        if let Some(distance) = world.cast(pivot, dir, far + skin, static_only) {
            reach = reach.min((distance - skin).max(0.0) / far);
        }
    }
    reach
}

/// Offset of the four outer chase-camera rays beside the boom (m).
const PARALLEL_RAY_OFFSET: f64 = 0.4;
/// 2005 game chase-camera place easing rate per camera axis (1/s): the section's MoveTension default.
const SWBF2_MOVE_TENSION: f64 = 30.0;
/// 2005 game chase camera: a target farther than this from the camera's place is taken at once (m).
const SWBF2_SNAP_DISTANCE: f64 = 250.0;
/// The same for the 2004 soldier's tethered camera (m).
const TETHER_SNAP_DISTANCE: f64 = 80.0;
/// 1/s: the 2004 own soldier's tether (`Input::tension`): the games'
/// MoveTension for a soldier's unzoomed camera.
pub const SOLDIER_TENSION: f64 = 15.0;
/// 2004 soldier's unzoomed camera: the rate at which its view eases to the aim (1/s).
const TETHER_AIM_TENSION: f64 = 30.0;
/// Obstruction-fraction hold band while obstructed.
const CLEAR_HOLD: f64 = 0.15;
/// Obstruction-fraction linear ease-out rate (1/s).
const CLEAR_EASE_RATE: f64 = 0.75;
/// Parallel ray offsets in camera right/up coordinates.
const RAY_OFFSETS: [(f64, f64); 5] = [
    (0.0, 0.0),
    (PARALLEL_RAY_OFFSET, PARALLEL_RAY_OFFSET),
    (-PARALLEL_RAY_OFFSET, PARALLEL_RAY_OFFSET),
    (PARALLEL_RAY_OFFSET, -PARALLEL_RAY_OFFSET),
    (-PARALLEL_RAY_OFFSET, -PARALLEL_RAY_OFFSET),
];

impl Soldier {
    /// The games' chase-camera obstruction pull-in, as the fraction of the boom
    /// `L` from `from` (inside the soldier's body) to the wanted eye.
    ///
    /// - A ray runs from `from` toward the wanted eye less the near distance
    ///   (length `L - near`), moved sideways by one of [`RAY_OFFSETS`] in the
    ///   camera's right and up axes. In the 2004 game all five are cast
    ///   each call; otherwise one, the offsets taken in turn, so a full
    ///   sweep takes five drawn frames (the 2005 game, in a single-player
    ///   battle). The unzoomed 2004 prone camera checks the eye and fans
    ///   its lower rays. A shortened boom needs up to three extra checks
    ///   per lower corner.
    /// - Each offset keeps the clear fraction of its last ray (1 when clear);
    ///   the smallest of the five is filtered over frames: a smaller value is
    ///   taken at once; a larger one is ignored while the view is still
    ///   obstructed and within [`CLEAR_HOLD`] of the current one; any other is
    ///   approached at [`CLEAR_EASE_RATE`] a second.
    /// - The eye goes at `near + s * (L - near)` from `from`. Even with no
    ///   space for the whole near plane, the eye stays at least the near
    ///   distance from the body pivot.
    ///
    /// A boom shorter than 1 cm has no pullback. No heap allocation.
    fn pull<M: Math, C: Cast>(&mut self, world: &mut C, from: V, boom: V, cam: &mut Camera, dt: f64, fan_lower: bool) -> f64 {
        let len = boom.length();
        if len * len <= 1e-4 {
            return 1.0;
        }
        let near = cam.near.max(0.0);
        let dir = scale(boom, 1.0 / len);
        // Shorter than the near distance, the ray runs back past its start.
        let seg = len - near;
        let right = rotate(V::new(1.0, 0.0, 0.0), cam.q);
        let up = rotate(V::new(0.0, 1.0, 0.0), cam.q);
        let prone = fan_lower && seg > 0.0;
        let half_height = if prone { near * M::tan(DEG * 0.5 * cam.fov) } else { 0.0 };
        for _ in 0..if self.near_clearance { 1 } else { 5 } {
            let slot = usize::from(self.clear_slot % 5);
            let (ox, oy) = RAY_OFFSETS[slot];
            // The prone pivot is lower than the corner offset. Even a sideways
            // offset can start underground on a slope and hit the floor on exit.
            // Fan from the pivot to the lower corners, guarding at least
            // the usual ray offsets even with a narrow lens.
            let frac = if prone && oy < 0.0 {
                let width = half_height * cam.aspect;
                let guard = V::new(ox.signum() * v8math::max(width, ox.abs()), -v8math::max(half_height, -oy), -near);
                let ray = add(boom, rotate(guard, cam.q));
                let reach = ray.length();
                world.cast(from, norm(ray), reach, false).map_or(1., |d| (d / reach).clamp(0., 1.))
            } else if prone && slot == 0 {
                // Looking up can put the eye below a slope even when the
                // near plane clears it. Keep the 2004 camera's 8 cm skin
                // so the corner checks start on the visible side of a hit.
                let skin = 0.08;
                world.cast(from, dir, len + skin, false).map_or(1., |d| ((d - skin - near) / seg).clamp(0., 1.))
            } else if seg == 0.0 {
                1.0
            } else {
                let start = plus(plus(from, right, ox), up, oy);
                let reach = seg.abs();
                world
                    .cast(start, scale(dir, seg.signum()), reach, false)
                    .map_or(1.0, |d| (d / reach).clamp(0.0, 1.0))
            };
            self.clear_slots[slot] = frac;
            self.clear_slot = (self.clear_slot + 1) % 5;
        }
        let mut min_frac = 1.0_f64;
        for &s in &self.clear_slots {
            if s < min_frac {
                min_frac = s;
            }
        }
        if min_frac < self.clear_smooth {
            self.clear_smooth = min_frac;
        } else if min_frac != 1.0 && min_frac <= self.clear_smooth + CLEAR_HOLD {
            // Hold small increases while still obstructed.
        } else {
            self.clear_smooth = (self.clear_smooth + CLEAR_EASE_RATE * dt.max(0.0)).min(min_frac);
        }
        // The fan narrows when the camera retracts or eases back out. The
        // rendered near plane stays full size. Only sweep a corner along
        // the rail if it is blocked at the eased eye: a sweep starting
        // underground would otherwise pull in on the way out of the floor.
        if prone && self.clear_smooth < 1. {
            let width = half_height * cam.aspect;
            let closest = plus(from, dir, near);
            let offsets = [-width, width].map(|x| rotate(V::new(x, -half_height, -near), cam.q));
            let travel = self.clear_smooth * seg;
            let eye = plus(closest, dir, travel);
            let fit = |world: &mut C, eye, offset: V| {
                let far = offset.length();
                world.cast(eye, norm(offset), far, false).filter(|&d| d > 0. && d < far - 1e-8)
                    .map_or(near, |d| v8math::max(near * d / far, LEAST_NEAR))
            };
            for offset in offsets {
                let limit = fit(world, eye, offset);
                if limit < near {
                    if let Some(hit) = (travel > 0.).then(|| world.cast(add(closest, offset), dir, travel, false)).flatten() {
                        self.clear_smooth = (hit / seg).clamp(0., self.clear_smooth);
                    } else {
                        cam.near = v8math::min(cam.near, limit);
                    }
                }
            }
            // Pulling in for cover on one side can bury the opposite
            // corner on a cross-slope. Fit both at the same final eye.
            if self.clear_smooth * seg < travel {
                let final_eye = plus(closest, dir, self.clear_smooth * seg);
                cam.near = v8math::min(fit(world, final_eye, offsets[0]), fit(world, final_eye, offsets[1]));
            }
        }
        (near + self.clear_smooth * seg) / len
    }
}
/// Where a camera at `from`, turned by `q`, eases to on its way to `target`. `moved` is how far the target went
/// since the last frame (`trail`); zero for one that stands.
pub fn ease_axes<M: Math>(from: V, q: three::Quaternion, target: V, moved: V, rates: [f64; 6], dt: f64) -> V {
    // easeAxes: each signed camera-frame axis follows
    // at its own authored rate, before being rotated back to world space.
    let mut local = rotate(sub(target, from), inv(q));
    let moved = rotate(moved, inv(q));
    let x = rates[if local.x > 0.0 { 0 } else { 1 }];
    let y = rates[if local.y > 0.0 { 2 } else { 3 }];
    let z = rates[if local.z > 0.0 { 4 } else { 5 }];
    local.x = local.x * (1.0 - M::exp(-x * dt)) - moved.x * trail::<M>(x, dt);
    local.y = local.y * (1.0 - M::exp(-y * dt)) - moved.y * trail::<M>(y, dt);
    local.z = local.z * (1.0 - M::exp(-z * dt)) - moved.z * trail::<M>(z, dt);
    add(from, rotate(local, q))
}
/// The share of its target's move in this frame that an eased camera holds back.
///
/// Easing alone (`1 - exp(-rate * dt)` of the way to where the target now is) trails a target moving at `v` by
/// `v * dt * k / (1 - k)`, `k = exp(-rate * dt)`: further on a short frame than on a long one. Behind a craft at
/// 100 m/s that is tenths of a metre between two uneven frames, and the craft shakes in the picture. This keeps
/// the trail of 60 frames a second at every frame time, so there it is nothing and the easing is as it was.
pub fn trail<M: Math>(rate: f64, dt: f64) -> f64 {
    const FRAME: f64 = 1.0 / 60.0;
    if !(rate > 0.0 && dt > 0.0) || dt == FRAME {
        return 0.0;
    }
    let (kept, whole) = (M::exp(-rate * dt), M::exp(-rate * FRAME));
    // A rate or a frame too small to move the camera at all.
    if kept == 1.0 || whole == 1.0 {
        return 0.0;
    }
    FRAME * whole / (1.0 - whole) * (1.0 - kept) / dt - kept
}

/// PlayerCombat.viewBasis, viewEye and eye. A displayed
/// soldier supplies its own body-position clock independently of the feet
/// after stair/correction smoothing. Authority supplies its canonical basis.
// The authority basis can precede a correction to the displayed feet.
// Subtract body position and add smoothed feet as two separate operations.
// Prone selects the lateral pivot eye before the zoom-dependent setback.
// A droideka supplies its own scalar height through the outer phase instead.
// HUD and speculative shots still have separate gameplay basis consumers.
// This function is the sole eye writer used by the own camera phase.
// SoldierCamera.combatEye eye/target/FOV solver across posture and first-person state.
#[allow(clippy::too_many_arguments)]
pub fn combat_eye<M: Math>(
    feet: V,
    position: V,
    yaw: f64,
    pitch: f64,
    posture: usize,
    air: bool,
    zoom: f64,
    basis: Option<[V; 4]>,
) -> V {
    let posture = if air { 0 } else { posture.min(2) };
    let (pivot, origin, left, forward) = if let Some([pivot, origin, left, forward]) = basis {
        (pivot, origin, left, forward)
    } else {
        let basis=crate::aim::Basis::new::<M>(position,yaw,pitch,posture,air);
        let (pivot,origin,left,forward)=(basis.pivot,basis.origin,basis.left,basis.direction);
        (pivot, origin, left, forward)
    };
    let eye = if !air && posture == 2 {
        plus(pivot, left, -0.12)
    } else {
        origin
    };
    plus(
        add(sub(eye, position), feet),
        forward,
        if zoom > 1.0 { -0.6 } else { -0.3 },
    )
}
