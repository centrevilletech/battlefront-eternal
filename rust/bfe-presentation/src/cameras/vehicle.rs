//! VehicleCamera and updateFlightCamera and flight/camera.js.
//! Matrices here are factual hull/seat frames supplied by retained rigs;
//! camera placement, obstruction, blending and FOV belong to this phase.

use super::{
    lens::Group,
    math::*,
    soldier::{clearance, ease_axes, trail},
    Camera, Cast,
};
use three::{Matrix4 as M, Quaternion as Q, Vector3 as V};

#[derive(Clone, Copy)]
pub struct Seat {
    pub eye: V,
    pub center: V,
    pub offset: V,
    pub tilt: f64,
    pub first: f64,
    pub third: f64,
    pub rates: [f64; 6],
    pub aim: f64,
}
// VehicleCamera's inputs distinguish several frames that can share a hull.
// Position is authority or displayed position on the caller's own clock.
// The seat frame leaves a repulsor pilot's lean and vertical bob out.
// The hull frame retains that lean for a cockpit mounted inside the model.
// The flight frame retains the controller's pitch/roll without display bank.
// Drawn orientation includes the bank used by the visible pilot's head.
// An exposed rider can supply a posed head node instead of EyePointOffset.
// Direction may already be canonical F2 aim rather than a previewed angle.
// Preview is optional; absence must not be replaced with a zero vector.
// Bounds are local model extents, used only to decide whether to hide a hull.
// Velocity is a world-space fact, shared by chase lead and speed response.
// Human look yaw can be absent, distinct from an explicitly level look.
// Health and age drive the original deterministic flight damage response.
// Each scalar was formerly read from VehicleDriver or the selected Vehicle.
pub struct Input {
    pub id: f64,
    pub reset: bool,
    pub flying: bool,
    pub walking: bool,
    pub seat: usize,
    pub eye_hull: bool,
    pub first: bool,
    pub frame: M,
    pub hull: M,
    pub position: V,
    pub drawn: Q,
    pub flight_frame: Q,
    pub eye_node: Option<V>,
    pub direction: V,
    pub preview: Option<V>,
    pub velocity: V,
    pub center: V,
    pub size: V,
    pub bounds: [f64; 6],
    pub yaw: f64,
    pub tilt: f64,
    pub roll: f64,
    pub spin: f64,
    pub max_speed: f64,
    pub human: bool,
    pub look_yaw: Option<f64>,
    pub look_pitch: f64,
    pub boosting: bool,
    pub age: f64,
    pub health: f64,
    pub blend_duration: f64,
    pub bike: bool,
    pub view: Seat,
}
#[derive(Default)]
pub struct Vehicle {
    pub set: bool,
    last_id: f64,
    first: bool,
    mode: u8,
    pub speed_effect: f64,
    pub reach: f64,
    pub fov: f64,
    pub enclosed: bool,
    pub look_at: V,
    /// Where the eased camera was going in the last frame, and which way it was to look.
    place: Option<V>,
    want: Option<Q>,
    last_health: Option<f64>,
    hit_shake: f64,
    blend_time: Option<f64>,
    blend_p: V,
    blend_q: Q,
    blend_fov: f64,
    /// When true, ground vehicle and walker pilots use each class's authored
    /// TrackCenter, TrackOffset, TiltValue and FOV via `Vehicle::seat` locked
    /// to the sloped hull frame instead of the fallback chase boom.
    pub authored_pilot_chase: bool,
    /// How the horizontal angle becomes the drawn one (`lens.rs`); the released rule by default.
    pub lens: super::lens::Lens,
}
impl Vehicle {
    pub fn new() -> Self {
        Self {
            reach: 1.0,
            ..Self::default()
        }
    }
    // Ports VehicleCamera.update from vehicles.js as one selected owner.
    // A changed hull, perspective or camera kind starts a fresh section.
    // Only a flyer pilot enters the separate flight controller below.
    // Passenger sections retain the ordinary seat camera, even in a flyer.
    // Ground pilots keep the client's hover/bike chase values and speed easing.
    // Walking pilots use their authored section instead of a hover boom.
    // FOV is horizontal content; only the final lens converts it to vertical.
    // Native frame state survives the host's body and attachment phases.
    pub fn frame<T: Math, C: Cast>(
        &mut self,
        input: &Input,
        cam: &mut Camera,
        dt: f64,
        world: &mut C,
    ) {
        if input.reset {
            self.set = false
        }
        if input.flying && input.seat == 0 {
            self.flight::<T, C>(input, cam, dt, world);
            return;
        }
        let mode = if input.seat == 0 && !input.walking && !self.authored_pilot_chase {
            0
        } else {
            1
        };
        let fresh =
            !self.set || self.first != input.first || self.last_id != input.id || self.mode != mode;
        self.last_id = input.id;
        self.first = input.first;
        self.mode = mode;
        if input.first {
            (self.place, self.want) = (None, None)
        }
        let speed = input.velocity.length();
        let intensity = if input.flying {
            0.0
        } else {
            let x = clamp(
                (speed - 12.0) / ((25.0f64.max(input.max_speed * 0.85)) - 12.0),
                0.0,
                1.0,
            );
            x * x * (3.0 - 2.0 * x)
        };
        self.speed_effect += (intensity - self.speed_effect) * (1.0 - T::exp(-4.0 * dt));
        let fov = if mode == 0 {
            (if input.first {
                if input.bike {
                    80.0
                } else {
                    78.0
                }
            } else if input.bike {
                82.0
            } else {
                85.0
            }) * DEG
        } else if input.first {
            input.view.first
        } else {
            input.view.third
        };
        self.fov = if fresh {
            fov
        } else {
            self.fov + (fov - self.fov) * (1.0 - T::exp(-25.0 * dt))
        };
        let fov_aspect = if self.authored_pilot_chase {
            cam.aspect.min(4.0 / 3.0)
        } else {
            cam.aspect
        };
        let group = if input.flying { Group::Flight } else { Group::Vehicle };
        cam.fov = self.lens.vertical::<T>(self.fov, cam.aspect, fov_aspect, group);
        if input.first {
            self.eye(input, cam)
        } else if mode == 0 {
            self.chase::<T, C>(input, cam, dt, fresh, world)
        } else {
            self.seat::<T, C>(input, cam, dt, fresh, world)
        }
        self.set = true;
    }
    /// Turns the view toward `want` at `rate`, keeping one trail behind a turning craft at any frame time.
    fn turn<T: Math>(&mut self, cam: &mut Camera, want: Q, rate: f64, dt: f64) {
        cam.q = slerp::<T>(cam.q, want, 1.0 - T::exp(-rate * dt));
        let held = trail::<T>(rate, dt);
        if let (Some(last), true) = (self.want, held != 0.0) {
            let back = slerp::<T>(Q::new(0.0, 0.0, 0.0, 1.0), mul(last, inv(want)), held);
            cam.q = normalize(mul(back, cam.q));
        }
    }
    // The hull's frame with its lean: as drawn between ticks on the client, at
    // the tick in the simulation.
    // Inside the hull's box (a cockpit) the hull leaves the view; outside
    // it (a saddle) it stays.

    // VehicleCamera.eyeView uses the full hull for a pilot or rigid seat.
    // A turret seat with a rotating node instead uses its aiming frame.
    // The rider head receives the original ten-centimetre up displacement.
    // Enclosure is measured back in the same frame that placed the eye.
    // Its strict 15 cm margins keep a saddle outside the hidden hull case.
    // Heading comes from aim or preview, while up remains the subject's up.
    // This path snaps at once; only flight cockpit transitions blend a pose.
    fn eye(&mut self, i: &Input, cam: &mut Camera) {
        let frame = if i.eye_hull { &i.hull } else { &i.frame };
        let up = column(frame, 1);
        cam.p = if let Some(eye) = i.eye_node {
            plus(eye, up, 0.1)
        } else {
            transformed(i.view.eye, frame)
        };
        let mut inverse = *frame;
        inverse.invert();
        let local = transformed(cam.p, &inverse);
        let b = i.bounds;
        // Enclosed or unmanned cockpits (no visible rider head) always hide the exterior hull in
        // first person, even when EyePointOffset sits behind the chassis bounds (e.g. hailfire).
        // Open saddles with a visible rider hide the hull only if the head sits inside the bounds.
        self.enclosed = i.eye_node.is_none()
            || (local.x > b[0] + 0.15
                && local.x < b[3] - 0.15
                && local.y > b[1] + 0.15
                && local.y < b[4] - 0.15
                && local.z > b[2] + 0.15
                && local.z < b[5] - 0.15);
        cam.q = look_basis(scale(i.preview.unwrap_or(i.direction), -1.0), up);
    }
    // Where it rests: behind the heading (half the nose's pitch) and above.
    // The walls: the boom from the hull's centre to the camera.
    // What it looks at: a point ahead of the nose (a flyer: nose metres
    // along the heading, so the view stays behind the tail looking a
    // little past the nose) or ahead along the velocity (a hover), a
    // little above the hull, swung a share of the way toward the look the
    // nose is following (steer).
    // The bank rolls the view a share of the way; the barrel roll (spin)
    // takes it all the way round with the hull.

    // VehicleCamera.hoverChase keeps the game's page-specific hover framing.
    // The minimum boom avoids tiny hulls moving the eye inside the body.
    // Bike height and distance retain their separate authored-name rule.
    // Velocity lead is world-space and does not rotate with the view.
    // Ground roll and tilt affect the requested turn, not the body origin.
    // A fresh owner or a distant camera snaps instead of crossing the map.
    // Obstruction retracts its boom before any lagged position is published.
    // A later clear frame eases outward without filtering mouse aim twice.
    fn chase<T: Math, C: Cast>(
        &mut self,
        i: &Input,
        cam: &mut Camera,
        dt: f64,
        fresh: bool,
        world: &mut C,
    ) {
        let spec: [f64; 6] = if i.bike {
            [1.9, 7.0, 1.6, 2.2, 10.0, 9.0]
        } else {
            [1.7, 8.0, 1.1, 2.6, 9.0, 8.0]
        };
        let pivot = add(rotate(i.center, axis::<T>(UP, i.yaw)), i.position);
        let back = spec[1].max(spec[0] * i.size.z);
        let up = spec[3].max(spec[2] * i.size.y);
        let pitch = i.tilt * 0.5;
        let dir = V::new(
            T::sin(i.yaw) * T::cos(pitch),
            T::sin(pitch),
            T::cos(i.yaw) * T::cos(pitch),
        );
        let rest = plus(plus(pivot, dir, -back), UP, up);
        let snap = fresh || cam.p.distance_to(&rest) > 80.0;
        if snap {
            cam.p = rest
        } else {
            let moved = self.place.map_or(V::default(), |last| sub(rest, last));
            cam.p = plus(mix(cam.p, rest, 1.0 - T::exp(-spec[4] * dt)), moved, -trail::<T>(spec[4], dt))
        }
        self.place = Some(rest);
        let boom = sub(cam.p, pivot);
        let clear = clearance(world, pivot, boom, cam.q, 0.08, false);
        if snap || clear < self.reach {
            self.reach = clear
        } else {
            self.reach += (clear - self.reach) * (1.0 - T::exp(-6.0 * dt));
        }
        cam.p = plus(pivot, boom, self.reach);
        // Hover cameras lead the velocity by 0.22 s. Their nose and steering
        // factors are zero in both authored chase presets, kept out of the
        // lens rather than calculated and discarded on each frame.
        self.look_at = plus(plus(pivot, i.velocity, 0.22), UP, up * 0.2);
        let mut dir = sub(self.look_at, cam.p);
        if dir.length_sq() < 1e-6 {
            dir = V::new(T::sin(i.yaw), 0.0, T::cos(i.yaw))
        }
        dir = norm(dir);
        let bank = (i.roll - i.spin) * 0.2 + i.spin;
        let mut upward = UP;
        if bank != 0.0 {
            upward = rotate(upward, axis::<T>(dir, bank))
        }
        let want = mul(
            look_basis(scale(dir, -1.0), upward),
            axis::<T>(V::new(1.0, 0.0, 0.0), -7.0 * DEG),
        );
        if snap {
            cam.q = want
        } else {
            self.turn::<T>(cam, want, spec[5], dt)
        }
        self.want = Some(want);
    }
    // Human mouse aim already has its final direction. Keep positional
    // follow and wall recovery smooth without filtering the sight a second time.
    // Where it should be, then as far along the rays from the seat frame as
    // the walls allow (pulled in at once, eased back out).
    // Each camera axis eases separately, at its section's MoveTension.
    // The eased spot can lag behind a new wall: check where it will draw.
    // The share of the boom (this.boom from this.origin) that is clear: the
    // nearest hit of the centre ray and four to the camera's corners, the
    // hull itself left out.

    // VehicleCamera.seatChase is also the walking pilot's camera.
    // Its TrackCenter is transformed by the subject frame before the offset.
    // TrackOffset is transformed by the camera turn, so tilt affects the boom.
    // The seat's aim tension eases its turn except on the fresh snap.
    // A vehicle passenger does not inherit the pilot's speed field of view.
    // A hull id change resets the camera even if the section values match.
    // The collision origin is 1.5 m up in the seat's subject frame.
    // The shared follow routine also resolves the actual lagged endpoint.
    fn seat<T: Math, C: Cast>(
        &mut self,
        i: &Input,
        cam: &mut Camera,
        dt: f64,
        fresh: bool,
        world: &mut C,
    ) {
        let track_frame = if self.authored_pilot_chase && i.seat == 0 {
            &i.hull
        } else {
            &i.frame
        };
        let up = column(track_frame, 1);
        let want = mul(
            look_basis(
                scale(i.preview.unwrap_or(i.direction), -1.0),
                up,
            ),
            axis::<T>(V::new(1.0, 0.0, 0.0), -i.view.tilt),
        );
        let pivot = transformed(i.view.center, track_frame);
        let snap = fresh || cam.p.distance_to(&pivot) > 80.0;
        if snap || i.human {
            cam.q = want
        } else {
            self.turn::<T>(cam, want, i.view.aim, dt)
        }
        self.want = Some(want);
        cam.up = rotate(UP, cam.q);
        let origin = transformed(V::new(0.0, 1.5, 0.0), track_frame);
        self.follow::<T, C>(i.view, cam, origin, pivot, snap, dt, world);
    }
    // Ports VehicleCamera.follow's obstruction and per-axis release.
    // Pulling a boom in is immediate; releasing it retains its own clock.
    // The desired target can be clear while last frame's eye is behind a wall.
    // Resolve that eased endpoint too before publishing the rendered camera.
    // Its corner rays include the near-plane skin in their query length.
    // The own hull is excluded by stable collision slot in the native adapter.
    // No candidate list or scratch vector crosses back to the client.
    // VehicleCamera.follow third-person chase solver.
    #[allow(clippy::too_many_arguments)]
    fn follow<T: Math, C: Cast>(
        &mut self,
        seat: Seat,
        cam: &mut Camera,
        origin: V,
        pivot: V,
        snap: bool,
        dt: f64,
        world: &mut C,
    ) {
        let target = add(rotate(seat.offset, cam.q), pivot);
        let boom = sub(target, origin);
        let clear = clearance(world, origin, boom, cam.q, 0.08, false);
        if snap || clear < self.reach {
            self.reach = clear
        } else {
            self.reach += (clear - self.reach) * (1.0 - T::exp(-6.0 * dt));
        }
        let target = plus(origin, boom, self.reach);
        if snap {
            cam.p = target
        } else {
            let moved = self.place.map_or(V::default(), |last| sub(target, last));
            cam.p = ease_axes::<T>(cam.p, cam.q, target, moved, seat.rates, dt);
            // The actual eased point can still trail behind a new wall.
            // VehicleCamera.seatChase resolves that point a second time.
            let boom = sub(cam.p, origin);
            let clear = clearance(world, origin, boom, cam.q, 0.08, false);
            if clear < 1.0 {
                cam.p = plus(origin, boom, clear)
            }
        }
        self.place = Some(target);
    }
    // Flight cameras beyond 80 m jump; wall release eases back out at 6/s.
    // Each axis of a camera eases toward where it should be on its own, in the
    // camera's frame, at its section's rate for the way it has to go
    // (MoveTension: right, left, up, down, back, forward), as the 2004 game's
    // camera section moves it.
    // A camera turned to look along `ahead` with `upward` as its up.
    // The pilot's views of his craft, as the 2004 game shows them (docs/
    // vehicles.md "Camera"). Behind it, the chase camera of his section: it looks
    // along the craft's nose with the craft's up, pitched down by TiltValue,
    // turning toward that at AimTension; it rests at TrackCenter in the craft's
    // frame and TrackOffset (right, up, back) in its own, walls pulling it in,
    // and each of its axes eases there at its MoveTension. The frame is the one
    // the craft flies by: the camera does not lean with the drawn hull. In the
    // cockpit, the eye (EyePointOffset) on the drawn hull looks along the nose.
    // The field of view across is ThirdPersonFOV behind and FirstPersonFOV in
    // the cockpit (48 degrees unless the section sets one); it does not change
    // with speed, and nothing blurs. A 2004 view change cuts directly to
    // the other camera. The 2005 flyer keeps its timed blend.
    // The eased spot can lag behind a new wall: check where it will draw.
    // The way between the two views stays out of walls.

    // Ports updateFlightCamera.
    // The flight frame excludes the display bank that belongs to hull posing.
    // Pilot look and preview aim are applied in their original frames.
    // Chase turn follows AimTension; signed movement uses six MoveTensions.
    // When supplied, cameraBlendTime eases a switch from the view
    // and lens currently on screen.
    // A collision resolution follows blending so the transition stays clear.
    // Boost and low-health oscillations retain the vehicle's age clock.
    // They consume no cosmetic random stream and never perturb world RNG.
    // First-person near plane is restored on every cockpit frame.
    fn flight<T: Math, C: Cast>(&mut self, i: &Input, cam: &mut Camera, dt: f64, world: &mut C) {
        // Starting a chase from the cockpit would ease through the hull
        // even without a timed blend. Start at the cleared boom instead.
        let cut = self.first != i.first && i.blend_duration == 0.0;
        let fresh = !self.set || self.last_id != i.id || cut;
        if fresh {
            self.blend_time = None;
        } else if self.first != i.first {
            self.blend_p = cam.p;
            self.blend_q = cam.q;
            self.blend_fov = cam.fov;
            self.blend_time = Some(0.0)
        }
        self.last_id = i.id;
        self.first = i.first;
        if let Some(h) = self.last_health {
            if i.health < h {
                self.hit_shake = 0.3
            }
        }
        self.last_health = Some(i.health);
        self.hit_shake = (self.hit_shake - dt).max(0.0);
        self.speed_effect = 0.0;
        if i.first {
            (self.place, self.want) = (None, None);
            let up = rotate(UP, i.drawn);
            cam.up = up;
            cam.p = add(rotate(i.view.eye, i.drawn), i.position);
            cam.q = mul(i.drawn, axis::<T>(UP, PI));
            self.enclosed = true;
            cam.near = 0.03;
            if self.hit_shake != 0.0 {
                cam.p = plus(cam.p, up, T::sin(i.age * 73.0) * self.hit_shake * 0.25)
            }
            if i.boosting {
                cam.p = plus(cam.p, up, T::sin(i.age * 51.0) * 0.025)
            }
        } else {
            self.enclosed = false;
            cam.near = 0.1;
            let mut frame = M::default();
            frame.compose(&i.position, &i.flight_frame, &V::new(1.0, 1.0, 1.0));
            let want = mul(
                look_basis(
                    rotate(V::new(0.0, 0.0, -1.0), i.flight_frame),
                    rotate(UP, i.flight_frame),
                ),
                axis::<T>(V::new(1.0, 0.0, 0.0), -i.view.tilt),
            );
            let pivot = transformed(i.view.center, &frame);
            let snap = fresh || cam.p.distance_to(&pivot) > 80.0;
            if snap {
                cam.q = want
            } else {
                self.turn::<T>(cam, want, i.view.aim, dt)
            }
            self.want = Some(want);
            cam.up = rotate(UP, cam.q);
            let origin = transformed(V::new(0.0, 1.5, 0.0), &frame);
            self.follow::<T, C>(i.view, cam, origin, pivot, snap, dt, world);
            self.look_at = pivot;
        }
        let across = if i.first { i.view.first } else { i.view.third };
        let fov_aspect = if self.authored_pilot_chase {
            cam.aspect.min(4.0 / 3.0)
        } else {
            cam.aspect
        };
        let mut fov = self.lens.vertical::<T>(across, cam.aspect, fov_aspect, Group::Flight);
        if let Some(time) = self.blend_time {
            if time < i.blend_duration {
                let time = time + dt;
                self.blend_time = Some(time);
                let t = (time / i.blend_duration).min(1.0);
                let a = t * t * (3.0 - 2.0 * t);
                cam.p = mix_vectors(self.blend_p, cam.p, a);
                cam.q = slerp_vectors::<T>(self.blend_q, cam.q, a);
                fov = self.blend_fov + (fov - self.blend_fov) * a;
                let boom = sub(cam.p, i.position);
                cam.p = plus(
                    i.position,
                    boom,
                    clearance(world, i.position, boom, cam.q, 0.08, false),
                );
            }
        }
        cam.fov = fov;
        self.set = true;
    }
}
// A turret seat's camera, as the 2004 game's (the seat's camera on the
// camera section; docs/formats.md "Vehicle seats"). Behind the
// gun, it looks along the aim with the aim frame's up, pitched down by
// TiltValue, from TrackCenter in the aim frame plus TrackOffset in its own
// (Turret.cameraRest); its turn follows the mouse at once (a player's aim
// already has its final direction, as a vehicle seat's), and each of its
// axes eases toward where it should be at MoveTension, 30/s unless the
// class sets it. Five rays from 1.5 m up in the aim frame, the turret
// itself left out, pull it in at walls at once; it eases back out at 6/s.
// More than 80 m from where it should be, it jumps. In first person it is
// at the eye looking straight down the aim. Both fields of view are the
// class's (48 degrees across); zoomed, the first person's, narrowed by the
// zoom.

#[derive(Default)]
pub struct Turret {
    pub fresh: bool,
    /// Where the eased camera was going in the last frame.
    place: Option<V>,
    pub reach: f64,
    pub fov: Option<f64>,
    /// How the horizontal angle becomes the drawn one (`lens.rs`); the released rule by default.
    pub lens: super::lens::Lens,
}
// TurretCamera from gunner.js keeps its own reach and null initial FOV.
// Changing emplacements recreates these three scalars in the outer phase.
// Turret yaw is immediate because input preview already owns its filtering.
// First person is the authored eye, with zero tilt and a fresh chase next time.
// A zero TiltValue skips multiplication, preserving signed quaternion zeros.
// Its section rates are prepared once from the class, outside the frame.
// The same native clearance fan excludes every built turret collision piece.
impl Turret {
    pub fn new() -> Self {
        Self {
            fresh: true,
            place: None,
            reach: 1.0,
            fov: None,
            lens: super::lens::Lens::RELEASED,
        }
    }
    // TurretCamera.frame entry point across seat, frame, and aim state.
    #[allow(clippy::too_many_arguments)]
    pub fn frame<T: Math, C: Cast>(
        &mut self,
        cam: &mut Camera,
        dt: f64,
        seat: Seat,
        frame: M,
        up: V,
        forward: V,
        eye: V,
        first: bool,
        zoom: f64,
        world: &mut C,
    ) {
        // TurretCamera.updateFov retains a null initial lens: its first frame
        // takes the target exactly, unlike SoldierCamera's initial easing.
        let base = if first || zoom > 1.0 {
            seat.first
        } else {
            seat.third
        };
        let want = 2.0 * T::atan(T::tan(base / 2.0) / zoom.max(1.0));
        let fov = self
            .fov
            .map_or(want, |f| f + (want - f) * (1.0 - T::exp(-25.0 * dt)));
        self.fov = Some(fov);
        cam.fov = self.lens.vertical::<T>(fov, cam.aspect, cam.aspect, Group::Vehicle);
        cam.q = look_basis(scale(forward, -1.0), up);
        if first {
            cam.p = eye;
            (self.fresh, self.place) = (true, None);
            return;
        }
        if seat.tilt != 0.0 {
            cam.q = mul(cam.q, axis::<T>(V::new(1.0, 0.0, 0.0), -seat.tilt));
        }
        let pivot = transformed(seat.center, &frame);
        let target = add(rotate(seat.offset, cam.q), pivot);
        let origin = transformed(V::new(0.0, 1.5, 0.0), &frame);
        let snap = self.fresh || cam.p.distance_to(&target) > 80.0;
        let boom = sub(target, origin);
        let clear = clearance(world, origin, boom, cam.q, 0.08, false);
        if snap || clear < self.reach {
            self.reach = clear
        } else {
            self.reach += (clear - self.reach) * (1.0 - T::exp(-6.0 * dt));
        }
        let target = plus(origin, boom, self.reach);
        if snap {
            cam.p = target
        } else {
            let moved = self.place.map_or(V::default(), |last| sub(target, last));
            cam.p = ease_axes::<T>(cam.p, cam.q, target, moved, seat.rates, dt);
            let boom = sub(cam.p, origin);
            let clear = clearance(world, origin, boom, cam.q, 0.08, false);
            if clear < 1.0 {
                cam.p = plus(origin, boom, clear)
            }
        }
        self.place = Some(target);
        self.fresh = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wall across the way behind, at `z`.
    struct Behind(Option<f64>);
    impl Cast for Behind {
        fn cast(&mut self, from: V, way: V, far: f64, _: bool) -> Option<f64> {
            let along = (self.0? - from.z) / way.z;
            (way.z < 0.0 && along > 0.0 && along <= far).then_some(along)
        }
    }

    /// How far behind the craft its camera is, frame by frame, and how far it was ever past the wall.
    fn before_a_wall(hz: f64, speed: f64, turret: bool, wall: &dyn Fn(f64, f64) -> Option<f64>) -> (Vec<(f64, f64)>, f64) {
        let (mut chase, mut gun, mut cam) = (Vehicle::new(), Turret::new(), base_camera());
        let mut view = seat_spec([0.0, 3.0, -4.0], [0.0, 1.0, 14.0], 5.0);
        (view.rates, view.aim) = ([4.25; 6], 20.0);
        let mut craft = pilot_input(false, view);
        (craft.flying, craft.blend_duration) = (true, 0.25);
        let (mut path, mut past) = (Vec::new(), f64::NEG_INFINITY);
        for i in 0..=(hz * 3.0) as usize {
            let time = i as f64 / hz;
            craft.position = V::new(0.0, 0.0, speed * time);
            let at = wall(time, craft.position.z);
            if turret {
                let mut frame = M::default();
                frame.compose(&craft.position, &Q::default(), &V::new(1.0, 1.0, 1.0));
                gun.frame::<V8, _>(&mut cam, 1.0 / hz, view, frame, UP, V::new(0.0, 0.0, 1.0), craft.position, false, 1.0, &mut Behind(at));
            } else {
                chase.frame::<V8, _>(&craft, &mut cam, 1.0 / hz, &mut Behind(at));
            }
            craft.reset = false;
            path.push((time, craft.position.z - cam.p.z));
            if let Some(at) = at { past = past.max(at - cam.p.z); }
        }
        (path, past)
    }

    #[test]
    fn a_wall_behind_never_has_the_camera_in_it_and_pulls_it_in_alike_at_any_frame_rate() {
        for turret in [false, true] {
            // Left behind, backed into, and there for a second behind a craft that stands.
            for (name, speed, wall) in walls() {
                let (still, _) = before_a_wall(60.0, speed, turret, wall);
                for hz in [30.0, 60.0, 144.0] {
                    let (path, past) = before_a_wall(hz, speed, turret, wall);
                    let off = apart(&path, &still);
                    assert!(past < 0.0, "turret {turret}, {name} at {hz} Hz: {past} m into the wall");
                    assert!(off < 0.3, "turret {turret}, {name} at {hz} Hz: {off} m from where 60 Hz has it");
                }
            }
        }
    }

    #[test]
    fn a_target_too_slow_to_follow_leaves_no_trail() {
        for (rate, dt) in [(1e-300, 0.01), (1e-15, 0.01), (30.0, 1e-300), (30.0, 1e-18), (0.0, 0.01), (30.0, 0.0),
            (f64::NAN, 0.01), (30.0, f64::NAN), (-1.0, 0.01), (30.0, 1.0 / 60.0)] {
            assert_eq!(trail::<V8>(rate, dt), 0.0, "rate {rate}, frame {dt}");
        }
        for (rate, dt) in [(1e-9, 0.01), (30.0, 1e-9), (30.0, 10.0), (1e6, 0.01)] {
            assert!(trail::<V8>(rate, dt).abs() <= 1.0, "rate {rate}, frame {dt}");
        }
    }

    type Wall = (&'static str, f64, &'static dyn Fn(f64, f64) -> Option<f64>);
    fn walls() -> [Wall; 3] {
        [("leaving", 60.0, &|_, _| Some(-6.0)), ("backing", -4.0, &|_, _| Some(-26.0)),
         ("standing", 0.0, &|t, _| (1.0..2.0).contains(&t).then_some(-9.0))]
    }
    fn apart(path: &[(f64, f64)], other: &[(f64, f64)]) -> f64 {
        other.iter().step_by(2).map(|&(t, z)| {
            let i = path.partition_point(|p| p.0 < t - 1e-9).min(path.len() - 1).max(1);
            let (a, b) = (path[i - 1], path[i]);
            (a.1 + (b.1 - a.1) * ((t - a.0) / (b.0 - a.0)) - z).abs()
        }).fold(0.0, f64::max)
    }
    use crate::cameras::math::V8;
    use crate::cameras::{Content, Phase};

    struct OpenWorld;
    impl Cast for OpenWorld {
        fn cast(&mut self, _origin: V, _direction: V, _far: f64, _static_only: bool) -> Option<f64> {
            None
        }
    }

    fn base_camera() -> Camera {
        Camera {
            p: V::new(0.0, 0.0, 0.0),
            q: Q::new(0.0, 0.0, 0.0, 1.0),
            up: V::new(0.0, 1.0, 0.0),
            fov: 60.0,
            aspect: 16.0 / 9.0,
            near: 0.3,
            far: 20000.0,
        }
    }

    fn pilot_input(bike: bool, view: Seat) -> Input {
        let mut frame = M::default();
        frame.compose(&V::new(0.0, 0.0, 0.0), &Q::new(0.0, 0.0, 0.0, 1.0), &V::new(1.0, 1.0, 1.0));
        Input {
            id: 1.0,
            reset: true,
            flying: false,
            walking: false,
            seat: 0,
            eye_hull: true,
            first: false,
            frame,
            hull: frame,
            position: V::new(0.0, 0.0, 0.0),
            drawn: Q::new(0.0, 0.0, 0.0, 1.0),
            flight_frame: Q::new(0.0, 0.0, 0.0, 1.0),
            eye_node: None,
            direction: V::new(0.0, 0.0, 1.0),
            preview: None,
            velocity: V::new(0.0, 0.0, 0.0),
            center: V::new(0.0, 1.2, 0.0),
            size: V::new(4.0, 2.4, 6.0),
            bounds: [-2.0, 0.0, -3.0, 2.0, 2.4, 3.0],
            yaw: 0.0,
            tilt: 0.0,
            roll: 0.0,
            spin: 0.0,
            max_speed: 18.0,
            human: true,
            look_yaw: None,
            look_pitch: 0.0,
            boosting: false,
            age: 1.0,
            health: 1000.0,
            blend_duration: 0.0,
            bike,
            view,
        }
    }

    fn seat_spec(center: [f64; 3], offset: [f64; 3], tilt_deg: f64) -> Seat {
        Seat {
            eye: V::new(0.0, 2.0, 0.0),
            center: V::new(center[0], center[1], center[2]),
            offset: V::new(offset[0], offset[1], offset[2]),
            tilt: tilt_deg * DEG,
            first: 55.0 * DEG,
            third: 48.0 * DEG,
            rates: [30.0; 6],
            aim: 30.0,
        }
    }

    #[test]
    fn a_flyer_without_a_view_blend_cuts_in_both_directions() {
        let mut craft = pilot_input(false, seat_spec([0., 2., -4.], [0., 2., 6.], 5.));
        craft.flying = true;
        let (mut chase, mut cam) = (Vehicle::new(), base_camera());
        for first in [false, true, false, true] {
            craft.first = first;
            craft.position.z += 1.;
            chase.frame::<V8, _>(&craft, &mut cam, 1. / 144., &mut OpenWorld);
            let mut fresh = base_camera();
            Vehicle::new().frame::<V8, _>(&craft, &mut fresh, 1. / 144., &mut OpenWorld);
            assert_eq!(cam.p, fresh.p, "first={first}");
            assert_eq!(cam.q, fresh.q);
            assert_eq!(cam.fov, fresh.fov);
            craft.reset = false;
        }
    }

    #[test]
    fn a_cut_to_chase_stops_in_front_of_a_wall_on_the_first_frame() {
        let mut craft = pilot_input(false, seat_spec([0., 2., -4.], [0., 2., 6.], 5.));
        craft.flying = true;
        let (mut chase, mut cam) = (Vehicle::new(), base_camera());
        craft.first = true;
        chase.frame::<V8, _>(&craft, &mut cam, 1. / 144., &mut OpenWorld);
        craft.reset = false;
        craft.first = false;
        chase.frame::<V8, _>(&craft, &mut cam, 1. / 144., &mut Behind(Some(-6.)));
        assert!((-6.0..-4.0).contains(&cam.p.z), "{:?}", cam.p);
        craft.first = true;
        chase.frame::<V8, _>(&craft, &mut cam, 1. / 144., &mut Behind(Some(-6.)));
        assert_eq!(cam.p, craft.view.eye);
    }

    #[test]
    fn a_timed_cockpit_switch_keeps_the_2005_blend() {
        let mut craft = pilot_input(false, seat_spec([0., 2., -4.], [0., 2., 6.], 5.));
        craft.flying = true;
        craft.blend_duration = 0.25;
        let (mut chase, mut cam) = (Vehicle::new(), base_camera());
        chase.frame::<V8, _>(&craft, &mut cam, 1. / 60., &mut OpenWorld);
        let start = cam.p;
        craft.reset = false;
        craft.first = true;
        chase.frame::<V8, _>(&craft, &mut cam, 0.125, &mut OpenWorld);
        assert!(cam.p.distance_to(&mix(start, craft.view.eye, 0.5)) < 1e-9);
        // Changing craft mid-blend starts at the new pilot's eye.
        craft.id += 1.;
        craft.position.z = 20.;
        chase.frame::<V8, _>(&craft, &mut cam, 1. / 144., &mut OpenWorld);
        assert_eq!(cam.p, add(craft.position, craft.view.eye));
    }

    #[test]
    fn default_pilot_chase_keeps_2004_hover_and_bike_framing_unchanged() {
        let mut world = OpenWorld;
        let hover_view = seat_spec([0.0, 2.0, -5.0], [0.0, 0.5, 5.0], 5.0);
        let mut v_hover = Vehicle::new();
        assert!(!v_hover.authored_pilot_chase);
        let mut cam_hover = base_camera();
        v_hover.frame::<V8, _>(&pilot_input(false, hover_view), &mut cam_hover, 1.0 / 60.0, &mut world);
        // 2004 hover chase: 85 deg horizontal FOV at viewport aspect, back = max(8.0, 1.7 * 6.0) = 10.2, up = max(2.6, 1.1 * 2.4) = 2.64 + center.y 1.2.
        assert!((v_hover.fov - 85.0 * DEG).abs() < 1e-12);
        let expected_2004_vfov = 2.0 * ((85.0 * DEG * 0.5).tan() / (16.0 / 9.0)).atan() * (180.0 / PI);
        assert!((cam_hover.fov - expected_2004_vfov).abs() < 1e-9);
        assert!((cam_hover.p.y - (1.2 + 2.64)).abs() < 1e-12);
        assert!((cam_hover.p.z - -10.2).abs() < 1e-12);

        let bike_view = seat_spec([0.0, 2.5, -6.0], [0.0, 0.0, 0.0], 5.0);
        let mut v_bike = Vehicle::new();
        let mut cam_bike = base_camera();
        v_bike.frame::<V8, _>(&pilot_input(true, bike_view), &mut cam_bike, 1.0 / 60.0, &mut world);
        // 2004 bike chase: 82 deg horizontal FOV, back = max(7.0, 1.9 * 6.0) = 11.4, up = max(2.2, 1.6 * 2.4) = 3.84 + center.y 1.2.
        assert!((v_bike.fov - 82.0 * DEG).abs() < 1e-12);
        assert!((cam_bike.p.y - (1.2 + 3.84)).abs() < 1e-12);
        assert!((cam_bike.p.z - -11.4).abs() < 1e-12);
    }

    /// Where a craft at `speed` m/s, turning at `rate` rad/s, stands in the chase camera's picture on every frame
    /// of `times`, once the camera has settled behind it.
    fn craft_in_view(speed: f64, rate: f64, times: impl Iterator<Item = f64>) -> Vec<V> {
        let (mut chase, mut cam) = (Vehicle::new(), base_camera());
        let mut view = seat_spec([0.0, 3.0, -4.0], [0.0, 1.0, 14.0], 5.0);
        (view.rates, view.aim) = ([4.25; 6], 20.0);
        let mut craft = pilot_input(false, view);
        (craft.flying, craft.blend_duration) = (true, 0.25);
        let (mut time, mut seen) = (0.0, Vec::new());
        for dt in times {
            time += dt;
            let yaw = rate * time;
            craft.position = if rate == 0.0 { V::new(0.0, 0.0, speed * time) } else {
                V::new((1.0 - yaw.cos()) * speed / rate, 0.0, yaw.sin() * speed / rate)
            };
            craft.flight_frame = axis::<V8>(UP, yaw);
            craft.drawn = craft.flight_frame;
            chase.frame::<V8, _>(&craft, &mut cam, dt, &mut OpenWorld);
            craft.reset = false;
            if time > 4.0 { seen.push(rotate(sub(craft.position, cam.p), inv(cam.q))); }
        }
        seen
    }

    #[test]
    fn a_craft_stays_where_it_is_in_the_picture_at_any_frame_time() {
        for (speed, rate) in [(120.0, 0.0), (120.0, 1.2), (72.0, -1.6)] {
            let rest = craft_in_view(speed, rate, (0..300).map(|_| 1.0 / 60.0)).pop().unwrap();
            for hz in [30.0, 75.0, 120.0, 144.0, 165.0, 240.0] {
                // A steady display, then one whose frames come 40% early and late.
                for uneven in [0.0, 0.4] {
                    let times = (0..(hz * 5.0) as usize).map(|i| (1.0 + uneven * f64::from([1, -1, 0, 1, -1, -1, 1, 0][i % 8])) / hz);
                    let off = craft_in_view(speed, rate, times).iter().map(|at| at.distance_to(&rest)).fold(0.0, f64::max);
                    assert!(off < 0.03, "{speed} m/s, {rate} rad/s at {hz} Hz, uneven {uneven}: {off} m");
                }
            }
        }
    }

    #[test]
    fn authored_pilot_chase_uses_class_track_center_offset_and_tilt_for_hover_tread_and_speeder() {
        let mut world = OpenWorld;
        // Hover fighter tank: TrackCenter 0 2 -5, TrackOffset 0 0.5 5, TiltValue 5 deg.
        let mut v = Vehicle::new();
        v.authored_pilot_chase = true;
        let mut cam = base_camera();
        let hover = seat_spec([0.0, 2.0, -5.0], [0.0, 0.5, 5.0], 5.0);
        v.frame::<V8, _>(&pilot_input(false, hover), &mut cam, 1.0 / 60.0, &mut world);
        let t5 = 5.0 * DEG;
        assert!((v.fov - 48.0 * DEG).abs() < 1e-12);
        // 2005 widescreen Hor+: 48 deg horizontal at 4:3 keeps 36.93 deg vertical at 16:9.
        let expected_hor_plus_vfov = 2.0 * ((48.0 * DEG * 0.5).tan() * 0.75).atan() * (180.0 / PI);
        assert!((cam.fov - expected_hor_plus_vfov).abs() < 1e-9, "got vfov={}", cam.fov);
        assert!((cam.p.x).abs() < 1e-9);
        assert!((cam.p.y - (2.0 + 0.5 * t5.cos() + 5.0 * t5.sin())).abs() < 1e-9);
        assert!((cam.p.z - (-5.0 + 0.5 * t5.sin() - 5.0 * t5.cos())).abs() < 1e-9);
        // Forward view vector (-Z in camera space) points forward (+Z) and down by 5 deg.
        let fwd = rotate(V::new(0.0, 0.0, -1.0), cam.q);
        assert!((fwd.y - -t5.sin()).abs() < 1e-9);
        assert!((fwd.z - t5.cos()).abs() < 1e-9);

        // Downhill slope (12 deg nose-down hull, zero roll): TrackCenter rides with the pitched hull so
        // the camera lifts over the rear gun shield while staying upright with no side roll.
        let slope = 12.0 * DEG;
        let mut sloped = pilot_input(false, hover);
        let hull_q = axis::<V8>(V::new(1.0, 0.0, 0.0), slope);
        sloped.hull.compose(&V::new(0.0, 0.0, 0.0), &hull_q, &V::new(1.0, 1.0, 1.0));
        v.frame::<V8, _>(&sloped, &mut cam, 1.0 / 60.0, &mut world);
        let piv_y = 2.0 * slope.cos() + 5.0 * slope.sin();
        let piv_z = 2.0 * slope.sin() - 5.0 * slope.cos();
        assert!((cam.p.y - (piv_y + 0.5 * t5.cos() + 5.0 * t5.sin())).abs() < 1e-9);
        assert!((cam.p.z - (piv_z + 0.5 * t5.sin() - 5.0 * t5.cos())).abs() < 1e-9);
        assert!(cam.p.y > 3.9, "sloped hover camera should lift cleanly above gun shield: y={}", cam.p.y);
        let right = rotate(V::new(1.0, 0.0, 0.0), cam.q);
        assert!(right.y.abs() < 1e-9, "pure pitch slope has zero horizon roll");

        // Side slope (10 deg hull roll): camera horizon tilts with the hull's up vector.
        let roll = 10.0 * DEG;
        let mut banked = pilot_input(false, hover);
        let bank_q = axis::<V8>(V::new(0.0, 0.0, 1.0), roll);
        banked.hull.compose(&V::new(0.0, 0.0, 0.0), &bank_q, &V::new(1.0, 1.0, 1.0));
        v.frame::<V8, _>(&banked, &mut cam, 1.0 / 60.0, &mut world);
        let banked_up = rotate(UP, cam.q);
        assert!((banked_up.x - -roll.sin() * t5.cos()).abs() < 1e-6, "camera up tilts with hull roll: {:?}", banked_up);

        // Walker pilot on a slope: TrackCenter and camera up also follow the sloped hull.
        let walker_spec = seat_spec([0.0, 10.0, -3.0], [0.0, 0.0, 5.0], 6.0);
        let mut walker = pilot_input(false, walker_spec);
        walker.walking = true;
        walker.hull.compose(&V::new(0.0, 0.0, 0.0), &bank_q, &V::new(1.0, 1.0, 1.0));
        v.frame::<V8, _>(&walker, &mut cam, 1.0 / 60.0, &mut world);
        let walker_up = rotate(UP, cam.q);
        assert!((walker_up.x - -roll.sin() * (6.0 * DEG).cos()).abs() < 1e-6, "walker camera up tilts with hull roll: {:?}", walker_up);
        assert!((cam.p.x - (-10.0 * roll.sin() - 5.0 * (6.0 * DEG).sin() * roll.sin())).abs() < 1e-6);

        // Tread snail tank: TrackCenter 0 -12 1, TrackOffset 0 16.5 14, TiltValue 6 deg.
        let snail = seat_spec([0.0, -12.0, 1.0], [0.0, 16.5, 14.0], 6.0);
        v.frame::<V8, _>(&pilot_input(false, snail), &mut cam, 1.0 / 60.0, &mut world);
        let t6 = 6.0 * DEG;
        assert!((cam.p.y - (-12.0 + 16.5 * t6.cos() + 14.0 * t6.sin())).abs() < 1e-9);
        assert!((cam.p.z - (1.0 + 16.5 * t6.sin() - 14.0 * t6.cos())).abs() < 1e-9);
        assert!(cam.p.y > 5.5 && cam.p.y < 6.2, "snail tank camera should sit just above the tread: y={}", cam.p.y);

        // Speeder bike: TrackCenter 0 2.5 -6, TrackOffset 0 0 0, TiltValue 5 deg.
        let bike = seat_spec([0.0, 2.5, -6.0], [0.0, 0.0, 0.0], 5.0);
        v.frame::<V8, _>(&pilot_input(true, bike), &mut cam, 1.0 / 60.0, &mut world);
        assert!((cam.p.y - 2.5).abs() < 1e-9);
        assert!((cam.p.z - -6.0).abs() < 1e-9);

        // Phase::reset_cameras preserves the 2005 authored pilot chase setting.
        let mut phase = Phase::new(Content::default());
        phase.set_authored_pilot_chase(true);
        phase.reset_cameras();
        assert!(phase.vehicle.authored_pilot_chase);

        // Unmanned/enclosed cockpit with EyePointOffset behind the chassis bounds (e.g. hailfire)
        // must still hide the exterior hull in first person; an open saddle with a visible rider
        // above the bounds keeps the exterior hull visible.
        let mut hailfire_spec = seat_spec([0.0, 6.25, -7.0], [0.0, -1.0, 6.0], 10.0);
        hailfire_spec.eye = V::new(0.0, 3.0, -5.0);
        let mut hailfire_fp = pilot_input(false, hailfire_spec);
        hailfire_fp.first = true;
        hailfire_fp.eye_node = None;
        v.frame::<V8, _>(&hailfire_fp, &mut cam, 1.0 / 60.0, &mut world);
        assert!(v.enclosed, "enclosed/unmanned cockpit hides hull even when eye is behind bounds");

        let mut open_saddle = pilot_input(true, bike);
        open_saddle.first = true;
        open_saddle.eye_node = Some(V::new(0.0, 2.5, 0.0));
        v.frame::<V8, _>(&open_saddle, &mut cam, 1.0 / 60.0, &mut world);
        assert!(!v.enclosed, "open saddle rider above hull bounds keeps exterior hull visible");
    }
}
