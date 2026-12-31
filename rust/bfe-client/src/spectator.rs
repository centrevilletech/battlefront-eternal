//! A spectator samples the same published lives as the drawn battle. Only
//! presentation owns the target, held camera keys and position of the eye.
use crate::{
    online::{receiver::Receiver, replay::Replay, replicas::Replicas},
    scene::MapCamera,
};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use three::{Matrix4, Vector3};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Target {
    kind: u32,
    id: u32,
    life: u32,
}
const FIGHTER: u32 = 256;

fn targets(receiver: &Receiver) -> impl Iterator<Item = Target> + '_ {
    let bodies = receiver.active().filter_map(|row| {
        let kind = row[r::KIND] as u32;
        let id = row[r::ID] as u32;
        if !matches!(kind, k::SOLDIER | k::DROIDEKA | k::VEHICLE)
            || row[r::HEALTH] <= 0. || row[r::DEAD] != 0.
            || kind == k::SOLDIER && (matches!(row[r::STATE] as u32, 7 | 8)
                || row[r::SEAT_PRESENT] != 0. || receiver.is_space_seated(id))
        {
            return None;
        }
        Some(Target { kind, id, life: row[r::GENERATION] as u32 })
    });
    let fighters = receiver.space.as_ref().and_then(|h| h.sample(receiver.clock.shown))
        .into_iter().flat_map(|(frame, _)| &frame.hulls).filter(|h| h.health > 0.)
        .map(|h| Target { kind: FIGHTER, id: h.id as u32, life: h.generation });
    bodies.chain(fighters)
}

// A total order makes cycling independent of packet order. A target removed
// between frames advances in the same direction, including across wrap.
fn select(candidates: impl Iterator<Item = Target>, current: Option<Target>, direction: i8) -> Option<Target> {
    use std::cmp::Reverse;
    if direction < 0 {
        candidates.min_by_key(|t| (current.is_some_and(|c| *t >= c), Reverse(*t)))
    } else {
        candidates.min_by_key(|t| (current.is_some_and(|c| *t < c || (direction > 0 && *t == c)), *t))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Chase, Free, Map, Paused }

pub(crate) struct Spectator {
    mode: Mode,
    target: Option<Target>,
    cycle: i8,
    eye: [f64; 3],
    yaw: f64,
    pitch: f64,
    held: [bool; 7],
}

impl Spectator {
    pub fn new(start: [f64; 3]) -> Self {
        Self { mode: Mode::Chase, target: None, cycle: 0, eye: start,
            yaw: 0., pitch: -0.23, held: [false; 7] }
    }

    /// The pause menu borrows only the flying controls. Start at the drawn eye,
    /// looking along the negative third row of the world-to-view matrix.
    pub fn paused(camera: &MapCamera) -> Self {
        let view = &camera.snapshot().values[16..32];
        Self {
            mode: Mode::Paused,
            yaw: view[2].atan2(view[10]),
            pitch: (-view[6]).clamp(-1., 1.).asin(),
            ..Self::new(camera.position)
        }
    }

    /// The Space craft the chase camera follows: its slot and life.
    pub fn craft(&self) -> Option<(usize, u32)> {
        self.target.filter(|t| self.mode == Mode::Chase && t.kind == FIGHTER).map(|t| (t.id as usize, t.life))
    }

    pub fn paused_camera(&self) -> bool { self.mode == Mode::Paused }

    pub fn label(&self) -> &'static str {
        match self.mode {
            Mode::Chase if self.target.is_none() => "No living targets",
            Mode::Chase => "Chase camera",
            Mode::Map => "Battlefield map",
            Mode::Free => "Free camera",
            Mode::Paused => "Free camera (paused)",
        }
    }

    pub fn map(&self) -> bool { self.mode == Mode::Map }
    pub fn release(&mut self) { self.held.fill(false); }

    const MOVEMENT: [&'static str; 7] = ["KeyW", "KeyS", "KeyA", "KeyD", "Space", "KeyC", "ShiftLeft"];

    pub(crate) fn owns_key(code: &str) -> bool {
        Self::MOVEMENT.contains(&code) || matches!(code, "KeyF" | "KeyM" | "ArrowLeft" | "ArrowRight")
    }

    pub fn key(&mut self, code: &str, down: bool, repeat: bool) {
        if let Some(i) = Self::MOVEMENT.iter().position(|key| *key == code) {
            self.held[i] = down;
        }
        if down && !repeat && !self.paused_camera() {
            match code {
                "KeyF" => self.mode = if self.mode == Mode::Free { Mode::Chase } else { Mode::Free },
                "KeyM" => self.mode = if self.mode == Mode::Map { Mode::Chase } else { Mode::Map },
                "ArrowLeft" | "ArrowRight" => {
                    self.cycle = if code == "ArrowRight" { 1 } else { -1 };
                    self.mode = Mode::Chase;
                }
                _ => {}
            }
        }
    }

    pub fn motion(&mut self, dx: f64, dy: f64) {
        if matches!(self.mode, Mode::Free | Mode::Paused) && dx.is_finite() && dy.is_finite() {
            self.yaw = (self.yaw - dx * 0.002).rem_euclid(std::f64::consts::TAU);
            self.pitch = (self.pitch - dy * 0.002).clamp(-1.54, 1.54);
        }
    }

    fn fly(&mut self, dt: f64) {
        let axis = |a: usize, b: usize| i8::from(self.held[a]) as f64 - i8::from(self.held[b]) as f64;
        let (forward, right, up) = (axis(0, 1), axis(3, 2), axis(4, 5));
        let norm = (forward * forward + right * right + up * up).sqrt().max(1.);
        let step = dt.clamp(0., 0.15) * if self.held[6] { 90. } else { 18. } / norm;
        let (sin, cos) = self.yaw.sin_cos();
        self.eye[0] += step * (cos * right - sin * forward);
        self.eye[1] += step * up;
        self.eye[2] += step * (-sin * right - cos * forward);
    }

    pub(crate) fn place_paused(&mut self, camera: &mut MapCamera, dt: f64) {
        debug_assert!(self.paused_camera());
        camera.drop_lift();
        self.fly(dt);
        self.place(camera);
    }

    pub fn present(&mut self, receiver: &Receiver, replicas: &Replicas, replay: &Replay, camera: &mut MapCamera, dt: f64) {
        if self.paused_camera() {
            return; // Already placed for this frame's headset and visibility checks.
        }
        if self.mode == Mode::Free {
            self.fly(dt);
        } else {
            self.target = select(targets(receiver), self.target, std::mem::take(&mut self.cycle));
            if let Some((focus, yaw, range)) = self.target.and_then(|t| t.pose(receiver, replicas)) {
                self.yaw = yaw;
                self.pitch = -0.24;
                let (sin, cos) = self.yaw.sin_cos();
                let direction = [sin * self.pitch.cos(), -self.pitch.sin(), cos * self.pitch.cos()];
                let ray = bfe_sim::collision::Ray { ox: focus[0], oy: focus[1], oz: focus[2],
                    dx: direction[0], dy: direction[1], dz: direction[2] };
                let ignore = self.target.filter(|t| t.kind == k::VEHICLE)
                    .and_then(|t| replay.fleet.bodies.hull((t.id, t.life)))
                    .map_or(-1, |(body, _)| body as i32);
                let distance = replay.collision.borrow_mut().ray_hit(replay.world, ray, range, ignore)
                    .map_or(range, |(_, hit)| (hit.distance - 0.2).clamp(0.2, range));
                self.eye = std::array::from_fn(|i| focus[i] + distance * direction[i]);
            }
        }
        self.place(camera);
    }

    fn place(&self, camera: &mut MapCamera) {
        let eye = Vector3::new(self.eye[0], self.eye[1], self.eye[2]);
        let at = Vector3::new(eye.x - self.yaw.sin() * self.pitch.cos(),
            eye.y + self.pitch.sin(), eye.z - self.yaw.cos() * self.pitch.cos());
        let mut matrix = Matrix4::default();
        matrix.look_at(&eye, &at, &Vector3::new(0., 1., 0.));
        matrix.set_position_v3(&eye).invert();
        camera.place_observer(self.eye, &matrix);
    }
}

impl Target {
    fn pose(self, receiver: &Receiver, replicas: &Replicas) -> Option<([f64; 3], f64, f64)> {
        let key = (self.id, self.life);
        if self.kind == FIGHTER {
            let (frame, alpha) = receiver.space.as_ref()?.sample(receiver.clock.shown)?;
            let hull = frame.hulls.iter().find(|h| h.id == self.id as usize && h.generation == self.life)?;
            let m = hull.previous.matrix(&hull.current, alpha).elements;
            return Some(([m[12], m[13] + 2., m[14]], m[8].atan2(m[10]), 18.));
        }
        if self.kind == k::VEHICLE {
            let m = replicas.hulls.drawn(key)?.elements;
            return Some((replicas.hulls.aim_point(key)?, m[8].atan2(m[10]), 12.));
        }
        let row = receiver.record(self.kind, self.id.into(), self.life.into())?;
        let p = replicas.drawn_feet(self.id, self.life)
            .unwrap_or_else(|| std::array::from_fn(|i| row[r::POSITION + i]));
        Some(([p[0], p[1] + 1.45, p[2]], row[r::YAW] + std::f64::consts::PI, 4.5))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_followed_craft_is_the_spectators_craft() {
        let mut camera = Spectator::new([0.; 3]);
        assert_eq!(camera.craft(), None);
        camera.target = Some(Target { kind: FIGHTER, id: 4, life: 9 });
        assert_eq!(camera.craft(), Some((4, 9)));
        camera.key("KeyF", true, false);
        assert_eq!(camera.craft(), None, "the free camera belongs to no craft");
        camera.key("KeyF", true, false);
        camera.target = Some(Target { kind: k::SOLDIER, id: 4, life: 9 });
        assert_eq!(camera.craft(), None);
    }

    #[test]
    fn cycling_tracks_lives_through_loss_and_wrap_in_either_direction() {
        let unit = Target { kind: k::SOLDIER, id: 14, life: 2 };
        let next_life = Target { life: 3, ..unit };
        let hull = Target { kind: k::VEHICLE, ..unit };
        for items in [[unit, hull], [hull, unit]] {
            let pick = |current, direction| select(items.into_iter(), current, direction);
            assert_eq!(pick(None, 0), Some(unit));
            assert_eq!(pick(Some(unit), 0), Some(unit));
            assert_eq!(pick(Some(unit), 1), Some(hull));
            assert_eq!(pick(Some(hull), 1), Some(unit));
            assert_eq!(pick(Some(unit), -1), Some(hull));
            assert_eq!(pick(Some(next_life), 0), Some(hull));
        }
        assert_eq!(select([].into_iter(), Some(unit), 1), None);
    }

    #[test]
    fn paused_free_camera_starts_at_the_drawn_view_and_never_changes_the_player_camera() {
        let mut player = MapCamera::new([7., 2., 1.], [1280, 720]).unwrap();
        player.first_person = true;
        let mut drawn = Spectator::new(player.position);
        drawn.yaw = 1.2;
        drawn.pitch = -0.4;
        drawn.place(&mut player);
        let before = *player.snapshot();
        let mut camera = Spectator::paused(&player);
        assert_eq!(camera.eye, player.position);
        assert!((camera.yaw - drawn.yaw).abs() < 1e-10);
        assert!((camera.pitch - drawn.pitch).abs() < 1e-10);
        for code in ["KeyF", "KeyM", "ArrowRight", "ArrowLeft", "F6"] {
            camera.key(code, true, false);
            assert!(camera.paused_camera());
        }
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            camera.key("KeyW", true, false);
            camera.key("Space", true, false);
            for _ in 0..60 {
                camera.motion(2., 1.);
                let mut detached = player.clone();
                camera.place_paused(&mut detached, 1. / 60.);
                assert!(detached.position[1] > player.position[1]);
            }
        });
        assert_eq!(allocations, 0);
        assert_eq!(player.snapshot().values, before.values);
        assert!(player.first_person);
        let mut next = Spectator::paused(&player);
        next.fly(0.1);
        assert_eq!(next.eye, player.position);
        assert!(!Spectator::new(player.position).paused_camera());
    }

    #[test]
    fn free_camera_moves_out_of_the_first_person_body_before_it_draws_whole() {
        use crate::characters::near;

        let mut player = MapCamera::new([0., 1.8, 0.], [1280, 720]).unwrap();
        player.first_person = true;
        let mut camera = Spectator::paused(&player);
        let mut detached = player.clone();
        let fade = |camera: &MapCamera| {
            let frame = &camera.snapshot().values;
            let (forward, near) = near::view(frame, frame[16..32].try_into().unwrap());
            near::fade(near::torso([0.; 3], 0), camera.position, forward, near)
        };
        camera.place_paused(&mut detached, 0.);
        assert_eq!(fade(&detached), 1.);
        camera.key("KeyS", true, false);
        camera.place_paused(&mut detached, 0.05);
        let halfway = fade(&detached);
        assert!(halfway > 0. && halfway < 1.);
        camera.place_paused(&mut detached, 0.05);
        assert_eq!(fade(&detached), 0.);
    }

    #[test]
    fn free_camera_input_stops_on_release_and_keeps_its_height() {
        let mut camera = Spectator::new([3., 9., -7.]);
        camera.key("KeyF", true, false);
        camera.key("Space", true, false);
        camera.fly(0.1);
        assert_eq!(camera.eye, [3., 10.8, -7.]);
        camera.release();
        camera.fly(0.1);
        assert_eq!(camera.eye, [3., 10.8, -7.]);
        camera.motion(20., 180.);
        camera.key("KeyW", true, false);
        camera.fly(0.1);
        assert_eq!(camera.eye[1], 10.8);
        camera.key("KeyM", true, false);
        assert!(camera.map());
        camera.key("ArrowLeft", true, false);
        assert_eq!(camera.label(), "No living targets");
    }
}
