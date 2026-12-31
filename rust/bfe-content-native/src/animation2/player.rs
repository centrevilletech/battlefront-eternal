//! Sample the poses bracketing the display clock, independently of packet and draw rates.
use super::{
    state::{Action, AimType, Air, Direction, Row, Sample, State, TumblePhase},
    Class, Local, Mask,
};
use three::{Matrix4, Quaternion, Vector3};

// The playout clock allows ten ticks of delay. Sixteen consecutive publications
// cover that delay and both endpoints, including a three-tick server interval.
const HISTORY: usize = 16;
/// Maximum torso aim pitch, matching the authored 0.7 * pi/2 vertical limit.
const MAX_AIM_PITCH: f64 = 0.7 * std::f64::consts::FRAC_PI_2;
/// How far the hips turn from the aim toward travel before thighs take the remainder (72 degrees).
const MAX_TRAVEL_TURN: f64 = 0.8 * std::f64::consts::FRAC_PI_2;
/// How far the head looks back to the aim from a chest that goes along with the hips (36 degrees).
const MAX_LOOK_BACK: f64 = 0.4 * std::f64::consts::FRAC_PI_2;
/// How long after its jump clip starts the 2005 game draws a soldier leaving the ground (seconds): its animator starts
/// the clip as soon as an update has entered the jump, the take-off moves him only in the next update (0.05 s), and
/// the drawn time sits 0 to 1/3 of the way into an update at 60 frames a second, so 0.033 to 0.05 s; the middle.
const TAKE_OFF_LAG: f64 = 0.042;

/// A jump from the ground, drawn as the game draws it: the clip's opening crouch on the ground, the body rising after.
#[derive(Clone, Copy, Debug)]
struct TakeOff {
    /// The jump's opening published tick (its clip's time 0) and the height of the ground it left.
    tick: u32,
    ground: f64,
    /// The vertical speed it launched at.
    launch: f64,
}

/// All character leases share storage allocated at admission.
pub struct Arena {
    stride: usize,
    history: Vec<Local>,
    next: Vec<Local>,
    transition: Vec<Local>,
    model_space: Vec<Matrix4>,
    world: Vec<Matrix4>,
    palette: Vec<f32>,
}
pub struct Pose<'a> {
    history: &'a mut [Local],
    next: &'a mut [Local],
    transition: &'a mut [Local],
    pub model_space: &'a mut [Matrix4],
    pub world: &'a mut [Matrix4],
    pub palette: &'a mut [f32],
}
impl Arena {
    pub fn new(slots: usize, joints: usize) -> Result<Self, String> {
        super::check_joints(joints)?;
        let n = slots
            .checked_mul(joints)
            .ok_or("character pose capacity overflow")?;
        let palette = n
            .checked_mul(16)
            .ok_or("character palette capacity overflow")?;
        Ok(Self {
            stride: joints,
            history: vec![
                Local::default();
                n.checked_mul(HISTORY)
                    .ok_or("pose history capacity overflow")?
            ],
            next: vec![Local::default(); n],
            transition: vec![Local::default(); n],
            model_space: vec![Matrix4::default(); n],
            world: vec![Matrix4::default(); n],
            palette: vec![0.; palette],
        })
    }
    pub fn slot(&mut self, slot: usize, joints: usize) -> Pose<'_> {
        assert!(joints <= self.stride);
        let offset = slot * self.stride;
        let r = offset..offset + joints;
        Pose {
            history: &mut self.history[offset * HISTORY..offset * HISTORY + joints * HISTORY],
            next: &mut self.next[r.clone()],
            transition: &mut self.transition[r.clone()],
            model_space: &mut self.model_space[r.clone()],
            world: &mut self.world[r],
            palette: &mut self.palette[offset * 16..(offset + joints) * 16],
        }
    }
}
#[derive(Clone, Copy, Default)]
struct ClipSample {
    clip: Option<usize>,
    action: Option<usize>,
    time: f64,
    rate: f64,
    blend: f64,
    blend_progress: f64,
    repeats: bool,
    upper_held: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ClipFrame<'a> {
    pub name: &'a str,
    pub action: &'a str,
    pub crc: u32,
    pub time: f64,
    pub duration: f64,
    pub rate: f64,
    pub blend: f64,
    pub blend_progress: f64,
    pub shown: f64,
}

struct Step {
    side: Direction,
    elapsed: f64,
    rate: f64,
}

#[derive(Default)]
struct Feet {
    step: Option<Step>,
    crouched_since: Option<u32>,
    /// An action playing on the legs too brings them round to the aim.
    gathering: bool,
}

impl Feet {
    /// How far the feet lie off the aim, the step that brings them back and
    /// whether it is due. A quicker turn than the steps can follow drags them
    /// along, or the thighs would wind round under the hips.
    fn turned(offset: f64) -> (f64, Direction, bool) {
        let yaw = super::state::wrapped(offset).clamp(-MAX_TRAVEL_TURN, MAX_TRAVEL_TURN);
        let side = if yaw > 0. { Direction::Right } else { Direction::Left };
        let turning = yaw > 0.25 * std::f64::consts::FRAC_PI_2
            || yaw < -0.45 * std::f64::consts::FRAC_PI_2;
        (yaw, side, turning)
    }

    /// A shot or reload fired from a stand plays on the legs as well, so no step
    /// can. They stay where they are until the aim passes the limit, then come
    /// round under the action.
    fn hold(&mut self, c: &Class, s: &State, offset: f64, dt: f64) -> Option<f64> {
        self.step = None;
        self.crouched_since = None;
        let (yaw, side, turning) = Self::turned(offset);
        c.tables.step(&c.animation, s, side)?;
        if !self.gathering && !turning {
            return Some(yaw);
        }
        let yaw = yaw * (1. - (7.5 * dt).clamp(0., 1.));
        self.gathering = yaw.abs() > 0.01;
        Some(yaw)
    }

    /// At rest aim turns over planted feet. Once the limit is passed the foot
    /// shuffle turns them a little past that aim, even if aim changes again.
    fn plant(&mut self, c: &Class, s: &State, sample: &mut Sample, offset: f64, dt: f64) -> Option<f64> {
        self.gathering = false;
        let (mut yaw, side, turning) = Self::turned(offset);
        let step = c.tables.step(&c.animation, s, self.step.as_ref().map_or(side, |t| t.side));
        if let Some((row, duration)) = step {
            if let Some(t) = &mut self.step {
                let left = duration - t.elapsed;
                if left > 0. {
                    yaw += t.rate * if dt < left { dt } else { left };
                }
                t.elapsed += dt;
                if t.elapsed + 1e-9 >= duration {
                    self.step = None;
                }
            } else if turning {
                let rate = (-yaw - yaw.signum() * 0.2) / duration;
                self.step = Some(Step { side, elapsed: 0., rate });
            }
            if let Some(t) = &self.step {
                sample.motion = row;
                sample.motion_time = t.elapsed;
                self.crouched_since = None;
                return Some(yaw);
            }
        } else {
            self.step = None;
        }
        if s.crouch {
            let start = *self.crouched_since.get_or_insert(s.tick);
            if s.tick - start > 60 {
                if let Some(row) = c.tables.kneel(s) {
                    sample.motion = row;
                    sample.motion_time = f64::from(s.tick - start - 60) / 60.;
                }
            }
        } else {
            self.crouched_since = None;
        }
        step.map(|_| yaw)
    }
}

#[derive(Default)]
pub struct Player {
    newest: usize,
    count: usize,
    states: [State; HISTORY],
    clips: [ClipSample; HISTORY],
    placed: Option<(f64, Matrix4, Matrix4)>,
    key: Option<(usize, Row, Option<Row>)>,
    changed: u32,
    blend: f64,
    upper_transition: bool,
    upper_blend_lag: bool,
    upper_action: bool,
    last_action_time: f64,
    was_tumble_spin: bool,
    last_untumbled_root: Quaternion,
    phase: f64,
    backward: bool,
    striding: bool,
    feet: Feet,
    jump_dir: Option<Option<Direction>>,
    jump_count: u32,
    jump_started_tick: u32,
    jump_last_vy: f64,
    take_off: Option<TakeOff>,
    steering: [f64; HISTORY],
    body_turn: [f64; HISTORY],
    /// How much of the hips' turn the chest goes along with: none for a gun or a swing, all for a saber's gait.
    follow: [f64; HISTORY],
    /// How much wider than usual the sphere around him must be (metres).
    reach: [f64; HISTORY],
    aim_weights: [[f64; 2]; HISTORY],
    aim_from: [f64; 2],
    pub trail: bool,
    fallback: Option<Direction>,
    /// Number of lives this player presented using the generic fall.
    pub fallback_deaths: usize,
}
impl Player {
    pub fn reset(&mut self) {
        self.count = 0;
        self.key = None;
        self.placed = None;
        self.upper_blend_lag = false;
        self.last_action_time = 0.;
        self.was_tumble_spin = false;
        self.last_untumbled_root = Quaternion::default();
        self.phase = 0.;
        self.backward = false;
        self.striding = false;
        self.feet = Feet::default();
        self.jump_dir = None;
        self.jump_count = 0;
        self.jump_started_tick = 0;
        self.jump_last_vy = 0.;
        self.take_off = None;
        self.aim_from = [0.; 2];
        self.reach = [0.; HISTORY];
        self.trail = false;
        self.fallback = None;
    }
    pub fn publish(&mut self, c: &Class, mut s: State, pose: &mut Pose) -> bool {
        // A corpse snapshot need not repeat the lethal hit. Keep its bearing
        // for this death, including a placement cut, until a new life begins.
        if self.count != 0 && s.action == Action::Death && s.impact.is_none() {
            let old = self.states[self.newest];
            if old.action == Action::Death {
                s.impact = old.impact;
            }
        }
        let cut = self.count != 0 && {
            let old = self.states[self.newest];
            s.tick >= old.tick
                && ((s.discontinuity && s.position != old.position)
                    || old.seat != s.seat
                    || (old.action == Action::Death && s.action != Action::Death))
        };
        let continuing_fall = self.fallback;
        if cut {
            self.reset();
            if s.action == Action::Death {
                self.fallback = continuing_fall;
            }
        }
        let previous = (self.count != 0).then(|| self.states[self.newest].tick);
        if previous.is_some_and(|t| s.tick <= t) {
            return false;
        }
        self.placed = None;
        let advance = previous.map_or(0., |t| f64::from(s.tick - t) / 60.);
        let mut jump_restarted = false;
        let jump_elapsed = if s.air == super::state::Air::Jump && s.roll.is_none() {
            let speed_sq = s.velocity[0] * s.velocity[0] + s.velocity[2] * s.velocity[2];
            // Leaving the ground, the game picks the clip from his speed along and across the body (at least
            // 2 m/s); a Force double jump picks it again from the keys, which set his speed (at least a quarter
            // of a full key). Equal parts, as two keys give, take the side flip.
            let pick_dir = || {
                (c.tables.directional_jumps() && speed_sq >= 4.0).then(|| {
                    let (along, across) = Direction::body_parts(s.velocity, s.yaw);
                    Direction::for_jump(along, across)
                })
            };
            let pick_double = || {
                let (forward, right) = c.tables.double_jump_keys(s.velocity, s.yaw);
                (c.tables.directional_jumps() && forward * forward + right * right >= 0.0625)
                    .then(|| Direction::for_jump(forward, right))
            };
            if self.jump_dir.is_none() {
                self.jump_dir = Some(pick_dir());
                self.jump_count = s.jump_count;
                // A new jump after a prior publication has already elapsed by one step.
                self.jump_started_tick = previous.map_or(s.tick, |t| t.max(s.tick.saturating_sub(1)));
                // Leaving the ground (not a jump begun in the air): its crouch is drawn on that ground.
                self.take_off = previous
                    .map(|_| self.states[self.newest])
                    .filter(|old| matches!(old.air, Air::Ground | Air::Land) && s.velocity[1] > 0.)
                    .map(|old| TakeOff { tick: s.tick, ground: old.position[1], launch: s.velocity[1] });
            } else {
                let restarted_jump = (s.jump_count != self.jump_count)
                    || (s.jump_count == 0 && s.velocity[1] - self.jump_last_vy > 4.0);
                if restarted_jump {
                    let elapsed = f64::from(s.tick.saturating_sub(self.jump_started_tick)) / 60.;
                    let next_dir = pick_double();
                    let old_dir = self.jump_dir.flatten();
                    if next_dir != old_dir
                        || elapsed >= 0.5
                        || matches!(next_dir, None | Some(Direction::Forward))
                    {
                        self.jump_dir = Some(next_dir);
                        self.jump_started_tick =
                            previous.map_or(s.tick, |t| t.max(s.tick.saturating_sub(1)));
                        jump_restarted = true;
                    }
                    // A second jump starts in the air: nothing holds the body there.
                    self.take_off = None;
                    self.jump_count = s.jump_count;
                }
            }
            self.jump_last_vy = s.velocity[1];
            Some(f64::from(s.tick.saturating_sub(self.jump_started_tick)) / 60.)
        } else {
            self.jump_dir = None;
            self.jump_count = s.jump_count;
            self.jump_last_vy = s.velocity[1];
            if s.air != Air::Fall {
                self.take_off = None;
            }
            None
        };
        self.striding = super::state::strides(s.velocity, self.striding);
        let mut sample = c.tables.sample_after(
            &c.animation,
            &s,
            self.phase,
            self.backward,
            self.striding,
            self.jump_dir,
            jump_elapsed,
        );
        self.phase += advance * sample.rate;
        if sample.gait_clock {
            sample.motion_time = self.phase;
        }
        self.backward = sample.backward;
        let rig = &c.animation.rig;
        let speed = s.velocity[0].hypot(s.velocity[2]);
        let fresh_upper_action = sample.action.is_some_and(|action| {
            if sample.combo_action {
                !action.full_body && (speed > 0.3 || s.air != super::state::Air::Ground)
            } else {
                matches!(
                    s.action,
                    Action::Fire
                        | Action::FireSecondary
                        | Action::FireSecondary2
                        | Action::Throw
                        | Action::Reload
                ) && (speed > 1e-4 || s.air != super::state::Air::Ground || action.stood)
            }
        });
        // A throw that started over the gait stays over the gait until it
        // ends: the speed crossing zero while it plays (a soldier who
        // throws on the run and stops mid-throw) must not move it to the
        // whole body half-way through its clip. A throw that started
        // standing still takes the gait as soon as the soldier moves.
        let continuing = !sample.combo_action
            && same_action_continues(self.key, s.weapon, sample.action, sample.action_time, self.last_action_time);
        // Once down on a knee a shot or reload uses only the upper body.
        let from_knee = s.crouch && sample.action.is_some() && !sample.combo_action
            && s.action != Action::Death
            && self.key.is_some_and(|(weapon, motion, _)| {
                weapon == s.weapon && c.tables.kneel(&self.states[self.newest]) == Some(motion)
            });
        let upper_action = fresh_upper_action || (continuing && self.upper_action) || from_knee;
        // Gates every pitch of the body; the torso also needs a gun or an action that aims.
        let aims_gate = s.seat.is_none()
            && s.seat_clip.is_none()
            && s.choke_clip.is_none()
            && s.tumble.is_none()
            && s.air != Air::Thrown
            && s.action != Action::Death
            && !sample.combo_action;
        let torso_gate = c.tables.aims(s.weapon) || sample.action.is_some_and(|a| a.aims);
        let planted = if aims_gate && s.air == Air::Ground && s.roll.is_none() && !self.striding && !s.sprint {
            let offset = previous.map_or(0., |_| {
                self.steering[self.newest] - (s.yaw - self.states[self.newest].yaw)
            });
            if sample.action.is_none() || upper_action {
                self.feet.plant(c, &s, &mut sample, offset, advance)
            } else {
                self.feet.hold(c, &s, offset, advance)
            }
        } else {
            self.feet = Feet::default();
            None
        };
        let tumble_spin_q = s
            .tumble
            .filter(|t| t.phase == TumblePhase::Thrown)
            .map(|t| t.angle)
            .filter(|a| a.is_finite() && a.abs() > 1e-6)
            .map(|a| {
                let (sy, cy) = s.yaw.sin_cos();
                let fwd = (s.velocity[0] * sy + s.velocity[2] * cy).abs();
                let right = (s.velocity[2] * sy - s.velocity[0] * cy).abs();
                let len = fwd.hypot(right);
                let (ax, az) = if len > 1e-4 {
                    (fwd / len, right / len)
                } else {
                    (1., 0.)
                };
                let (sa, ca) = (a * 0.5).sin_cos();
                Quaternion::new(sa * ax, 0., sa * az, ca)
            });
        let aim_weights;
        let mut locks_body_yaw = false;
        if s.action == Action::Death && sample.action.is_none() && sample.tumble_turn.is_none() {
            aim_weights = [0.; 2];
            if self.fallback.is_none() {
                if previous.is_some() {
                    pose.transition.copy_from_slice(pose.next);
                } else {
                    for (local, joint) in pose.transition.iter_mut().zip(&rig.joints) {
                        *local = joint.bind;
                    }
                }
                self.fallback = Some(s.impact.unwrap_or(Direction::Forward));
                self.fallback_deaths += 1;
            }
            pose.next.copy_from_slice(pose.transition);
            // Rotate the held pose around its ground origin, away from impact.
            let angle = s.elapsed.clamp(0., 0.6) / 0.6 * std::f64::consts::FRAC_PI_4;
            let (v, w) = angle.sin_cos();
            let rotation = match self.fallback.unwrap() {
                Direction::Forward => Quaternion::new(-v, 0., 0., w),
                Direction::Backward => Quaternion::new(v, 0., 0., w),
                Direction::Left => Quaternion::new(0., 0., v, w),
                Direction::Right => Quaternion::new(0., 0., -v, w),
            };
            for (local, joint) in pose.next.iter_mut().zip(&rig.joints) {
                if joint.parent.is_none() {
                    local.position.apply_quaternion(&rotation);
                    local.rotation.premultiply(&rotation);
                }
            }
        } else {
            self.fallback = None;
            let key = (s.weapon, sample.motion, sample.action);
            let primary = sample.action.unwrap_or(sample.motion);
            locks_body_yaw = primary.aim_type.locks_body_yaw();
            let aim_target = if aims_gate {
                let weights = primary.aim_type.weights();
                [if torso_gate { weights[0] } else { 0. }, weights[1]]
            } else {
                [0.; 2]
            };
            let action_restarted = self.key == Some(key)
                && sample.action.is_some_and(|r| !r.repeats)
                && sample.action_time + 1e-6 < self.last_action_time;
            if self.key != Some(key)
                || self.upper_action != upper_action
                || jump_restarted
                || action_restarted
            {
                self.aim_from = if previous.is_some() {
                    self.aim_weights[self.newest]
                } else {
                    aim_target
                };
                self.upper_transition = !jump_restarted
                    && self.key.is_some_and(|(weapon, gait, old)| {
                        weapon == s.weapon
                            && gait == sample.motion
                            && (old.is_none() || self.upper_action)
                            && (sample.action.is_none() || upper_action)
                    });
                self.upper_action = upper_action;
                // The interval ending at this publication already elapsed.
                self.changed = previous.unwrap_or(s.tick);
                self.blend = if action_restarted {
                    primary.blend_in
                } else {
                    self.key.map_or(0., |(weapon, base, action)| {
                        let old = action.unwrap_or(base);
                        if weapon == s.weapon {
                            c.tables.blend_time(weapon, old, primary)
                        } else {
                            primary.blend_in.min(old.blend_out)
                        }
                    })
                };
                // On a shared full-body locomotion change, lower advances its blend on its opening
                // step while upper copies lower's clock and starts its blend at zero, holding the
                // prior upper pose for that opening step whenever blend time is positive.
                self.upper_blend_lag = previous.is_some()
                    && rig.torso.is_some()
                    && !self.upper_transition
                    && !jump_restarted
                    && !action_restarted
                    && sample.action.is_none()
                    && self.blend > 0.;
                pose.transition.copy_from_slice(pose.next);
                // The game writes the somersault onto the drawn pose's root only, after its clips are
                // blended: no blend ever starts from it, so the root is back on its clip the moment the
                // spin ends, whatever the next clip's blend time.
                if self.was_tumble_spin {
                    if let Some(root) = rig.root {
                        pose.transition[root].rotation = self.last_untumbled_root;
                    }
                }
                // A fixed tick can leave the roll between two publications.
                // Recover from the dive's endpoint when its window actually expired.
                let old = self.states[self.newest];
                if old.roll.is_some()
                    && s.roll.is_none()
                    && sample.action.is_none()
                    && old.roll_seconds.is_some_and(|window| {
                        old.phase_time.unwrap_or(old.elapsed) + advance + 1e-9 >= window
                    })
                {
                    if let Some((_, Row { base: Some(id), .. }, None)) = self.key {
                        // The dive at the moment the window closed (it plays at its own speed).
                        let clip = &c.animation.clips[id];
                        let at = old.roll_seconds.map_or(clip.duration(), |window| window.min(clip.duration()));
                        clip.apply(rig, at, false, Mask::All, pose.transition);
                        self.changed = s.tick;
                    }
                }
                self.key = Some(key);
            }
            self.last_action_time = if sample.action.is_some() {
                sample.action_time
            } else {
                0.
            };
            for (v, j) in pose.next.iter_mut().zip(&rig.joints) {
                *v = j.bind;
            }
            apply_row(c, sample.motion, sample.motion_time, false, pose.next);
            if let Some(id) = s.seat_clip.filter(|&i| {
                s.seat_pitch != 0. && sample.motion.base == Some(i) && c.animation.clips[i].frames == 9
            }) {
                // seat_time has already interpolated turn across the middle row.
                // Sample the same column three frames away, then blend by pitch.
                // Reuse the history slot this publication is about to overwrite.
                let clip = &c.animation.clips[id];
                let start = (self.newest + 1) % HISTORY * pose.next.len();
                let edge = &mut pose.history[start..start + pose.next.len()];
                edge.copy_from_slice(pose.next);
                let time = s.seat_time + 3. * s.seat_pitch.signum() / clip.fps;
                clip.apply(rig, time, false, Mask::All, edge);
                for (base, &outer) in pose.next.iter_mut().zip(edge.iter()) {
                    *base = between(*base, outer, s.seat_pitch.abs());
                }
            }
            if let Some(r) = sample.action {
                apply_row(c, r, sample.action_time, upper_action, pose.next);
            }
            let elapsed_ticks = s.tick.saturating_sub(self.changed);
            let progress = if self.blend > 0. {
                f64::from(elapsed_ticks) / (60. * self.blend)
            } else {
                1.
            };
            let upper_progress = if self.upper_blend_lag && self.blend > 0. {
                f64::from(elapsed_ticks.saturating_sub(1)) / (60. * self.blend)
            } else {
                progress
            };
            let t = progress.clamp(0., 1.);
            aim_weights = [
                self.aim_from[0] + (aim_target[0] - self.aim_from[0]) * t,
                self.aim_from[1] + (aim_target[1] - self.aim_from[1]) * t,
            ];
            if progress < 1. || upper_progress < 1. {
                for (i, (dst, from)) in pose.next.iter_mut().zip(pose.transition.iter()).enumerate()
                {
                    if self.upper_transition {
                        if rig.upper[i] && progress < 1. {
                            *dst = between(*from, *dst, progress);
                        }
                    } else {
                        let p = if rig.upper[i] { upper_progress } else { progress };
                        if p < 1. {
                            *dst = between(*from, *dst, p);
                        }
                    }
                }
            }
            if let (Some(root), Some(tq)) = (rig.root, tumble_spin_q) {
                self.last_untumbled_root = pose.next[root].rotation;
                pose.next[root].rotation = tq;
                self.was_tumble_spin = true;
            } else {
                self.was_tumble_spin = false;
            }
        }
        // A directional dive turns the whole body. Its turn and the gait's
        // travel angle are alternative targets for the same lower-body yaw.
        let dive = if sample.action.is_none() {
            sample.dive_turn
        } else {
            0.
        };
        let travel = if !locks_body_yaw
            && self.fallback.is_none()
            && (sample.action.is_none() || upper_action)
        {
            sample.travel_yaw + dive
        } else {
            0.
        };
        let share = 1. - 0.75_f64.powf(30. * advance);
        let toward = |old: f64, target: f64| {
            if previous.is_some() {
                // A roll takes the short way round: straight back lies on either side of a half turn. A
                // stride never does, so its legs always swing past the front.
                let short = |angle: f64| {
                    if s.roll.is_some() && angle.abs() > std::f64::consts::PI {
                        angle - angle.signum() * std::f64::consts::TAU
                    } else {
                        angle
                    }
                };
                short(old + (short(target - old) * share).clamp(-8. * advance, 8. * advance))
            } else {
                target
            }
        };
        let (yaw, body) = if let Some(turn) = sample.tumble_turn {
            (turn, turn)
        } else {
            (
                planted.filter(|_| !locks_body_yaw)
                    .unwrap_or_else(|| toward(self.steering[self.newest], travel)),
                toward(self.body_turn[self.newest], dive),
            )
        };
        // The game turns the chest back to the aim only under a clip whose AimType is Torso. A saber's walk and
        // run are not: the wielder goes sideways chest and all, looking back. A swing or guard faces its target.
        let follows = !c.tables.aims(s.weapon) && sample.action.is_none() && sample.motion.aim_type != AimType::Torso;
        let follows = f64::from(u8::from(follows));
        let follow = if previous.is_some() {
            let old = self.follow[self.newest];
            let part = 4.5 * advance;
            if part < 1. { old + (follows - old) * part } else { follows }
        } else {
            follows
        };
        self.newest = (self.newest + 1) % HISTORY;
        self.count = (self.count + 1).min(HISTORY);
        self.states[self.newest] = s;
        let clip_sample = if s.action == Action::Death
            && sample.action.is_none()
            && sample.tumble_turn.is_none()
        {
            ClipSample::default()
        } else {
            let (row, raw_time) = match sample.action {
                Some(action) if !upper_action => (action, sample.action_time),
                _ => (sample.motion, sample.motion_time),
            };
            let clip_id = row.base.or(row.lower).or(row.upper);
            let time = clip_id.map_or(0., |id| {
                let dur = c.animation.clips[id].duration();
                if row.repeats && dur > 0. {
                    raw_time.rem_euclid(dur)
                } else {
                    raw_time.clamp(0., dur)
                }
            });
            let elapsed_ticks = s.tick.saturating_sub(self.changed);
            let progress = if self.blend > 0. {
                (f64::from(elapsed_ticks) / (60. * self.blend)).min(1.)
            } else {
                1.
            };
            let upper_held = self.upper_blend_lag && elapsed_ticks <= 1;
            let action_id = if upper_action {
                sample.action.and_then(|a| a.upper.or(a.base).or(a.lower))
            } else {
                None
            };
            ClipSample {
                clip: clip_id,
                action: action_id,
                time,
                rate: if s.action == Action::Reload && sample.action.is_some() && !upper_action {
                    c.tables.reload_rate(&c.animation, s.weapon, row)
                } else if sample.gait_clock {
                    sample.rate
                } else {
                    1.
                },
                blend: self.blend,
                blend_progress: progress,
                repeats: row.repeats,
                upper_held,
            }
        };
        let clips = |row: Row| [row.base, row.lower, row.upper].into_iter().flatten().map(|i| c.animation.clips[i].reach);
        let thrown = s.air == Air::Thrown || s.tumble.is_some_and(|t| t.phase == TumblePhase::Thrown);
        let own = [Some(sample.motion), sample.action, sample.overlay.map(|hit| hit.0)].into_iter().flatten()
            .flat_map(clips)
            .fold(0., |most, reach| bfe_pose::js_max(most, reach[usize::from(thrown)]));
        // The pose before it still shows through a blend. A body without a death clip keeps that pose and tips over
        // about its feet. No part of it gets farther from them, so none gets more than twice the middle's height
        // farther from the middle.
        let falls = self.fallback.is_some();
        let held = falls || (previous.is_some() && (clip_sample.blend_progress < 1. || clip_sample.upper_held));
        let before = if held { self.reach[(self.newest + HISTORY - 1) % HISTORY] } else { 0. };
        let tips = if falls && continuing_fall.is_none() { 2. * super::BODY_HEIGHT } else { 0. };
        self.reach[self.newest] = bfe_pose::js_max(own, before) + tips;
        self.clips[self.newest] = clip_sample;
        self.steering[self.newest] = yaw;
        self.body_turn[self.newest] = body;
        self.follow[self.newest] = follow;
        self.aim_weights[self.newest] = aim_weights;
        let start = self.newest * pose.next.len();
        let shown = &mut pose.history[start..start + pose.next.len()];
        shown.copy_from_slice(pose.next);
        if let Some((row, time, weight)) = sample.overlay {
            // A melee flinch takes the whole body when standing still so the recoil
            // visibly rocks the soldier, and layers onto the upper body when moving,
            // airborne, rolling, crouched-borrowing-stand, or mid-swing.
            // Ranged hits keep the stride and root of a gunner, and keep a melee
            // combo's existing reaction except during a full-body swing.
            let upper = if s.melee_hit {
                rig.torso.is_some()
                    && (speed > 0.3
                        || s.air != Air::Ground
                        || row.stood
                        || s.roll.is_some()
                        || sample.combo_action)
            } else {
                s.combo.is_none()
                    || (rig.torso.is_some() && sample.action.is_some_and(|a| a.full_body))
            };
            // Only the drawn frame takes the hit. The next transition starts
            // from the underlying pose even if another shot lands this tick.
            apply_row(c, row, time, upper, shown);
            for (i, (hit, &base)) in shown.iter_mut().zip(pose.next.iter()).enumerate() {
                if !upper || rig.torso.is_none() || rig.upper[i] {
                    *hit = between(base, *hit, weight);
                }
            }
        }
        self.trail = sample.action.is_some_and(|a| a.attack);
        cut
    }

    /// Whether the clip published at `right` replaced the one at `left` within one tick (a new clip whose blend is a
    /// tick or shorter). The game plays its clips on the drawn clock and starts a new one with the next drawn frame
    /// after the update that asked for it, so every frame drawn toward that update already shows the new clip: such
    /// a change is drawn at once, not faded across the tick between the two publications.
    fn replaced_within_tick(&self, left: usize, right: usize) -> bool {
        let (p, q) = (self.clips[left], self.clips[right]);
        q.clip.is_some() && p.clip != q.clip && q.blend <= 1. / 60.
    }

    /// Whether the upper body finished its one-step opening hold between `left` and `right` on a clip
    /// whose blend completes within one tick.
    fn upper_replaced_within_tick(&self, left: usize, right: usize) -> bool {
        let (p, q) = (self.clips[left], self.clips[right]);
        p.upper_held && !q.upper_held && q.blend <= 1. / 60.
    }

    fn bracket(&self, tick: f64) -> (usize, usize, f64) {
        let mut later = self.newest;
        for _ in 0..self.count.saturating_sub(1) {
            let earlier = (later + HISTORY - 1) % HISTORY;
            let from = f64::from(self.states[earlier].tick);
            if tick >= from {
                let span = f64::from(self.states[later].tick) - from;
                return (earlier, later, ((tick - from) / span).min(1.));
            }
            later = earlier;
        }
        (later, later, 0.)
    }

    /// The drawn height of a soldier rising from a jump off the ground, at display clock `tick` (`state` is the
    /// soldier there), as the 2005 game draws it: his clip starts at the jump's first tick, his body leaves the ground
    /// `TAKE_OFF_LAG` later (after the update that launches him, as the game's take-off moves him only in the next
    /// one) and rises on the simulation's path that much behind, the lag shrinking with the rise so that he is where
    /// the simulation has him from the top of the jump on. None outside that rise.
    fn take_off_height(&self, tick: f64, state: &State) -> Option<f64> {
        let t = self.take_off.filter(|_| state.air == Air::Jump)?;
        let rise = (state.velocity[1] / t.launch).clamp(0., 1.);
        if rise <= 0. {
            return None;
        }
        // Our simulation has already moved for one tick at the jump's first tick; the game's had not.
        let behind = (1. + TAKE_OFF_LAG * 60.) * rise;
        let earlier = tick - behind;
        if earlier <= f64::from(t.tick) - 1. {
            return Some(t.ground);
        }
        Some(self.state_at(earlier).position[1].max(t.ground))
    }

    /// How far below where the simulation has him the soldier is drawn at display clock `tick` (metres, never
    /// positive): non-zero only while a jump's take-off holds him (`take_off_height`).
    pub fn take_off_lift(&self, tick: f64) -> f64 {
        let state = self.state_at(tick);
        self.take_off_height(tick, &state).map_or(0., |y| (y - state.position[1]).min(0.))
    }

    /// Discrete fields take effect at their tick. The root follows the same
    /// two publications as the joints, including across the yaw wrap.
    pub fn state_at(&self, tick: f64) -> State {
        let (left, right, a) = self.bracket(tick);
        let p = self.states[left];
        let q = self.states[right];
        let mut state = if a >= 1. { q } else { p };
        state.position =
            std::array::from_fn(|i| p.position[i] + (q.position[i] - p.position[i]) * a);
        let turn = q.yaw - p.yaw;
        state.yaw = p.yaw + turn.sin().atan2(turn.cos()) * a;
        state.pitch = p.pitch + (q.pitch - p.pitch) * a;
        state
    }

    /// How much wider than usual the sphere that holds him must be at display clock `tick`. Zero in every
    /// ordinary state.
    pub fn reach_at(&self, tick: f64) -> f64 {
        let (left, right, a) = self.bracket(tick);
        if a < 1. { bfe_pose::js_max(self.reach[left], self.reach[right]) } else { self.reach[right] }
    }

    /// Interpolated primary clip and transition timing at display clock `tick`,
    /// using the same history bracket as [`Player::place_on`].
    pub fn clip_at<'a>(&self, c: &'a Class, tick: f64) -> Option<ClipFrame<'a>> {
        if self.count == 0 {
            return None;
        }
        let (left, right, a) = self.bracket(tick);
        let p = self.clips[left];
        let q = self.clips[right];
        let (id, time, rate, blend, blend_progress) = match (p.clip, q.clip) {
            (Some(l_id), Some(r_id)) if l_id == r_id => {
                let dur = c.animation.clips[l_id].duration();
                let t = if p.repeats && dur > 0. && q.time < p.time {
                    (p.time + a * (q.time + dur - p.time)).rem_euclid(dur)
                } else {
                    p.time + a * (q.time - p.time)
                };
                let bp = if q.blend == p.blend && q.blend_progress >= p.blend_progress {
                    p.blend_progress + a * (q.blend_progress - p.blend_progress)
                } else if a >= 1. {
                    q.blend_progress
                } else {
                    p.blend_progress
                };
                let blend = if a >= 1. { q.blend } else { p.blend };
                (l_id, t, p.rate + a * (q.rate - p.rate), blend, bp)
            }
            _ => {
                let s = if a >= 1. || (a > 0. && self.replaced_within_tick(left, right)) { q } else { p };
                (s.clip?, s.time, s.rate, s.blend, s.blend_progress)
            }
        };
        let action_id = if a >= 1. { q.action } else { p.action };
        let clip = &c.animation.clips[id];
        Some(ClipFrame {
            name: c.tables.clip_name(id),
            action: action_id.map_or("", |aid| c.tables.clip_name(aid)),
            crc: clip.crc,
            time,
            duration: clip.duration(),
            rate,
            blend,
            blend_progress,
            shown: tick,
        })
    }

    pub fn place_at(&mut self, c: &Class, tick: f64, _distant: bool, pose: &mut Pose) -> Matrix4 {
        let state = self.state_at(tick);
        let [x, y, z] = state.position;
        let y = self.take_off_height(tick, &state).unwrap_or(y);
        let position = Vector3::new(x, y, z);
        let yaw = state.yaw;
        let mut root = Matrix4::default();
        let rotation = Quaternion::new(0., (yaw * 0.5).sin(), 0., (yaw * 0.5).cos());
        root.compose(&position, &rotation, &Vector3::new(1., 1., 1.));
        self.place_on(c, tick, root, pose)
    }

    /// A seat supplies its complete displayed frame, including vehicle roll and pitch.
    pub fn place_on(&mut self, c: &Class, tick: f64, root: Matrix4, pose: &mut Pose) -> Matrix4 {
        if let Some((t, frame, resolved)) = self.placed {
            if t == tick && frame == root {
                return resolved;
            }
        }
        self.build_model_space(c, tick, pose);
        Self::write_world_and_palette(c, &root, pose);
        self.placed = Some((tick, root, root));
        root
    }

    /// How far a roll has turned the whole body off the facing at `tick`, radians to the left.
    pub fn body_turn_at(&self, tick: f64) -> f64 {
        let (left, right, a) = self.bracket(tick);
        let from = self.body_turn[left];
        // The short way round, as the drawn pose takes it: either side of a half turn.
        let mut by = self.body_turn[right] - from;
        if by > std::f64::consts::PI {
            by -= std::f64::consts::TAU;
        } else if by < -std::f64::consts::PI {
            by += std::f64::consts::TAU;
        }
        from + a * by
    }

    fn build_model_space(&self, c: &Class, tick: f64, pose: &mut Pose) {
        let (left, right, a) = self.bracket(tick);
        let state = self.state_at(tick);
        let rig = &c.animation.rig;
        let joints = rig.joints.len();
        let yaw = self.steering[left];
        let delta = (self.steering[right] - yaw).sin().atan2((self.steering[right] - yaw).cos());
        let travel = yaw + a * delta;
        let b0 = self.body_turn[left];
        let bdelta = (self.body_turn[right] - b0).sin().atan2((self.body_turn[right] - b0).cos());
        // A combo state's turn toward the stick turns the body above the hips with the swing.
        let w0 = self.states[left].swing_turn;
        let wdelta = (self.states[right].swing_turn - w0).sin().atan2((self.states[right].swing_turn - w0).cos());
        let swing = w0 + a * wdelta;
        let faces = b0 + a * bdelta + swing;
        // Hips turn toward travel up to MAX_TRAVEL_TURN; thighs carry any remainder so feet stay planted.
        let has_thighs = rig.thighs.iter().all(Option::is_some);
        let hips = if has_thighs || rig.torso.is_some() {
            faces + (travel - faces).clamp(-MAX_TRAVEL_TURN, MAX_TRAVEL_TURN)
        } else {
            travel
        };
        let turn = |angle| {
            let mut m = Matrix4::default();
            m.make_rotation_y(angle);
            m
        };
        let lower = turn(hips);
        let foot_turn = if has_thighs { travel - hips } else { 0. };
        let foot = turn(foot_turn);
        let follow = self.follow[left] + a * (self.follow[right] - self.follow[left]);
        let (counter, look) = if state.seat.is_none() && state.seat_clip.is_none() {
            let back = faces - hips;
            (back * (1. - follow), back.clamp(-MAX_LOOK_BACK, MAX_LOOK_BACK) * follow)
        } else {
            (0., 0.)
        };
        let use_spine = swing == 0. && rig.spine.iter().any(Option::is_some);
        let waist = if use_spine { counter } else { 0. };
        let upper = turn(if !use_spine { counter } else { 0. });
        let torso_weight = self.aim_weights[left][0]
            + a * (self.aim_weights[right][0] - self.aim_weights[left][0]);
        let head_weight = self.aim_weights[left][1]
            + a * (self.aim_weights[right][1] - self.aim_weights[left][1]);
        // The weights already carry the published gates (no seat, choke, tumble or combo
        // state; a gun, or an action that aims) and the animation set's AimType.
        let allows_aim = state.pitch != 0. && state.seat.is_none() && state.seat_clip.is_none()
            && state.action != Action::Death;
        let clamped_pitch = state.pitch.clamp(-MAX_AIM_PITCH, MAX_AIM_PITCH);
        let torso_pitch = if allows_aim && torso_weight > 0. {
            clamped_pitch * torso_weight
        } else {
            0.
        };
        let head_pitch = if allows_aim && head_weight > 0. {
            clamped_pitch * head_weight
        } else {
            0.
        };
        // The joints show a clip that replaced the last one within a tick from the frame that first sees it.
        let lower_a = if a > 0. && self.replaced_within_tick(left, right) { 1. } else { a };
        let upper_a = if a > 0. && self.upper_replaced_within_tick(left, right) { 1. } else { lower_a };
        // A seat's pose (a gunner's nine-pose sheet, a pilot's drive, a chair's) keeps the model root at its bind
        // place, as the 2004 game's gunners do: the seat node is where the body stands. The minigun sheet's root
        // stands 0.87 m back (where the animator posed it behind the gun); applied on top of the seat node it
        // stood gunners at the rim of their turrets or outside them, hands off the gun.
        let seat_pose = state.seat_clip.is_some();
        for &i in &rig.order {
            let j = &rig.joints[i];
            let mut b = between(
                pose.history[left * joints + i],
                pose.history[right * joints + i],
                if rig.upper[i] { upper_a } else { lower_a },
            );
            if seat_pose && j.parent.is_none() {
                b.position = j.bind.position;
            }
            let mut m = Matrix4::default();
            m.compose(&b.position, &b.rotation, &j.scale);
            pose.model_space[i] = if let Some(p) = j.parent {
                let mut parent = pose.model_space[p];
                parent.multiply(&m);
                parent
            } else {
                m
            };
            if j.parent.is_none() && hips != 0. {
                pose.model_space[i].premultiply(&lower);
            }
            if !use_spine && counter != 0. && Some(i) == rig.torso {
                let model = &mut pose.model_space[i];
                let e = &model.elements;
                let pivot = Vector3::new(e[12], e[13], e[14]);
                model.premultiply(&upper).set_position_v3(&pivot);
            } else if has_thighs && foot_turn != 0. && rig.thighs.contains(&Some(i)) {
                let model = &mut pose.model_space[i];
                let e = &model.elements;
                let pivot = Vector3::new(e[12], e[13], e[14]);
                model.premultiply(&foot).set_position_v3(&pivot);
            }
            if waist != 0. || look != 0. {
                let share = waist * rig.aim_share(i) + look * rig.head_aim_share(i);
                if share != 0. {
                    let mut prev_pitch = 0.;
                    if torso_pitch != 0. || head_pitch != 0. {
                        let mut p = j.parent;
                        while let Some(a) = p {
                            prev_pitch += torso_pitch * rig.aim_share(a)
                                + head_pitch * rig.head_aim_share(a);
                            p = rig.joints[a].parent;
                        }
                    }
                    let model = &mut pose.model_space[i];
                    let e = &model.elements;
                    let pivot = Vector3::new(e[12], e[13], e[14]);
                    let mut rot = Matrix4::default();
                    if prev_pitch != 0. {
                        rot.make_rotation_x(-prev_pitch);
                        rot.multiply(&turn(share));
                        let mut unpitch = Matrix4::default();
                        unpitch.make_rotation_x(prev_pitch);
                        rot.multiply(&unpitch);
                    } else {
                        rot.make_rotation_y(share);
                    }
                    model.premultiply(&rot).set_position_v3(&pivot);
                }
            }
            let joint_pitch = if torso_pitch != 0. || head_pitch != 0. {
                torso_pitch * rig.aim_share(i) + head_pitch * rig.head_aim_share(i)
            } else {
                0.
            };
            if joint_pitch != 0. {
                let model = &mut pose.model_space[i];
                let e = &model.elements;
                let pivot = Vector3::new(e[12], e[13], e[14]);
                let mut tilt = Matrix4::default();
                tilt.make_rotation_x(-joint_pitch);
                model.premultiply(&tilt).set_position_v3(&pivot);
            }
        }
    }

    fn write_world_and_palette(c: &Class, root: &Matrix4, pose: &mut Pose) {
        let rig = &c.animation.rig;
        for &i in &rig.order {
            pose.world[i].multiply_matrices(root, &pose.model_space[i]);
            if i < rig.mesh_joints {
                let mut skin = pose.world[i];
                skin.multiply(&rig.joints[i].inverse);
                for (dst, v) in pose.palette[i * 16..][..16].iter_mut().zip(skin.elements) {
                    *dst = v as f32;
                }
            }
        }
    }
}

fn apply_row(c: &Class, row: Row, time: f64, upper: bool, dst: &mut [Local]) {
    let rig = &c.animation.rig;
    let clips = &c.animation.clips;
    let mut layer = |id: Option<usize>, mask| {
        if let Some(i) = id {
            clips[i].apply(rig, time, row.repeats, mask, dst);
        }
    };
    if upper {
        if rig.torso.is_some() {
            layer(row.base, Mask::Upper(&rig.upper));
            layer(row.upper, Mask::Upper(&rig.upper));
        } else {
            // Without an anatomical split, only an explicitly upper clip owns this layer.
            if let Some(lower) = row.lower {
                layer(row.upper, Mask::Over(&clips[lower]));
            } else {
                layer(row.upper, Mask::All);
            }
        }
        return;
    }
    layer(row.base, Mask::All);
    if row.lower != row.upper {
        layer(row.lower, Mask::All);
    }
    layer(row.upper, row.upper_mask(&c.animation));
}

fn between(mut a: Local, b: Local, t: f64) -> Local {
    a.position.lerp(&b.position, t);
    a.rotation.slerp(&b.rotation, t);
    a
}

/// Whether `action` is the same action the last frame played, still
/// running forward: the same weapon and row, and a time that has not
/// gone back (a restarted throw of the same row starts its time over).
fn same_action_continues(
    key: Option<(usize, Row, Option<Row>)>,
    weapon: usize,
    action: Option<Row>,
    action_time: f64,
    last_action_time: f64,
) -> bool {
    matches!(
        (key, action),
        (Some((held, _, Some(old))), Some(new)) if held == weapon && old == new
    ) && action_time + 1e-6 >= last_action_time
}

#[cfg(test)]
mod offhand_tests {
    use super::*;
    use crate::animation2::{
        state::{Action, State, Tables},
        Archive, Character, Class,
    };
    use bfe_content::{actor::build_actor, json, zero_hash};
    use serde_json::json as j;

    #[test]
    fn a_throw_continues_only_as_the_same_action_running_forward() {
        let gait = Row::default();
        let toss = Row { base: Some(7), ..Row::default() };
        let other = Row { base: Some(9), ..Row::default() };
        let key = Some((3, gait, Some(toss)));
        // Same weapon and row, time moving forward: the same throw.
        assert!(same_action_continues(key, 3, Some(toss), 0.40, 0.39));
        assert!(same_action_continues(key, 3, Some(toss), 0.39, 0.39));
        // A restarted throw of the same row starts its time over.
        assert!(!same_action_continues(key, 3, Some(toss), 0.02, 0.39));
        // Another weapon, another row, or no action: a new action.
        assert!(!same_action_continues(key, 4, Some(toss), 0.40, 0.39));
        assert!(!same_action_continues(key, 3, Some(other), 0.40, 0.39));
        assert!(!same_action_continues(key, 3, None, 0.40, 0.39));
        assert!(!same_action_continues(None, 3, Some(toss), 0.40, 0.39));
        assert!(!same_action_continues(Some((3, gait, None)), 3, Some(toss), 0.40, 0.39));
    }

    #[test]
    fn a_saddle_carries_the_riders_root_and_the_riding_clip_lifts_his_hips() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_pelvis","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let dummy = zero_hash::crc_hex("DummyRoot");
        let root_bone = zero_hash::crc_hex("bone_root");
        let ride_crc = zero_hash::crc_hex("human_ride");
        let samples: Vec<f32> = vec![
            0., 0., 0., 1., 0.0, 2.059, -0.297,
            0., 0., 0., 1., 0.0, 0.465, 0.141,
        ];
        let meta = json::parse(
            &j!({"fps": 30, "banks": {"human": {"clips": [
                {"crc": ride_crc, "flags": 0, "offset": 0, "frames": 1, "tracks": [dummy, root_bone]}
            ]}}})
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"MaxSpeed": 5.0, "weapons": []}"#).unwrap();
        let animation = Character::bind("rider", &def, &["human".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &json::parse("{}").unwrap()).unwrap();
        let class = Class { name: String::new(), side: String::new(), model: String::new(), animation, tables };
        let ride_id = class.animation.named_clip("human_ride").unwrap();
        let pelvis = class.animation.rig.joint("bone_pelvis").unwrap();
        let joints = class.animation.rig.joints.len();
        let mut arena = Arena::new(1, joints).unwrap();
        let mut pose = arena.slot(0, joints);
        let mut player = Player::default();
        let seated = State {
            tick: 1,
            seat: Some((1, 1, 0)),
            seat_clip: Some(ride_id),
            seat_time: 0.,
            ..Default::default()
        };
        player.publish(&class, seated, &mut pose);

        let yaw = 0.8_f64;
        let hull_q = Quaternion::new(0., (yaw * 0.5).sin(), 0., (yaw * 0.5).cos());
        let seat_pos = Vector3::new(10.0, 2.371, -5.0);
        let mut seat = Matrix4::default();
        seat.compose(&seat_pos, &hull_q, &Vector3::new(1., 1., 1.));

        // The clip's own root travel is dropped; bone_root's place above it is not.
        player.place_on(&class, 1., seat, &mut pose);
        let hips = &pose.world[pelvis].elements;
        assert!((hips[13] - (seat_pos.y + 0.465)).abs() < 1e-4);
    }

    #[test]
    fn a_turret_gunner_stands_on_the_seat_node_not_where_the_sheet_put_its_root() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_pelvis","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let dummy = zero_hash::crc_hex("DummyRoot");
        let root_bone = zero_hash::crc_hex("bone_root");
        let sheet = zero_hash::crc_hex("human_minigun_9pose");
        // The minigun sheet (no root motion) holds its root 0.866 m back of the gun, in every frame.
        let mut samples: Vec<f32> = Vec::new();
        for _ in 0..9 {
            samples.extend([0., 0., 0., 1., 0.0, 0.0, -0.866]);
        }
        for _ in 0..9 {
            samples.extend([0., 0., 0., 1., 0.0, 0.982, 0.0]);
        }
        let meta = json::parse(
            &j!({"fps": 30, "banks": {"human": {"clips": [
                {"crc": sheet, "flags": 4, "offset": 0, "frames": 9, "tracks": [dummy, root_bone]}
            ]}}})
            .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"MaxSpeed": 5.0, "weapons": []}"#).unwrap();
        let animation = Character::bind("gunner", &def, &["human".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &json::parse("{}").unwrap()).unwrap();
        let class = Class { name: String::new(), side: String::new(), model: String::new(), animation, tables };
        let sheet_id = class.animation.named_clip("human_minigun_9pose").unwrap();
        let dummy_joint = class.animation.rig.joint("DummyRoot").unwrap();
        let pelvis = class.animation.rig.joint("bone_pelvis").unwrap();
        let joints = class.animation.rig.joints.len();
        let mut arena = Arena::new(1, joints).unwrap();
        let mut pose = arena.slot(0, joints);

        // The seat node of a turret turned a quarter turn: its forward is world +x.
        let turn = Quaternion::new(0., (std::f64::consts::FRAC_PI_4).sin(), 0., (std::f64::consts::FRAC_PI_4).cos());
        let seat_pos = Vector3::new(-20.303, 7.238, -121.31);
        let mut seat = Matrix4::default();
        seat.compose(&seat_pos, &turn, &Vector3::new(1., 1., 1.));
        let mut player = Player::default();
        let seated = State { tick: 1, seat: Some((11, 1, 0)), seat_clip: Some(sheet_id), seat_time: 4. / 30., ..Default::default() };
        player.publish(&class, seated, &mut pose);
        player.place_on(&class, 1., seat, &mut pose);
        let root = &pose.world[dummy_joint].elements;
        let at = [root[12] - seat_pos.x, root[13] - seat_pos.y, root[14] - seat_pos.z];
        assert!(at.iter().all(|d| d.abs() < 1e-6), "the gunner's root is {at:?} from the seat node");
        let pe = &pose.world[pelvis].elements;
        assert!((pe[12] - seat_pos.x).abs() < 1e-6 && (pe[14] - seat_pos.z).abs() < 1e-6);
        assert!((pe[13] - (seat_pos.y + 0.982)).abs() < 1e-5);
    }

    #[test]
    fn a_hit_over_a_swing_blends_half_way_and_is_gone_after_an_eighth_of_a_second() {
        let (animation, tables) = crate::animation2::state::blend_tests::melee_fixture();
        let class = Class { name: String::new(), side: String::new(), model: String::new(), animation, tables };
        let joints = class.animation.rig.joints.len();
        let torso = class.animation.rig.joint("torso").unwrap();
        let mut arena = Arena::new(1, joints).unwrap();
        let mut pose = arena.slot(0, joints);
        let mut player = Player::default();
        let struck = State { tick: 1, weapon: 0, combo: Some(1), anim_time: 0., action: Action::Hit, elapsed: 0., ..Default::default() };
        player.publish(&class, struck, &mut pose);
        // Swing frame 0 holds the torso at 1, the hit's at 5: half weight lands at 3.
        assert!((pose.history[player.newest * joints + torso].position.y - 3.).abs() < 1e-9);
        player.publish(&class, State { tick: 9, elapsed: 8. / 60., ..struck }, &mut pose);
        assert!((pose.history[player.newest * joints + torso].position.y - 1.).abs() < 1e-9);
    }

    #[test]
    fn offhand_hold_clamps_final_frame_layers_over_gait_and_aims_torso() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_l_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_r_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.2,0,1]},
                {"name":"bone_ribcage","parent":4,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"bone_head","parent":5,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"hp_weapons","parent":5,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]},
                {"name":"bone_l_upperarm","parent":5,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_l_hand","parent":8,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.4,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let arm_bone = zero_hash::crc_hex("bone_l_upperarm");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, root_ys: [f32; 3], arm_angles: [f32; 3]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 3,
                "tracks": [root_bone, arm_bone]
            }));
            for y in root_ys {
                samples.extend([0f32, 0., 0., 1., 0., y, 0.]);
            }
            for a in arm_angles {
                let (s, c) = (a * 0.5).sin_cos();
                samples.extend([s, 0., 0., c, 0., 0., 0.]);
            }
        };
        add("oak_sabre_stand_idle", [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
        add("oak_sabre_stand_walkforward", [1.2, 1.4, 1.2], [0.05, 0.05, 0.05]);
        add("oak_sabre_stand_cast_full", [0.6, 0.6, 0.6], [-0.2, -0.6, -1.0]);
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"oak": {"clips": clips}, "oak_sabre": {"clips": []}}})
                .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 5.0,
                "weapons": [{
                    "AnimationBank": "sabre",
                    "comboBindings": [{
                        "combo": "1234abcd",
                        "bank": "oak_sabre",
                        "mode": "melee",
                        "stateAnimations": {"IDLE": []},
                        "clipTiming": {
                            "stand_cast": {"bank": "oak", "crc": zero_hash::crc_hex("oak_sabre_stand_cast_full"), "frames": 3, "fps": 10}
                        }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "1234abcd": {
                    "states": [{"values": ["IDLE"], "children": []}],
                    "animations": [],
                    "offhandAnimations": [{
                        "values": ["stand_cast", "FIRE"],
                        "children": [
                            {"key": "Loop", "values": ["FinalFrame"]},
                            {"key": "AimType", "values": ["Torso"]},
                            {"key": "BlendInTime", "values": [0.0]},
                            {"key": "BlendOutTime", "values": [0.0]}
                        ]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("hero", &def, &["oak".into()], &actor, &archive, &archive).unwrap();
        assert!(animation.rig.torso.is_some() && animation.rig.aim.is_some());
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let class = Class {
            side: String::new(),
            name: "hero".into(),
            model: String::new(),
            animation,
            tables,
        };
        let root_i = class.animation.rig.joint("bone_root").unwrap();
        let hand_i = class.animation.rig.joint("bone_l_hand").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // Stationary hold past clip duration (0.2 s) keeps final frame (-1.0 rad lift) and full-body root (y = 0.6).
        player.publish(
            &class,
            State {
                tick: 1,
                combo: Some(0),
                action: Action::FireSecondary,
                elapsed: 0.5,
                pitch: 0.0,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.world[root_i].elements[13] - 0.6).abs() < 1e-6);
        let hand_offset = 0.2 + 0.3 + 0.4 * 1.0_f64.sin();
        let level_hand_y = pose.world[hand_i].elements[13];
        assert!((level_hand_y - (0.6 + hand_offset)).abs() < 1e-5);
        // AimType=Torso pitches the ribcage/hand even on a saber weapon with idle combo Some(0).
        player.publish(
            &class,
            State {
                tick: 2,
                combo: Some(0),
                action: Action::FireSecondary,
                elapsed: 0.5,
                pitch: 0.4,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 2., false, &mut pose);
        assert!((pose.world[hand_i].elements[13] - level_hand_y).abs() > 0.05);
        // Moving while casting masks the cast clip onto upper body and preserves walk gait on bone_root.
        player.publish(
            &class,
            State {
                tick: 3,
                combo: Some(0),
                action: Action::FireSecondary,
                elapsed: 0.5,
                velocity: [0., 0., 1.0],
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        let moving_root_y = pose.world[root_i].elements[13];
        assert!(
            moving_root_y > 1.1,
            "root follows walk gait ({moving_root_y}) rather than 0.6 cast stance"
        );
        assert!(
            (pose.world[hand_i].elements[13] - (moving_root_y + hand_offset)).abs() < 1e-5,
            "hand still holds final-frame cast pose relative to moving torso"
        );
        // Airborne cast with zero horizontal speed also masks onto upper body so jump/fall legs remain intact.
        player.publish(
            &class,
            State {
                tick: 4,
                combo: Some(0),
                air: Air::Jump,
                action: Action::FireSecondary,
                elapsed: 0.5,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 4., false, &mut pose);
        assert!(
            pose.world[root_i].elements[13] > 0.9,
            "airborne cast keeps jump/idle root height ({}) rather than full-body stand root 0.6",
            pose.world[root_i].elements[13]
        );
    }

    #[test]
    fn rapid_recast_of_same_offhand_clip_blends_instead_of_snapping() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.2,0,1]},
                {"name":"bone_ribcage","parent":2,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"bone_head","parent":3,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"hp_weapons","parent":3,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]},
                {"name":"bone_l_upperarm","parent":3,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_l_hand","parent":6,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.4,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let arm_bone = zero_hash::crc_hex("bone_l_upperarm");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, arm_angles: [f32; 3]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 3,
                "tracks": [root_bone, arm_bone]
            }));
            for _ in 0..3 {
                samples.extend([0f32, 0., 0., 1., 0., 1.0, 0.]);
            }
            for a in arm_angles {
                let (s, c) = (a * 0.5).sin_cos();
                samples.extend([s, 0., 0., c, 0., 0., 0.]);
            }
        };
        add("pine_sabre_stand_idle", [0.0, 0.0, 0.0]);
        add("pine_sabre_stand_cast_full", [0.0, -0.6, -1.2]);
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"pine": {"clips": clips}, "pine_sabre": {"clips": []}}})
                .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 5.0,
                "weapons": [{
                    "AnimationBank": "sabre",
                    "comboBindings": [{
                        "combo": "feedbeef",
                        "bank": "pine_sabre",
                        "mode": "melee",
                        "stateAnimations": {"IDLE": []},
                        "clipTiming": {
                            "stand_cast": {"bank": "pine", "crc": zero_hash::crc_hex("pine_sabre_stand_cast_full"), "frames": 3, "fps": 10}
                        }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "feedbeef": {
                    "states": [{"values": ["IDLE"], "children": []}],
                    "animations": [],
                    "offhandAnimations": [{
                        "values": ["stand_cast", "FIRE"],
                        "children": [
                            {"key": "BlendInTime", "values": [0.15]},
                            {"key": "BlendOutTime", "values": [0.15]}
                        ]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("caster", &def, &["pine".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let class = Class { side: String::new(), name: "caster".into(), model: String::new(), animation, tables };
        let hand_i = class.animation.rig.joint("bone_l_hand").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // End of first cast (elapsed=0.20s -> arm lifted at -1.2 rad).
        player.publish(
            &class,
            State { tick: 10, combo: Some(0), action: Action::FireSecondary, elapsed: 0.2, ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 10., false, &mut pose);
        let lifted_y = pose.world[hand_i].elements[13];
        // Immediate re-cast on tick 11 (elapsed resets to 0.0 -> frame 0 is arm 0.0 rad).
        // With BlendInTime=0.15s (9 ticks), tick 11 is only 1/9 through the blend so hand stays near lifted_y.
        player.publish(
            &class,
            State { tick: 11, combo: Some(0), action: Action::FireSecondary, elapsed: 0.0, ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 11., false, &mut pose);
        let recast_tick1_y = pose.world[hand_i].elements[13];
        // Unblended frame 0 hand_y is 1.5; lifted_y is ~1.87. Blended tick 1 must stay well above unblended 1.5!
        assert!(
            recast_tick1_y > 1.75 && recast_tick1_y < lifted_y,
            "rapid re-cast should blend smoothly instead of snapping to frame 0: lifted={lifted_y}, tick1={recast_tick1_y}"
        );
    }

    #[test]
    fn choke_clip_lifts_victim_loops_and_disables_torso_aim() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.2,0,1]},
                {"name":"bone_ribcage","parent":2,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"bone_head","parent":3,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"hp_weapons","parent":3,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, ys: &[f32]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": ys.len(),
                "tracks": [root_bone]
            }));
            for &y in ys {
                samples.extend([0f32, 0., 0., 1., 0., y, 0.]);
            }
        };
        add("oak_rifle_stand_idle", &[0.9, 0.9]);
        add("oak_lifted", &[1.3, 1.5, 1.3]);
        add("oak_rifle_die", &[0.2, 0.1]);
        let meta = json::parse(&j!({"fps": 10, "banks": {"oak": {"clips": clips}}}).to_string())
            .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 5.0, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        let animation = Character::bind("target", &def, &["oak".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "target".into(), model: String::new(), animation, tables };
        let choke = class.animation.named_clip("oak_lifted").unwrap();
        let root_i = class.animation.rig.joint("bone_root").unwrap();
        let head_i = class.animation.rig.joint("bone_head").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // Enter lifted clip on tick 1 (no prior blend), sample mid-loop (t = 0.1 s -> y = 1.5), verify pitch aim disabled.
        player.publish(
            &class,
            State { tick: 1, choke_clip: Some(choke), choke_time: 0.1, pitch: 0.6, ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.world[root_i].elements[13] - 1.5).abs() < 1e-5);
        let lifted_head_z = pose.world[head_i].elements[14];
        assert!(lifted_head_z.abs() < 1e-6, "choked victim disables torso pitch aim ({lifted_head_z})");
        // Looping past clip duration wraps back into the lifted cycle (0.3 s wraps to 0.1 s -> y = 1.5).
        player.publish(
            &class,
            State { tick: 13, choke_clip: Some(choke), choke_time: 0.3, pitch: 0.6, ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 13., false, &mut pose);
        assert!((pose.world[root_i].elements[13] - 1.5).abs() < 1e-5);
        // Death overrides choke lift cleanly.
        player.publish(
            &class,
            State { tick: 30, choke_clip: Some(choke), choke_time: 0.4, action: Action::Death, elapsed: 1.0, ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 30., false, &mut pose);
        assert!(pose.world[root_i].elements[13] < 0.3);
    }

    #[test]
    fn moving_guard_combo_layers_upper_body_over_walk_and_keeps_animated_move_full_body() {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_l_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_r_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.2,0,1]},
                {"name":"bone_ribcage","parent":4,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"bone_l_upperarm","parent":5,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_l_hand","parent":6,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.4,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let thigh_bone = zero_hash::crc_hex("bone_l_thigh");
        let arm_bone = zero_hash::crc_hex("bone_l_upperarm");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, root_ys: [f32; 3], leg_angles: [f32; 3], arm_angles: [f32; 3]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 3,
                "tracks": [root_bone, thigh_bone, arm_bone]
            }));
            for y in root_ys {
                samples.extend([0f32, 0., 0., 1., 0., y, 0.]);
            }
            for a in leg_angles {
                let (s, c) = (a * 0.5).sin_cos();
                samples.extend([s, 0., 0., c, 0., -0.5, 0.]);
            }
            for a in arm_angles {
                let (s, c) = (a * 0.5).sin_cos();
                samples.extend([s, 0., 0., c, 0., 0., 0.]);
            }
        };
        add("pine_sabre_stand_idle", [1.0, 1.0, 1.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
        add("pine_sabre_stand_walkforward", [1.2, 1.4, 1.2], [0.1, 0.6, 0.1], [0.05, 0.05, 0.05]);
        add("pine_sabre_guard_full", [0.65, 0.65, 0.65], [0.0, 0.0, 0.0], [-0.9, -0.9, -0.9]);
        add("pine_sabre_slash_full", [0.55, 0.55, 0.55], [-0.4, -0.4, -0.4], [-1.1, -1.1, -1.1]);
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"pine": {"clips": clips}, "pine_sabre": {"clips": []}}})
                .to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "MaxSpeed": 6.0,
                "weapons": [{
                    "AnimationBank": "sabre",
                    "comboBindings": [{
                        "combo": "abcd5678",
                        "bank": "pine_sabre",
                        "mode": "melee",
                        "stateAnimations": {
                            "IDLE": [],
                            "GUARD": [{"key": "Animation", "name": "guard", "playback": "loop"}],
                            "SLASH": [{"key": "Animation", "name": "slash", "playback": "once"}]
                        },
                        "clipTiming": {
                            "guard": {"bank": "pine", "crc": zero_hash::crc_hex("pine_sabre_guard_full"), "frames": 3, "fps": 10},
                            "slash": {"bank": "pine", "crc": zero_hash::crc_hex("pine_sabre_slash_full"), "frames": 3, "fps": 10}
                        }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "abcd5678": {
                    "states": [
                        {"values": ["IDLE"], "children": []},
                        {"values": ["GUARD"], "children": []},
                        {"values": ["SLASH"], "children": [{"key": "AnimatedMove"}, {"key": "Attack"}]}
                    ],
                    "animations": [
                        {"values": ["guard"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                        {"values": ["slash"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]}
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("guarder", &def, &["pine".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let class = Class { side: String::new(), name: "guarder".into(), model: String::new(), animation, tables };
        let root_i = class.animation.rig.joint("bone_root").unwrap();
        let thigh_i = class.animation.rig.joint("bone_l_thigh").unwrap();
        let hand_i = class.animation.rig.joint("bone_l_hand").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();

        // 1. Stationary GUARD plays full-body guard stance (root y = 0.65).
        player.publish(&class, State { tick: 1, combo: Some(1), ..Default::default() }, &mut pose);
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.world[root_i].elements[13] - 0.65).abs() < 1e-5);
        let guard_arm_offset = 0.2 + 0.3 + 0.4 * 0.9_f64.sin();
        assert!((pose.world[hand_i].elements[13] - (0.65 + guard_arm_offset)).abs() < 1e-5);

        // 2. Walking forward while holding GUARD animates lower-body walk cycle & smoothly interpolates sub-ticks,
        //    while keeping upper body in the guard pose.
        for tick in 2..=8 {
            player.publish(
                &class,
                State { tick, combo: Some(1), velocity: [0., 0., 2.5], ..Default::default() },
                &mut pose,
            );
        }
        player.place_at(&class, 2., false, &mut pose);
        let root_t2 = pose.world[root_i].elements[13];
        let thigh_t2 = pose.world[thigh_i].elements[9];
        player.place_at(&class, 5.5, false, &mut pose);
        let root_t55 = pose.world[root_i].elements[13];
        let thigh_t55 = pose.world[thigh_i].elements[9];
        player.place_at(&class, 6.0, false, &mut pose);
        let root_t6 = pose.world[root_i].elements[13];
        assert!(root_t2 > 1.1 && root_t55 > 1.1, "moving guard follows walk gait ({root_t2}, {root_t55})");
        assert!((thigh_t55 - thigh_t2).abs() > 0.05, "legs advance through walk cycle while guarding");
        assert!((root_t6 - root_t55).abs() > 1e-3, "sub-tick pose interpolates smoothly between ticks");
        assert!(
            (pose.world[hand_i].elements[13] - (root_t6 + guard_arm_offset)).abs() < 1e-5,
            "upper body stays in guard pose relative to moving root"
        );

        // 3. Full-body AnimatedMove combo attack (SLASH) still drives root & legs even while moving.
        player.publish(
            &class,
            State { tick: 9, combo: Some(2), velocity: [0., 0., 2.5], ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 9., false, &mut pose);
        assert!(
            (pose.world[root_i].elements[13] - 0.55).abs() < 1e-5,
            "AnimatedMove attack stays full-body, got root y={}",
            pose.world[root_i].elements[13]
        );

        // 4. A swing turned toward the stick turns the body above the hips by the
        //    published turn, interpolated between ticks; the legs keep their heading.
        let torso_i = class.animation.rig.torso.unwrap();
        let heading = |pose: &Pose| {
            let (h, t) = (&pose.world[hand_i].elements, &pose.world[torso_i].elements);
            (h[12] - t[12]).atan2(h[14] - t[14])
        };
        for (tick, turn) in [(10, 0.0), (11, -0.6), (12, -0.6)] {
            player.publish(&class, State { tick, combo: Some(2), swing_turn: turn, ..Default::default() }, &mut pose);
        }
        player.place_at(&class, 10., false, &mut pose);
        let straight = heading(&pose);
        let thigh = pose.world[thigh_i].elements[12..15].to_vec();
        player.place_at(&class, 10.5, false, &mut pose);
        assert!((heading(&pose) - straight + 0.3).abs() < 1e-9, "half way between ticks");
        player.place_at(&class, 12., false, &mut pose);
        assert!((heading(&pose) - straight + 0.6).abs() < 1e-9, "turned by the published swing");
        assert_eq!(pose.world[thigh_i].elements[12..15].to_vec(), thigh, "legs keep their heading");
    }
}

#[cfg(test)]
mod jump_tests {
    use super::*;
    use serde_json::json as j;
    use crate::animation2::{
        state::{Air, State, Tables},
        Archive, Character,
    };
    use bfe_content::{actor::build_actor, json, zero_hash};

    fn jump_fixture(directional: bool) -> Class {
        let mesh = json::parse(
            r#"{"bones":[{"name":"pivot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let bone = zero_hash::crc_hex("pivot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (suffix, ys) in [
            ("stand_idle", vec![0., 0.]),
            ("stand_turnleft", vec![0., 1., 0.]),
            ("stand_turnright", vec![0., 2., 0.]),
            ("crouch_idle", vec![0., 0.]),
            ("crouch_turnleft", vec![0., 3., 0.]),
            ("crouch_turnright", vec![0., 4., 0.]),
            ("crouchalert_idle_takeknee", vec![-1., -1.]),
            ("crouch_shoot", vec![0., 0.]),
            ("jump", vec![1., 2., 3.]),
            ("jump_left", vec![10., 11., 12.]),
            ("jump_right", vec![20., 21., 22.]),
            ("fall", vec![30., 30.]),
            ("jetpack_hover", vec![50., 52., 50.]),
            ("landsoft", vec![40., 40.]),
            ("diveforward", vec![60., 61., 62., 63., 64., 65., 66., 67., 68.]),
        ] {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("quartz_blade_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": ys.len(),
                "tracks": [bone]
            }));
            for y in ys {
                samples.extend([0f32, 0., 0., 1., 0., y as f32, 0.]);
            }
        }
        let meta = json::parse(
            &serde_json::json!({"fps": 4, "banks": {"quartz": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &serde_json::json!({
                "UseDirectionalJumps": if directional { "1" } else { "0" },
                "weapons": [{"AnimationBank": "blade"}]
            })
            .to_string(),
        )
        .unwrap();
        let sets = json::parse(
            r#"{"set":[
                {"values":["jump_left"],"children":[{"key":"BlendInTime","values":[0.01]},{"key":"BlendOutTime","values":[1.0]}]},
                {"values":["jump_right"],"children":[{"key":"BlendInTime","values":[0.01]},{"key":"BlendOutTime","values":[1.0]}]},
                {"values":["fall"],"children":[{"key":"BlendInTime","values":[1.0]},{"key":"BlendOutTime","values":[0.01]}]},
                {"values":["landsoft"],"children":[{"key":"BlendInTime","values":[0.01]},{"key":"BlendOutTime","values":[0.15]}]}
            ]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "jumper",
            &def,
            &["quartz".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        Class {
            side: String::new(),
            name: "jumper".into(),
            model: String::new(),
            animation,
            tables,
        }
    }

    #[test]
    fn planted_feet_wait_for_each_turn_limit_then_step_past_the_aim() {
        let class = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        for crouch in [false, true] {
            for (sign, limit, step) in [(1., 40.5, "turnleft"), (-1., 22.5, "turnright")] {
                let mut player = Player::default();
                let stance = if crouch { "crouch" } else { "stand" };
                // Aim through the seam at +/- pi, including sparse publications.
                let start = sign * 3.;
                let mut show = |tick, degrees: f64, motion: &str, foot: f64| {
                    let yaw = start + sign * degrees.to_radians();
                    let s = State { tick, yaw: yaw.sin().atan2(yaw.cos()), crouch, ..State::default() };
                    player.publish(&class, s, &mut pose);
                    player.place_at(&class, tick.into(), false, &mut pose);
                    assert_eq!(player.clip_at(&class, tick.into()).unwrap().name, format!("{stance}_{motion}"));
                    let expected = start + sign * foot;
                    let m = pose.world[0].elements;
                    assert!((m[8] - expected.sin()).abs() < 1e-6 && (m[10] - expected.cos()).abs() < 1e-6);
                };
                show(0, 0., "idle", 0.);
                show(3, limit - 0.1, "idle", 0.);
                let angle = limit + 0.1;
                show(6, angle, step, 0.);
                // Two frame intervals at 4 fps. A further small aim adjustment cannot retarget this step.
                let span = angle.to_radians() + 0.2;
                show(21, angle + 5., step, span / 2.);
                show(36, angle + 5., "idle", span);
            }
        }
    }

    #[test]
    fn a_turn_quicker_than_the_steps_drags_the_feet_along() {
        let class = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        for side in [-1., 1.] {
            let mut player = Player::default();
            let mut feet = |tick, degrees: f64| {
                let s = State { tick, yaw: (side * degrees).to_radians(), ..State::default() };
                player.publish(&class, s, &mut pose);
                player.place_at(&class, tick.into(), false, &mut pose);
                let m = pose.world[0].elements;
                side * m[8].atan2(m[10]).to_degrees()
            };
            assert!(feet(0, 0.).abs() < 1e-6);
            assert!((feet(3, 170.) - 98.).abs() < 1e-6);
            // The step still ends a little past the aim it started from.
            let end = 170. + 0.2_f64.to_degrees();
            assert!(((feet(33, 170.) - end + 180.).rem_euclid(360.) - 180.).abs() < 1e-6);
        }
    }

    #[test]
    fn a_shot_over_planted_feet_leaves_them_until_the_aim_passes_the_limit() {
        let class = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        let mut feet = |tick, degrees: f64, action| {
            let s = State { tick, yaw: degrees.to_radians(), crouch: true, action, ..State::default() };
            player.publish(&class, s, &mut pose);
            player.place_at(&class, tick.into(), false, &mut pose);
            let m = pose.world[0].elements;
            m[8].atan2(m[10]).to_degrees()
        };
        assert!(feet(0, 0., Action::None).abs() < 1e-6);
        assert!(feet(3, 30., Action::None).abs() < 1e-6);
        for tick in [6, 9, 12] {
            assert!(feet(tick, 30., Action::Fire).abs() < 1e-6, "{tick}");
        }
        assert!(feet(15, 35., Action::None).abs() < 1e-6);
        // Past the limit they come round under the shots, and stay with the aim they reached.
        assert!((feet(18, 45., Action::Fire) - 16.875).abs() < 1e-6);
        assert!((feet(21, 45., Action::Fire) - 27.421_875).abs() < 1e-6);
        assert!((feet(81, 45., Action::Fire) - 45.).abs() < 1e-6);
        assert!((feet(84, 50., Action::Fire) - 45.).abs() < 1e-6);
    }

    #[test]
    fn planted_crouch_takes_a_knee_until_a_step_stride_or_cut() {
        let class = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        let mut show = |tick, yaw, action, speed, cut| {
            let s = State {
                tick, yaw, action, crouch: true, alert: true, velocity: [0., 0., speed],
                discontinuity: cut, position: [f64::from(u8::from(cut)), 0., 0.], ..State::default()
            };
            player.publish(&class, s, &mut pose);
            let frame = player.clip_at(&class, tick.into()).unwrap();
            (frame.name, frame.action)
        };
        let idle = "crouch_idle";
        let kneel = "crouchalert_idle_takeknee";
        let none = Action::None;
        for t in 0..=60 {
            assert_eq!(show(t, f64::from(t) * 0.003, none, 0., false).0, idle);
        }
        assert_eq!(show(63, 0.2, none, 0., false).0, kneel);
        assert_eq!(show(66, 0.2, Action::Fire, 0., false), (kneel, "crouch_shoot"));
        assert_eq!(show(90, 0.2, none, 0., false).0, kneel);
        assert_eq!(show(93, 0.9, none, 0., false).0, "crouch_turnleft");
        assert_eq!(show(123, 0.9, none, 0., false).0, idle);
        assert_eq!(show(160, 0.9, none, 0., false).0, idle);
        assert_eq!(show(190, 0.9, none, 0., false).0, kneel);
        show(191, 0.9, none, 2., false);
        assert_eq!(show(192, 0.9, none, 0., false).0, idle);
        assert_eq!(show(260, 0.9, none, 0., false).0, kneel);
        assert_eq!(show(261, -1., none, 0., true).0, idle);
    }

    #[test]
    fn a_roll_plays_its_dive_at_the_authored_speed_through_the_movement_window() {
        // A 9-key dive at 4 keys a second lasts 2 s; the movement window closes
        // three quarters in (1.5 s). The dive is not squeezed into the window.
        let class = jump_fixture(true);
        let rolling = |seconds: f64| State {
            roll: Some(crate::animation2::state::Direction::Forward),
            phase_time: Some(seconds),
            roll_seconds: Some(1.5),
            ..Default::default()
        };
        for seconds in [0.5, 1.5] {
            let sample = class.tables.sample(&class.animation, &rolling(seconds), 0.);
            assert_eq!(sample.motion.base, class.animation.named_clip("quartz_blade_diveforward"));
            assert!((sample.motion_time - seconds).abs() < 1e-12, "{} at {seconds}", sample.motion_time);
        }
    }

    #[test]
    fn directional_jump_latches_on_takeoff_rolls_to_fall_and_blends_crisply_to_landing() {
        let class = jump_fixture(true);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();

        // Take off moving left (+X at yaw=0) above the 2.0 m/s threshold.
        player.publish(
            &class,
            State {
                tick: 1,
                air: Air::Jump,
                velocity: [5., 8., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.world[0].elements[13] - 10.).abs() < 1e-6);

        // Reverse velocity mid-air to right (-X): must stay on jump_left, not flip to jump_right.
        player.publish(
            &class,
            State {
                tick: 16,
                air: Air::Jump,
                velocity: [-5., 3., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 16., false, &mut pose);
        assert!((pose.world[0].elements[13] - 11.).abs() < 1e-6);

        // After clip duration (0.5 s at 4 fps = 30 ticks), rolls over to fall (blend=min(1.0, 1.0)=1.0).
        player.publish(
            &class,
            State {
                tick: 32,
                air: Air::Jump,
                velocity: [-5., -4., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        assert!((player.blend - 1.0).abs() < 1e-9);

        // Touch down directly from jump_left -> landsoft uses min(1.0, 0.01) = 0.01s, not 1.0s.
        let mut quick = Player::default();
        let mut quick_pose = arena.slot(0, 1);
        quick.publish(
            &class,
            State {
                tick: 1,
                air: Air::Jump,
                velocity: [5., 8., 0.],
                ..Default::default()
            },
            &mut quick_pose,
        );
        quick.publish(
            &class,
            State {
                tick: 10,
                air: Air::Land,
                velocity: [0., 0., 0.],
                ..Default::default()
            },
            &mut quick_pose,
        );
        assert!((quick.blend - 0.01).abs() < 1e-9);
    }

    #[test]
    fn a_jump_off_the_ground_draws_its_crouch_there_and_rises_onto_the_path_by_the_top() {
        // Invented flight: grounded at y 0 to tick 3, then a launch at 11 m/s under 18 m/s^2 that has already moved
        // for one tick at the jump's first tick (4), as our simulation launches.
        let class = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        let flight = |n: u32| {
            let t = f64::from(n.saturating_sub(3)) / 60.;
            (11. * t - 9. * t * t, 11. - 18. * t)
        };
        for n in 1..=3 {
            player.publish(&class, State { tick: n, ..Default::default() }, &mut pose);
        }
        let mut drawn = Vec::new();
        for n in 4..=60 {
            let (y, vy) = flight(n);
            player.publish(&class, State { tick: n, air: Air::Jump, position: [0., y, 0.], velocity: [0., vy, 0.], ..Default::default() }, &mut pose);
            let state = player.state_at(f64::from(n));
            drawn.push((n, y, player.take_off_height(f64::from(n), &state)));
        }
        // The clip's crouch (its first three ticks) is drawn on the ground the body left.
        for &(n, y, d) in &drawn[..3] {
            assert_eq!(d, Some(0.), "tick {n}: drawn {d:?}, the simulation at {y:.3}");
        }
        // Then the body rises behind the simulation's path, never down, and is on it from the top of the jump.
        let mut last = 0.;
        for &(n, y, d) in &drawn[3..] {
            let (_, vy) = flight(n);
            match d {
                Some(h) => {
                    assert!(vy > 0. && h <= y + 1e-9 && h >= last - 1e-9, "tick {n}: drawn {h:.3}, simulation {y:.3}");
                    last = h;
                }
                None => assert!(vy <= 0.05, "tick {n}: the simulation still rises at {vy:.2} m/s"),
            }
        }
        assert!(drawn.iter().any(|&(_, y, d)| d.is_some_and(|h| y - h > 0.2)), "the rise is drawn behind the path");
        // A second jump starts in the air, and a jump begun while falling never left the ground: neither is held.
        player.publish(&class, State { tick: 61, air: Air::Jump, jump_count: 1, position: [0., 3., 0.], velocity: [0., 11., 0.], ..Default::default() }, &mut pose);
        assert_eq!(player.take_off_height(61., &player.state_at(61.)), None);
        let mut falling = Player::default();
        falling.publish(&class, State { tick: 1, air: Air::Fall, position: [0., 5., 0.], ..Default::default() }, &mut pose);
        falling.publish(&class, State { tick: 2, air: Air::Jump, position: [0., 5., 0.], velocity: [0., 11., 0.], ..Default::default() }, &mut pose);
        assert_eq!(falling.take_off_height(2., &falling.state_at(2.)), None);
    }

    #[test]
    fn a_clip_that_replaced_the_last_within_a_tick_is_drawn_at_once_between_the_publications() {
        // The fixture's one joint stands at the clip's height: 0 in the idle, 10 at the side jump's start (its blend
        // 0.01 s, shorter than a tick); the fall blends in over 1 s.
        let class = jump_fixture(true);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        let height = |player: &mut Player, pose: &mut Pose, tick: f64| {
            player.place_at(&class, tick, false, pose);
            pose.model_space[0].elements[13]
        };
        player.publish(&class, State { tick: 1, ..Default::default() }, &mut pose);
        player.publish(&class, State { tick: 2, air: Air::Jump, jump_count: 1, velocity: [5., 8., 0.], ..Default::default() }, &mut pose);
        let start = height(&mut player, &mut pose, 2.);
        let expected = 10. + 4. / 60.;
        assert!((start - expected).abs() < 1e-6, "the jump's first pose: {start}");
        // Every frame drawn between the two publications shows the new clip, as the game starts it with the next
        // frame after the update that asked for it; before, these frames faded the idle into the crouch.
        for tick in [1.25, 1.5, 1.75] {
            let drawn = height(&mut player, &mut pose, tick);
            assert!((drawn - start).abs() < 1e-6, "tick {tick}: drawn {drawn}, the new clip's pose {start}");
            assert_eq!(player.clip_at(&class, tick).unwrap().name, "jump_left");
        }
        assert!(height(&mut player, &mut pose, 1.).abs() < 1e-6, "the idle is still drawn at its own tick");
        // A clip that blends in over longer than a tick is still drawn between its publications.
        player.publish(&class, State { tick: 3, air: Air::Jump, jump_count: 1, velocity: [5., 7.7, 0.], ..Default::default() }, &mut pose);
        player.publish(&class, State { tick: 4, air: Air::Fall, velocity: [5., -1., 0.], ..Default::default() }, &mut pose);
        let (a, b) = (height(&mut player, &mut pose, 3.), height(&mut player, &mut pose, 4.));
        let mid = height(&mut player, &mut pose, 3.5);
        assert!((a - b).abs() > 1e-4 && (mid - (a + b) / 2.).abs() < 1e-6, "between {a} and {b}: {mid}");
        assert_eq!(player.clip_at(&class, 3.5).unwrap().name, "jump_left");
    }

    // Two direction keys held: the game takes the side flip for equal parts. Leaving the ground backward and to
    // the left at equal speeds, and on a Force double jump with forward and left held (the keys set 0.71 x MaxSpeed
    // forward and 0.71 x MaxStrafeSpeed to the left: equal keys, though the forward speed is the larger).
    #[test]
    fn two_direction_keys_take_the_side_flip_on_the_jump_and_on_the_double_jump() {
        let class = jump_fixture(true);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut p = Player::default();
        p.publish(&class, State { tick: 1, air: Air::Jump, jump_count: 1, velocity: [4.95, 8., -4.95], ..Default::default() }, &mut pose);
        assert_eq!(p.clip_at(&class, 1.).unwrap().name, "jump_left");
        // The fixture class gives no speeds: the class defaults, MaxSpeed 9 and MaxStrafeSpeed 7.
        let key = std::f64::consts::FRAC_1_SQRT_2;
        let mut p = Player::default();
        p.publish(&class, State { tick: 1, air: Air::Jump, jump_count: 1, velocity: [0., 8., 9.], ..Default::default() }, &mut pose);
        p.publish(&class, State { tick: 12, air: Air::Jump, jump_count: 2, velocity: [key * 7., 12., key * 9.], ..Default::default() }, &mut pose);
        assert_eq!(p.clip_at(&class, 12.).unwrap().name, "jump_left");
        // One key, forward: the forward clip, as before.
        let mut p = Player::default();
        p.publish(&class, State { tick: 1, air: Air::Jump, jump_count: 1, velocity: [0., 8., 9.], ..Default::default() }, &mut pose);
        p.publish(&class, State { tick: 12, air: Air::Jump, jump_count: 2, velocity: [0., 12., 9.], ..Default::default() }, &mut pose);
        assert_ne!(p.clip_at(&class, 12.).unwrap().name, "jump_left");
    }

    #[test]
    fn disabled_directional_jumps_always_select_neutral_jump_and_double_jump_restarts() {
        let disabled = jump_fixture(false);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        player.publish(
            &disabled,
            State {
                tick: 1,
                air: Air::Jump,
                velocity: [6., 8., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&disabled, 1., false, &mut pose);
        assert!((pose.world[0].elements[13] - 1.).abs() < 1e-6);

        // With directional jumps enabled, a jump_count bump while moving right switches to jump_right.
        let enabled = jump_fixture(true);
        let mut p = Player::default();
        p.publish(
            &enabled,
            State {
                tick: 1,
                air: Air::Jump,
                jump_count: 1,
                velocity: [5., 8., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        p.publish(
            &enabled,
            State {
                tick: 12,
                air: Air::Jump,
                jump_count: 2,
                velocity: [-5., 12., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        p.place_at(&enabled, 12., false, &mut pose);
        assert!((pose.world[0].elements[13] - (20. + 4. / 60.)).abs() < 1e-6);
    }

    #[test]
    fn jet_air_phase_selects_looping_hover_clip_instead_of_fall() {
        let class = jump_fixture(true);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        player.publish(
            &class,
            State {
                tick: 1,
                air: Air::Jet,
                phase_time: Some(0.0),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.world[0].elements[13] - 50.).abs() < 1e-6);

        // Looping wraps past clip duration (0.5s at 4 fps, 3 frames) back through the midpoint (52).
        player.publish(
            &class,
            State {
                tick: 46,
                air: Air::Jet,
                phase_time: Some(0.75),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 46., false, &mut pose);
        assert!((pose.world[0].elements[13] - 52.).abs() < 1e-6);
    }

    #[test]
    fn tumble_phases_select_clips_rotate_root_smoothly_and_rest_dead() {
        use crate::animation2::state::{TumblePhase, TumblePose};
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.3,0,1]},
                {"name":"bone_head","parent":2,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.4,0,1]},
                {"name":"hp_weapons","parent":2,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, ys: &[f32]| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": ys.len(),
                "tracks": [root_bone]
            }));
            for &y in ys {
                samples.extend([0f32, 0., 0., 1., 0., y, 0.]);
            }
        };
        add("ash_rifle_stand_idle", &[1.0, 1.0]);
        add("ash_rifle_thrown_flyingback", &[1.6]);
        add("ash_rifle_thrown_flail", &[1.3, 1.35, 1.3]);
        add("ash_rifle_thrown_tumbleback", &[0.45, 0.50, 0.45]);
        add("ash_rifle_thrown_bouncebacksoft", &[0.35]);
        add("ash_rifle_thrown_landbacksoft", &[0.12]);
        add("ash_rifle_stand_getupback", &[0.12, 0.55, 1.0]);
        add("ash_rifle_thrown_restbacksoft", &[0.11]);
        let meta = json::parse(&j!({"fps": 10, "banks": {"ash": {"clips": clips}}}).to_string())
            .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 5.0, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        let sets = json::parse(
            &j!({"s": [
                {"values": ["thrown_flyingback"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["thrown_flail"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}, {"key": "Loop", "values": [1.0]}]},
                {"values": ["thrown_tumbleback"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}, {"key": "Loop", "values": [1.0]}]},
                {"values": ["thrown_bouncebacksoft"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["thrown_landbacksoft"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["stand_getupback"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["thrown_restbacksoft"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]}
            ]})
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("victim", &def, &["ash".into()], &actor, &archive, &archive).unwrap();
        assert!(animation.rig.root.is_some());
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "victim".into(), model: String::new(), animation, tables };
        let root_i = class.animation.rig.root.unwrap();
        let head_i = class.animation.rig.joint("bone_head").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // 1. Thrown (flyingback <= 0.3s) with horizontal-axis somersault angle advancing across ticks.
        let pose_at = |phase, front, bounce, elapsed, angle| Some(TumblePose {
            phase,
            front,
            bounce,
            fly_dir: 1,
            elapsed,
            angle,
            heading: 0.,
        });
        player.publish(
            &class,
            State {
                tick: 1,
                velocity: [0., 3., -10.],
                tumble: pose_at(TumblePhase::Thrown, false, false, 0.1, 0.0),
                ..Default::default()
            },
            &mut pose,
        );
        player.publish(
            &class,
            State {
                tick: 2,
                velocity: [0., 2.7, -9.9],
                tumble: pose_at(TumblePhase::Thrown, false, false, 0.12, 1.0),
                ..Default::default()
            },
            &mut pose,
        );
        // Sample at fractional tick 1.5 (120+ Hz display) -> head rotates smoothly partway around pelvis!
        player.place_at(&class, 1.0, false, &mut pose);
        let head_y0 = pose.world[head_i].elements[13];
        player.place_at(&class, 1.5, false, &mut pose);
        let head_y_mid = pose.world[head_i].elements[13];
        player.place_at(&class, 2.0, false, &mut pose);
        let head_y1 = pose.world[head_i].elements[13];
        assert!(
            head_y0 > head_y_mid && head_y_mid > head_y1,
            "bone_root somersault interpolates smoothly at fractional display ticks: {head_y0} -> {head_y_mid} -> {head_y1}"
        );
        // 2. Thrown > 0.3s switches to flail (root_y = 1.3 vs flyingback 1.6).
        player.publish(
            &class,
            State {
                tick: 3,
                velocity: [0., 0., -9.],
                tumble: pose_at(TumblePhase::Thrown, false, false, 0.4, 0.0),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        assert!((pose.world[root_i].elements[13] - 1.3).abs() < 1e-4);
        // 3. Tumble -> Landed (bounce vs land) -> GetUp -> RestDead.
        for (tick, phase, bounce, elapsed, expect_y) in [
            (4, TumblePhase::Tumble, false, 0.0, 0.45),
            (5, TumblePhase::Landed, true, 0.0, 0.35),
            (6, TumblePhase::Landed, false, 0.0, 0.12),
            (7, TumblePhase::GetUp, false, 0.2, 1.0),
            (8, TumblePhase::RestDead, false, 0.1, 0.11),
        ] {
            let action = if phase == TumblePhase::RestDead { Action::Death } else { Action::None };
            player.publish(
                &class,
                State {
                    tick,
                    action,
                    tumble: pose_at(phase, false, bounce, elapsed, 0.0),
                    ..Default::default()
                },
                &mut pose,
            );
            player.place_at(&class, tick as f64, false, &mut pose);
            assert!(
                (pose.world[root_i].elements[13] - expect_y).abs() < 0.06,
                "phase {phase:?} bounce={bounce} expected root_y~{expect_y}, got {}",
                pose.world[root_i].elements[13]
            );
        }
        assert_eq!(player.fallback_deaths, 0, "RestDead uses authored thrown_rest clip, not generic fallback");
    }

    #[test]
    fn clip_at_tracks_active_clip_interpolated_time_and_blend_duration() {
        let class = jump_fixture(true);
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        player.publish(
            &class,
            State {
                tick: 1,
                air: Air::Jump,
                jump_count: 1,
                velocity: [5., 8., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        player.publish(
            &class,
            State {
                tick: 2,
                air: Air::Jump,
                jump_count: 1,
                velocity: [5., 7., 0.],
                ..Default::default()
            },
            &mut pose,
        );
        let mid = player.clip_at(&class, 1.5).unwrap();
        assert_eq!(mid.name, "jump_left");
        assert!((mid.time - (0.5 / 60.)).abs() < 1e-9);
        assert_eq!(mid.rate, 1.0);

        // Landing from jump_left uses min(1.0, 0.01) = 0.01s blend, never 1.0s.
        player.publish(
            &class,
            State {
                tick: 3,
                air: Air::Land,
                elapsed: 0.0,
                ..Default::default()
            },
            &mut pose,
        );
        let land = player.clip_at(&class, 3.0).unwrap();
        assert_eq!(land.name, "landsoft");
        assert!((land.blend - 0.01).abs() < 1e-9);
    }

    fn spine_aim_fixture() -> Class {
        let bone = |name: &str, parent: i32, y: f64, z: f64| {
            serde_json::json!({
                "name": name,
                "parent": parent,
                "local": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,y,z,1]
            })
        };
        let mesh = json::parse(
            &serde_json::json!({
                "attach": "hp_weapons",
                "bones": [
                    bone("DummyRoot", -1, 0.0, 0.0),
                    bone("bone_pelvis", 0, 1.0, 0.0),
                    bone("bone_a_spine", 1, 0.1, 0.0),
                    bone("bone_b_spine", 2, 0.15, 0.0),
                    bone("bone_ribcage", 3, 0.2, 0.0),
                    bone("bone_head", 4, 0.35, 0.0),
                    bone("hp_weapons", 4, -0.05, 0.45)
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let rib = zero_hash::crc_hex("bone_ribcage");
        let wep = zero_hash::crc_hex("hp_weapons");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        // Level forward weapon grip for idle, hover, shoot; overhead grip for fall/jump.
        for (suffix, wep_y) in [
            ("stand_idle_full", -0.05f32),
            ("jetpack_hover", -0.05),
            ("stand_shoot_full", 0.05),
            ("jump", 0.55),
            ("fall", 0.55),
        ] {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("quartz_carbine_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [rib, wep]
            }));
            for _ in 0..2 {
                samples.extend([0f32, 0., 0., 1., 0., 0.2, 0.]);
            }
            for _ in 0..2 {
                samples.extend([0f32, 0., 0., 1., 0., wep_y, 0.45]);
            }
        }
        let meta = json::parse(
            &serde_json::json!({"fps": 30, "banks": {"quartz": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"carbine"}]}"#).unwrap();
        let sets = json::parse(
            r#"{"set":[
                {"values":["jetpack_hover"],"children":[
                    {"key":"Loop","values":[1.0]},
                    {"key":"AimType","values":["Torso"]},
                    {"key":"BlendInTime","values":[0.15]},
                    {"key":"BlendOutTime","values":[0.25]}
                ]},
                {"values":["stand_shoot_upper"],"children":[
                    {"key":"AimType","values":["Torso"]},
                    {"key":"BlendInTime","values":[0.02]},
                    {"key":"BlendOutTime","values":[0.02]}
                ]},
                {"values":["stand_shoot_lower"],"children":[
                    {"key":"BlendInTime","values":[0.5]},
                    {"key":"BlendOutTime","values":[0.5]}
                ]},
                {"values":["jump"],"children":[
                    {"key":"BlendInTime","values":[0.01]},
                    {"key":"BlendOutTime","values":[1.0]}
                ]},
                {"values":["fall"],"children":[
                    {"key":"Loop","values":[1.0]},
                    {"key":"BlendInTime","values":[1.0]},
                    {"key":"BlendOutTime","values":[0.01]}
                ]}
            ]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "hoverer",
            &def,
            &["quartz".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        Class {
            side: String::new(),
            name: "hoverer".into(),
            model: String::new(),
            animation,
            tables,
        }
    }

    #[test]
    fn strafing_with_lateral_clip_uses_lateral_step_without_turning_body_and_keeps_gun_on_aim() {
        let bone = |name: &str, parent: i32, y: f64, z: f64| {
            serde_json::json!({
                "name": name,
                "parent": parent,
                "local": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,y,z,1]
            })
        };
        let mesh = json::parse(
            &serde_json::json!({
                "attach": "hp_weapons",
                "bones": [
                    bone("DummyRoot", -1, 0.0, 0.0),
                    bone("bone_pelvis", 0, 1.0, 0.0),
                    bone("bone_l_thigh", 1, -0.1, 0.0),
                    bone("bone_r_thigh", 1, -0.1, 0.0),
                    bone("bone_a_spine", 1, 0.1, 0.0),
                    bone("bone_b_spine", 4, 0.15, 0.0),
                    bone("bone_ribcage", 5, 0.2, 0.0),
                    bone("bone_head", 6, 0.35, 0.0),
                    bone("hp_weapons", 6, -0.05, 0.45)
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let root = zero_hash::crc_hex("DummyRoot");
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let rib = zero_hash::crc_hex("bone_ribcage");
        let wep = zero_hash::crc_hex("hp_weapons");
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let mut samples = Vec::<f32>::new();
        let mut clips = Vec::new();
        let mut add_stride = |suffix: &str, dx: f32, dz: f32| {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("quartz_rifle_{suffix}")),
                "flags": 1,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [&root, &thigh, &rib, &wep]
            }));
            samples.extend([0., 0., 0., 1., 0., 0., 0.]);
            samples.extend([0., 0., 0., 1., dx, 0., dz]);
            samples.extend([0., 0., 0., 1., 0., -0.1, 0.]);
            samples.extend([q, 0., 0., q, 0., -0.1, 0.]);
            for _ in 0..2 {
                samples.extend([0., 0., 0., 1., 0., 0.2, 0.]);
            }
            for _ in 0..2 {
                samples.extend([0., 0., 0., 1., 0., -0.05, 0.45]);
            }
        };
        add_stride("stand_idle_full", 0.0, 0.0);
        add_stride("stand_runforward_full", 0.0, 0.6);
        add_stride("stand_runbackward_full", 0.0, -0.5);
        add_stride("stand_walkleft_full", 0.4, 0.0);
        add_stride("stand_walkright_full", -0.4, 0.0);
        let mut add_upper = |suffix: &str| {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("quartz_rifle_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": 2,
                "tracks": [&rib, &wep]
            }));
            for _ in 0..2 {
                samples.extend([0., 0., 0., 1., 0., 0.2, 0.]);
            }
            for _ in 0..2 {
                samples.extend([0., 0., 0., 1., 0., -0.05, 0.45]);
            }
        };
        add_upper("standalert_walkleft_upper");
        add_upper("stand_shoot_full");

        let meta = json::parse(
            &serde_json::json!({"fps": 10, "banks": {"quartz": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"MaxSpeed":6.5,"MaxStrafeSpeed":4.5,"weapons":[{"AnimationBank":"rifle"}]}"#).unwrap();
        let sets = json::parse(
            r#"{"set":[
                {"values":["stand_walkleft_lower"],"children":[{"key":"Loop","values":[1.0]}]},
                {"values":["stand_walkleft_upper"],"children":[{"key":"AimType","values":["Head"]}]},
                {"values":["standalert_walkleft_upper"],"children":[{"key":"AimType","values":["Torso"]}]},
                {"values":["stand_shoot_upper"],"children":[{"key":"AimType","values":["Torso"]},{"key":"BlendInTime","values":[0.0]},{"key":"BlendOutTime","values":[0.0]}]}
            ]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "strafer",
            &def,
            &["quartz".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "strafer".into(), model: String::new(), animation, tables };
        let rig = &class.animation.rig;
        let pelvis = rig.joint("bone_pelvis").unwrap();
        let rib_i = rig.joint("bone_ribcage").unwrap();
        let wep_i = rig.joint("hp_weapons").unwrap();

        for yaw in [0.0_f64, 1.1, -1.7] {
            let (sy, cy) = yaw.sin_cos();
            for (side, want_clip) in [(1.0_f64, "stand_walkleft"), (-1.0_f64, "stand_walkright")] {
                for (alert, action, pitch) in [(false, Action::None, 0.0), (true, Action::Fire, 0.35)] {
                    let mut arena = Arena::new(1, rig.joints.len()).unwrap();
                    let mut pose = arena.slot(0, rig.joints.len());
                    let mut player = Player::default();
                    let velocity = [side * 4.5 * cy, 0.0, -side * 4.5 * sy];
                    for tick in 1..=60 {
                        player.publish(
                            &class,
                            State { tick, yaw, pitch, alert, action, velocity, ..Default::default() },
                            &mut pose,
                        );
                    }
                    player.place_at(&class, 60., false, &mut pose);
                    assert_eq!(player.clip_at(&class, 60.).unwrap().name, want_clip);
                    // Body/pelvis must not turn sideways when a lateral step animation plays.
                    let pe = &pose.world[pelvis].elements;
                    let pelvis_err = (pe[8].atan2(pe[10]) - yaw).sin().atan2((pe[8].atan2(pe[10]) - yaw).cos());
                    assert!(pelvis_err.abs() < 1e-6, "pelvis turned {pelvis_err} rad at yaw={yaw} side={side}");
                    // Chest and gun must point straight down the aim (yaw and pitch).
                    let want_fwd = [sy * pitch.cos(), pitch.sin(), cy * pitch.cos()];
                    for (label, joint) in [("ribcage", rib_i), ("weapon", wep_i)] {
                        let e = &pose.world[joint].elements;
                        let err = ((e[8] - want_fwd[0]).powi(2) + (e[9] - want_fwd[1]).powi(2) + (e[10] - want_fwd[2]).powi(2)).sqrt();
                        assert!(err < 1e-5, "{label} off aim by {err} at yaw={yaw} pitch={pitch} side={side}");
                    }
                }
            }
        }
    }

    #[test]
    fn diagonals_and_fallback_strafes_keep_gun_on_aim_while_shooting_and_pitching() {
        let class = spine_aim_fixture();
        let rig = &class.animation.rig;
        for (yaw, pitch, local_vel) in [
            (0.0_f64, 0.0_f64, [6.0, 0.0, 0.1]),
            (0.7, 0.4, [6.0, 0.0, 0.1]),
            (-1.2, -0.35, [-4.0, 0.0, 4.0]),
            (1.5, 0.45, [4.0, 0.0, 4.0]),
        ] {
            let (sy, cy) = yaw.sin_cos();
            let velocity = [
                local_vel[0] * cy + local_vel[2] * sy,
                0.0,
                local_vel[2] * cy - local_vel[0] * sy,
            ];
            let mut arena = Arena::new(1, rig.joints.len()).unwrap();
            let mut pose = arena.slot(0, rig.joints.len());
            let mut player = Player::default();
            for tick in 1..200 {
                let state = State { tick, yaw, pitch, action: Action::Fire, velocity, ..Default::default() };
                player.publish(&class, state, &mut pose);
            }
            player.place_at(&class, 199., false, &mut pose);
            // Chest (4) and weapon (6) must point straight down the aim even while pitching and strafing.
            let want_fwd = [sy * pitch.cos(), pitch.sin(), cy * pitch.cos()];
            for joint in [4usize, 6] {
                let e = &pose.world[joint].elements;
                let err = ((e[8] - want_fwd[0]).powi(2) + (e[9] - want_fwd[1]).powi(2) + (e[10] - want_fwd[2]).powi(2)).sqrt();
                assert!(err < 1e-4, "joint {joint} off aim by {err} at yaw={yaw} pitch={pitch}");
            }
            if pitch == 0.0 && yaw == 0.0 {
                // Hips at 72 deg; spine distributes full counter-turn (1/8, 3/8, 4/8 -> 63, 36, 0 deg).
                let faces = |joint: usize| {
                    let e = &pose.world[joint].elements;
                    e[8].atan2(e[10]).to_degrees()
                };
                for (joint, want) in [(1, 72.), (2, 63.), (3, 36.), (4, 0.)] {
                    assert!((faces(joint).abs() - want).abs() < 0.5, "joint {joint}: {} for {want}", faces(joint));
                }
            }
        }
    }

    #[test]
    fn reload_through_player_tracks_scaled_clip_progress_and_rate() {
        let bone = zero_hash::crc_hex("bone_root");
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let mut samples = Vec::<f32>::new();
        let mut clips = Vec::new();
        // Idle (2 frames) and 1.0 s reload (11 frames at 10 fps) whose root rises linearly from y=1 to y=2.
        clips.push(j!({"crc": zero_hash::crc_hex("oak_rifle_stand_idle"), "flags": 0, "offset": 0, "frames": 2, "tracks": [&bone]}));
        samples.extend([0., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 0., 1., 0.]);
        clips.push(j!({"crc": zero_hash::crc_hex("oak_rifle_stand_reload"), "flags": 0, "offset": samples.len(), "frames": 11, "tracks": [&bone]}));
        for f in 0..11 {
            samples.extend([0f32, 0., 0., 1., 0., 1. + f as f32 * 0.1, 0.]);
        }
        let meta = json::parse(&j!({"fps": 10, "banks": {"oak": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({"weapons": [
                {"AnimationBank": "rifle", "ReloadTime": 2.0},
                {"AnimationBank": "rifle", "ReloadTime": 0.5}
            ]})
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("reloader", &def, &["oak".into()], &build_actor(&mesh, &[]).unwrap(), &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "reloader".into(), model: String::new(), animation, tables };
        let root_i = class.animation.rig.joint("bone_root").unwrap();
        for (weapon, reload_time, want_rate) in [(0, 2.0, 0.5), (1, 0.5, 2.0)] {
            let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
            let mut pose = arena.slot(0, class.animation.rig.joints.len());
            let mut player = Player::default();
            let mid = reload_time * 0.5;
            player.publish(
                &class,
                State { tick: 1, weapon, action: Action::Reload, elapsed: mid, ..Default::default() },
                &mut pose,
            );
            player.place_at(&class, 1., false, &mut pose);
            let frame = player.clip_at(&class, 1.).unwrap();
            assert!((frame.rate - want_rate).abs() < 1e-9, "weapon {weapon}: rate {}", frame.rate);
            assert!((frame.time - 0.5).abs() < 1e-9, "weapon {weapon}: time {}", frame.time);
            assert!((pose.world[root_i].elements[13] - 1.5).abs() < 1e-5, "weapon {weapon}: midpoint y");
        }
    }

    #[test]
    fn hover_and_fire_distribute_torso_pitch_across_three_spine_bones_and_clamp() {
        let class = spine_aim_fixture();
        let rig = &class.animation.rig;
        assert_eq!(rig.spine, [Some(2), Some(3), Some(4)]);
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();

        // Hovering with pitch=+0.4 rad splits 1/8, 3/8, 4/8 across a_spine, b_spine, ribcage.
        let pitch = 0.4;
        player.publish(
            &class,
            State {
                tick: 1,
                air: Air::Jet,
                pitch,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        let elev = |pose: &Pose, joint: usize| {
            let e = &pose.world[joint].elements;
            e[9].atan2(e[10])
        };
        assert!((elev(&pose, 2) - pitch * 0.125).abs() < 1e-6);
        assert!((elev(&pose, 3) - pitch * 0.500).abs() < 1e-6);
        assert!((elev(&pose, 4) - pitch).abs() < 1e-6);
        assert!((elev(&pose, 6) - pitch).abs() < 1e-6);
        assert!(pose.world[6].elements[13] < pose.world[5].elements[13]);

        // Firing while hovering layers stand_shoot on upper body and preserves exact aim alignment.
        player.publish(
            &class,
            State {
                tick: 2,
                air: Air::Jet,
                action: Action::Fire,
                pitch: -0.35,
                elapsed: 0.0,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 2., false, &mut pose);
        let frame = player.clip_at(&class, 2.).unwrap();
        assert_eq!(frame.name, "jetpack_hover");
        assert_eq!(frame.action, "stand_shoot");
        assert!((elev(&pose, 6) - (-0.35)).abs() < 1e-6);

        // Extreme pitch clamps at +/-0.7 * pi/2.
        player.publish(
            &class,
            State {
                tick: 3,
                air: Air::Jet,
                pitch: 1.5,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        assert!((elev(&pose, 6) - MAX_AIM_PITCH).abs() < 1e-6);
    }

    #[test]
    fn jump_and_fall_without_aim_type_suppress_torso_pitch_and_blend_into_hover() {
        let class = spine_aim_fixture();
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();
        let elev = |pose: &Pose| {
            let e = &pose.world[6].elements;
            e[9].atan2(e[10])
        };

        // Fall and jump have no AimType in the animation set -> zero torso tilt.
        player.publish(
            &class,
            State {
                tick: 1,
                air: Air::Fall,
                pitch: 0.6,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        assert!(elev(&pose).abs() < 1e-6);

        player.publish(
            &class,
            State {
                tick: 2,
                air: Air::Jump,
                pitch: 0.6,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 2., false, &mut pose);
        assert!(elev(&pose).abs() < 1e-6);

        // Entering jetpack_hover from jump blends aim_weight smoothly over 0.15s (9 ticks).
        player.publish(
            &class,
            State {
                tick: 3,
                air: Air::Jet,
                pitch: 0.6,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        let first_step = elev(&pose);
        assert!(first_step > 0.0 && first_step < 0.2, "got {first_step}");

        // After 0.15s (tick 2 + 9 = 11), full torso pitch is active.
        player.publish(
            &class,
            State {
                tick: 12,
                air: Air::Jet,
                pitch: 0.6,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 12., false, &mut pose);
        assert!((elev(&pose) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn tumble_overwrites_root_rotation_and_airborne_death_rests_without_spin() {
        use crate::animation2::state::{TumblePhase, TumblePose};
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_head","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.5,0,1]},
                {"name":"hp_weapons","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        // Give thrown_flyingback a non-identity 90 deg Y root rotation so premultiply != overwrite.
        let s45 = std::f32::consts::FRAC_1_SQRT_2;
        let mut add = |name: &str, q: [f32; 4], y: f32| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 1,
                "tracks": [root_bone]
            }));
            samples.extend([q[0], q[1], q[2], q[3], 0., y, 0.]);
        };
        add("birch_rifle_stand_idle", [0., 0., 0., 1.], 1.0);
        add("birch_rifle_thrown_flyingback", [0., s45, 0., s45], 1.5);
        add("birch_rifle_thrown_flail", [0., 0., 0., 1.], 1.3);
        add("birch_rifle_thrown_restbacksoft", [0., 0., 0., 1.], 0.12);
        let meta = json::parse(&j!({"fps": 10, "banks": {"birch": {"clips": clips}}}).to_string())
            .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 5.0, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        let sets = json::parse(
            &j!({"s": [
                {"values": ["thrown_flyingback"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["thrown_flail"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]},
                {"values": ["thrown_restbacksoft"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.0]}]}
            ]})
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("victim", &def, &["birch".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "victim".into(), model: String::new(), animation, tables };
        let root_i = class.animation.rig.root.unwrap();
        let head_i = class.animation.rig.joint("bone_head").unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // 1. Overwrite (not premultiply): velocity along -Z => pure X rotation by +pi/2.
        // If premultiplied with clip's 90 deg Y, root world column 0 (X axis) would point along -Z instead of +X!
        player.publish(
            &class,
            State {
                tick: 1,
                velocity: [0., 2., -10.],
                tumble: Some(TumblePose {
                    phase: TumblePhase::Thrown,
                    front: false,
                    bounce: false,
                    fly_dir: 1,
                    elapsed: 0.1,
                    angle: std::f64::consts::FRAC_PI_2,
                    heading: 0.,
                }),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        // Pure X rotation leaves X-axis basis vector (1, 0, 0) intact; premultiply with 90 deg Y would yield (0, 0, -1).
        let rx = pose.world[root_i].elements[0];
        let rz = pose.world[root_i].elements[2];
        assert!(
            (rx - 1.0).abs() < 1e-5 && rz.abs() < 1e-5,
            "tumble spin must overwrite bone_root local rotation, not premultiply: col0=({rx}, {}, {rz})",
            pose.world[root_i].elements[1]
        );
        // 2. Death while airborne Thrown still plays thrown_flyingback with somersault spin;
        //    once settled into RestDead it selects thrown_restbacksoft (root_y = 0.12) with ZERO spin.
        player.publish(
            &class,
            State {
                tick: 2,
                action: Action::Death,
                velocity: [0., 2., -10.],
                tumble: Some(TumblePose {
                    phase: TumblePhase::Thrown,
                    front: false,
                    bounce: false,
                    fly_dir: 1,
                    elapsed: 0.1,
                    angle: std::f64::consts::FRAC_PI_2,
                    heading: 0.,
                }),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 2., false, &mut pose);
        assert!(
            (pose.world[root_i].elements[13] - 1.5).abs() < 1e-4,
            "airborne death must keep thrown_flying clip, got root_y={}",
            pose.world[root_i].elements[13]
        );
        assert!(
            pose.world[root_i].elements[5].abs() < 1e-4,
            "airborne death must keep somersault spin while Thrown, got up.y={}",
            pose.world[root_i].elements[5]
        );
        assert_eq!(
            player.clip_at(&class, 2.).map(|f| f.name),
            Some("thrown_flyingback")
        );
        player.publish(
            &class,
            State {
                tick: 3,
                action: Action::Death,
                velocity: [0., 0., 0.],
                tumble: Some(TumblePose {
                    phase: TumblePhase::RestDead,
                    front: false,
                    bounce: false,
                    fly_dir: 1,
                    elapsed: 0.1,
                    angle: std::f64::consts::FRAC_PI_2,
                    heading: 0.,
                }),
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        assert!(
            (pose.world[root_i].elements[13] - 0.12).abs() < 1e-4,
            "RestDead must select thrown_rest clip, got root_y={}",
            pose.world[root_i].elements[13]
        );
        assert!(
            (pose.world[head_i].elements[13] - 0.62).abs() < 1e-4,
            "RestDead must apply zero somersault spin, got head_y={}",
            pose.world[head_i].elements[13]
        );
        // 3. Without TumblePose (Air::Thrown fallback) or in Recover, no invented fallback spin is applied.
        let mut p2 = Player::default();
        p2.publish(
            &class,
            State {
                tick: 1,
                air: Air::Thrown,
                elapsed: 0.25,
                velocity: [0., 2., -10.],
                tumble: None,
                ..Default::default()
            },
            &mut pose,
        );
        p2.place_at(&class, 1., false, &mut pose);
        assert!(
            (pose.world[head_i].elements[13] - 2.0).abs() < 1e-4,
            "no fallback spin without TumblePose: head_y={}",
            pose.world[head_i].elements[13]
        );
    }

    #[test]
    fn the_somersault_ends_at_once_when_the_throw_leaves_its_spin() {
        let class = thrown_fixture();
        let root_i = class.animation.rig.root.unwrap();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        // Thrown, turned a quarter over by the somersault; every clip's root is upright.
        player.publish(&class, State { tick: 1, velocity: [0., 2., -10.], tumble: Some(tumble(TumblePhase::Thrown, std::f64::consts::FRAC_PI_2)), ..Default::default() }, &mut pose);
        player.place_at(&class, 1., false, &mut pose);
        let up = pose.world[root_i].elements[5];
        assert!(up.abs() < 1e-4, "thrown: the root is turned a quarter over (its up axis level), up.y={up}");
        // The next tick the throw is a ground tumble: no spin. The root is upright at once, not blended back over 0.5 s.
        player.publish(&class, State { tick: 2, velocity: [0., 0., -6.], tumble: Some(tumble(TumblePhase::Tumble, 0.)), ..Default::default() }, &mut pose);
        player.place_at(&class, 2., false, &mut pose);
        let up = pose.world[root_i].elements[5];
        assert!((up - 1.).abs() < 1e-4, "the tumble's first frame starts upright: up.y={up}");
    }

    #[test]
    fn only_a_throw_and_a_clip_that_carries_him_off_widen_his_sphere() {
        let mut class = thrown_fixture();
        let hand = class.animation.rig.joint("hp_weapons").unwrap();
        // A fingertip a metre past the hand, and in the hand something 2.6 m long.
        class.measure(&[(hand, Vector3::new(0., 1., 1.2))], &[(hand, 2.6)]);
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        let mut show = |tick, state: State| {
            player.publish(&class, State { tick, ..state }, &mut pose);
            player.reach_at(f64::from(tick))
        };
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6, "{a} {b}");
        let wide = |reach: f64| reach + bfe_pose::reach::MARGIN - super::super::BODY_RADIUS;
        let stands = State::default();
        let in_throw = |phase| State { velocity: [0., 2., -10.], tumble: Some(tumble(phase, 1.)), ..stands };
        assert_eq!(show(1, stands), 0.);
        // Thrown he turns about a pelvis 0.2 m over the sphere's middle, the hand 0.2 m from it, its load in it.
        near(show(2, in_throw(TumblePhase::Thrown)), wide(3.));
        // He keeps that until the throw's pose has blended out, half a second on.
        near(show(20, in_throw(TumblePhase::Tumble)), wide(3.));
        assert_eq!(show(40, in_throw(TumblePhase::Tumble)), 0.);
        // The crouch's clip stands him 3 m ahead of his feet. What he holds has a sphere of its own.
        near(show(80, State { crouch: true, ..stands }), wide(0.2f64.hypot(4.2)));
        show(81, stands);
        assert_eq!(show(200, stands), 0.);
        // This body has no death clip: it tips over about its feet, in the pose it had.
        let dies = State { action: Action::Death, ..stands };
        for tick in [201, 202, 260] {
            near(show(tick, dies), 1.6);
        }
    }

    #[test]
    fn a_new_soldier_does_not_inherit_the_wider_sphere() {
        let mut class = thrown_fixture();
        let hand = class.animation.rig.joint("hp_weapons").unwrap();
        class.measure(&[(hand, Vector3::new(0., 1., 1.2))], &[(hand, 2.6)]);
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        let thrown = State { velocity: [0., 2., -10.], tumble: Some(tumble(TumblePhase::Thrown, 1.)), ..State::default() };
        player.publish(&class, State { tick: 1, ..thrown }, &mut pose);
        assert!(player.reach_at(1.) > 0.);
        // The slot is given to another soldier, first seen dead without a death clip.
        player.reset();
        assert_eq!(player.reach_at(1.), 0.);
        let dies = State { action: Action::Death, ..State::default() };
        player.publish(&class, State { tick: 2, ..dies }, &mut pose);
        assert!((player.reach_at(2.) - 1.6).abs() < 1e-6, "{}", player.reach_at(2.));
    }

    fn tumble(phase: crate::animation2::state::TumblePhase, angle: f64) -> crate::animation2::state::TumblePose {
        crate::animation2::state::TumblePose { phase, front: false, bounce: false, fly_dir: 1, elapsed: 0.1, angle, heading: 0. }
    }

    /// A body with a root and a gun hand and the thrown clips of one bank, with long blends between them.
    fn thrown_fixture() -> Class {
        let mesh = json::parse(
            r#"{"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"hp_weapons","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0.2,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root_bone = zero_hash::crc_hex("bone_root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, ahead: f32| {
            clips.push(j!({"crc": zero_hash::crc_hex(name), "flags": 0, "offset": samples.len(), "frames": 1, "tracks": [root_bone]}));
            samples.extend([0f32, 0., 0., 1., 0., 1., ahead]);
        };
        add("oak_rifle_crouch_idle", 3.);
        for name in ["oak_rifle_stand_idle", "oak_rifle_thrown_flyingback", "oak_rifle_thrown_flail", "oak_rifle_thrown_tumbleback"] {
            add(name, 0.);
        }
        let meta = json::parse(&j!({"fps": 10, "banks": {"oak": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(&j!({"MaxSpeed": 5.0, "weapons": [{"AnimationBank": "rifle"}]}).to_string()).unwrap();
        // A long blend between the throw's clips: whatever the root shows on the tumble's first frame is the blend's start.
        let sets = json::parse(
            &j!({"s": [
                {"values": ["thrown_flyingback"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.5]}]},
                {"values": ["thrown_flail"], "children": [{"key": "BlendInTime", "values": [0.0]}, {"key": "BlendOutTime", "values": [0.5]}]},
                {"values": ["thrown_tumbleback"], "children": [{"key": "BlendInTime", "values": [0.5]}, {"key": "BlendOutTime", "values": [0.5]}]}
            ]})
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind("thrown", &def, &["oak".into()], &actor, &archive, &archive).unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        Class { side: String::new(), name: "thrown".into(), model: String::new(), animation, tables }
    }

    fn aim_modes_fixture(with_neck: bool, abdomen_fallback: bool) -> Class {
        aim_fixture("carbine", "FullBody", with_neck, abdomen_fallback)
    }

    /// `stance` names the weapon's animations (a combo weapon's state 1 swings), `walk_aim` its walk's AimType.
    fn aim_fixture(stance: &str, walk_aim: &str, with_neck: bool, abdomen_fallback: bool) -> Class {
        let bone = |name: &str, parent: i32, y: f64, z: f64| {
            serde_json::json!({
                "name": name,
                "parent": parent,
                "local": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,y,z,1]
            })
        };
        let mut bones = vec![
            bone("DummyRoot", -1, 0.0, 0.0),
            bone("bone_pelvis", 0, 1.0, 0.0),
        ];
        let rib_idx = if abdomen_fallback {
            bones.push(bone("bone_abdomen", 1, 0.2, 0.0));
            bones.push(bone("bone_ribcage", 2, 0.25, 0.0));
            3i32
        } else {
            bones.push(bone("bone_a_spine", 1, 0.1, 0.0));
            bones.push(bone("bone_b_spine", 2, 0.15, 0.0));
            bones.push(bone("bone_ribcage", 3, 0.2, 0.0));
            4i32
        };
        if with_neck {
            let neck_idx = bones.len() as i32;
            bones.push(bone("bone_neck", rib_idx, 0.2, 0.0));
            bones.push(bone("bone_head", neck_idx, 0.15, 0.0));
        } else {
            bones.push(bone("bone_head", rib_idx, 0.35, 0.0));
        }
        bones.push(bone("hp_weapons", rib_idx, -0.05, 0.45));
        bones.push(bone("bone_l_thigh", 1, -0.1, 0.0));
        bones.push(bone("bone_r_thigh", 1, -0.1, 0.0));
        let mesh = json::parse(
            &serde_json::json!({
                "attach": "hp_weapons",
                "bones": bones,
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let rib = zero_hash::crc_hex("bone_ribcage");
        let wep = zero_hash::crc_hex("hp_weapons");
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for suffix in [
            "stand_idle_full",
            "stand_walkforward_full",
            "stand_shoot_full",
            "fall",
            "standalert_idle_full",
            "crouch_idle_full",
            "crouchalert_idle_full",
            "crouch_idle_takeknee_lower",
        ] {
            let with_legs = matches!(suffix, "stand_walkforward_full" | "crouch_idle_takeknee_lower");
            let tracks = if with_legs {
                vec![rib.clone(), wep.clone(), thigh.clone()]
            } else {
                vec![rib.clone(), wep.clone()]
            };
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("quartz_{stance}_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": 2,
                "tracks": tracks
            }));
            for _ in 0..2 {
                samples.extend([0f32, 0., 0., 1., 0., 0.2, 0.]);
            }
            for _ in 0..2 {
                samples.extend([0f32, 0., 0., 1., 0., -0.05, 0.45]);
            }
            if with_legs {
                // Moving leg track so gait admission treats stand_walkforward as a stride clip.
                samples.extend([0f32, 0., 0., 1., 0., -0.1, 0.0]);
                samples.extend([0f32, 0., 0., 1., 0., -0.1, 0.05]);
            }
        }
        let meta = json::parse(
            &serde_json::json!({"fps": 30, "banks": {"quartz": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let swing = serde_json::json!({"bank": "quartz", "crc": zero_hash::crc_hex(&format!("quartz_{stance}_stand_shoot_full")), "frames": 2, "fps": 30});
        let binding = serde_json::json!({"combo": "abcd1234", "bank": format!("quartz_{stance}"), "mode": "melee",
            "stateAnimations": {"IDLE": [], "STRIKE": [{"key": "Animation", "name": "swing", "playback": "once"}]}, "clipTiming": {"swing": swing}});
        let bindings = if stance == "sabre" { vec![binding] } else { vec![] };
        let def = json::parse(&serde_json::json!({"MaxSpeed": "6", "weapons": [{"AnimationBank": stance, "comboBindings": bindings}]}).to_string()).unwrap();
        let machines = json::parse(r#"{"abcd1234":{"states":[{"values":["IDLE"],"children":[]},{"values":["STRIKE"],"children":[{"key":"Attack"}]}],"animations":[]}}"#).unwrap();
        let sets = json::parse(
            &r#"{"set":[
                {"values":["stand_idle_lower"],"children":[
                    {"key":"Loop","values":[1.0]},
                    {"key":"BlendInTime","values":[0.1]},
                    {"key":"BlendOutTime","values":[0.1]}
                ]},
                {"values":["stand_idle_upper"],"children":[
                    {"key":"AimType","values":["Head"]}
                ]},
                {"values":["stand_walkforward_lower"],"children":[
                    {"key":"Loop","values":[1.0]},
                    {"key":"BlendInTime","values":[0.0]},
                    {"key":"BlendOutTime","values":[0.0]}
                ]},
                {"values":["stand_walkforward_upper"],"children":[
                    {"key":"AimType","values":["FullBody"]}
                ]},
                {"values":["stand_shoot_upper"],"children":[
                    {"key":"AimType","values":["Torso"]},
                    {"key":"BlendInTime","values":[0.1]},
                    {"key":"BlendOutTime","values":[0.1]}
                ]},
                {"values":["standalert_idle_upper"],"children":[
                    {"key":"AimType","values":["Torso"]},
                    {"key":"BlendInTime","values":[0.1]},
                    {"key":"BlendOutTime","values":[0.1]}
                ]},
                {"values":["fall"],"children":[
                    {"key":"Loop","values":[1.0]},
                    {"key":"AimType","values":["None"]},
                    {"key":"BlendInTime","values":[0.1]},
                    {"key":"BlendOutTime","values":[0.1]}
                ]}
            ]}"#
            .replace("FullBody", walk_aim),
        )
        .unwrap();
        let animation = Character::bind(
            "aim_tester",
            &def,
            &["quartz".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &sets, &machines).unwrap();
        Class {
            side: String::new(),
            name: "aim_tester".into(),
            model: String::new(),
            animation,
            tables,
        }
    }

    #[test]
    fn planted_knee_borrows_the_current_arms_and_missing_steps_leave_aim_free() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();
        for tick in 0..=90 {
            let s = State {
                tick, yaw: f64::from(tick) / 60., crouch: true, alert: tick >= 75,
                ..State::default()
            };
            player.publish(&class, s, &mut pose);
            if tick > 60 {
                let (_, motion, _) = player.key.unwrap();
                assert_eq!(class.tables.clip_name(motion.lower.unwrap()), "crouch_idle_takeknee");
                let expected = if s.alert { "crouchalert_idle" } else { "crouch_idle" };
                assert_eq!(class.tables.clip_name(motion.upper.unwrap()), expected);
                assert!(motion.inherited_gait);
            }
            player.place_at(&class, tick.into(), false, &mut pose);
            let hips = pose.world[rig.joint("bone_pelvis").unwrap()].elements;
            assert!((hips[8].atan2(hips[10]) - s.yaw).abs() < 1e-6);
        }
    }

    /// The 2005 game turns a saber wielder's chest with the hips on the way to a side (72 degrees) and only the
    /// head looks back. A gun is held on the aim, and so is a swing.
    #[test]
    fn a_saber_gait_goes_sideways_chest_and_all_and_a_gun_or_a_swing_stays_on_the_aim() {
        for (stance, aim, leads) in [("sabre", "Head", 1.), ("sabre", "Torso", 0.), ("carbine", "Head", 0.)] {
            let class = aim_fixture(stance, aim, true, false);
            let rig = &class.animation.rig;
            for (yaw, side) in [(0.0_f64, 1.0_f64), (0.0, -1.0), (1.1, 1.0), (-2.4, -1.0)] {
                let mut arena = Arena::new(1, rig.joints.len()).unwrap();
                let mut pose = arena.slot(0, rig.joints.len());
                let mut player = Player::default();
                // To one side, reversed, and a swing on the way.
                for (leg, side, combo) in [(0, side, None), (1, -side, None), (2, -side, Some(1))] {
                    if combo.is_some() && stance != "sabre" {
                        continue;
                    }
                    let velocity = [side * 2. * yaw.cos(), 0., -side * 2. * yaw.sin()];
                    for tick in leg * 120..leg * 120 + 120 {
                        player.publish(&class, State { tick, yaw, combo, velocity, ..Default::default() }, &mut pose);
                    }
                    player.place_at(&class, f64::from(leg * 120 + 119), false, &mut pose);
                    let leads = if combo.is_some() { 0. } else { leads };
                    for (name, want) in [
                        ("bone_pelvis", 72.),
                        ("bone_ribcage", 72. * leads),
                        ("hp_weapons", 72. * leads),
                        ("bone_head", (72. - 0.625 * 36.) * leads),
                    ] {
                        let e = &pose.world[rig.joint(name).unwrap()].elements;
                        let turn = e[8].atan2(e[10]) - yaw;
                        let faces = turn.sin().atan2(turn.cos()).to_degrees() * side;
                        assert!((faces - want).abs() < 0.5, "{stance} {aim} {combo:?} {name}: {faces} for {want}");
                    }
                }
            }
        }
    }

    fn joint_elev(pose: &Pose, rig: &crate::animation2::Rig, name: &str) -> f64 {
        let j = rig.joint(name).unwrap();
        let e = &pose.world[j].elements;
        e[9].atan2(e[10])
    }

    #[test]
    fn aim_type_none_suppresses_spine_neck_head_and_blends_from_head() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();
        let pitch = 0.4;

        // Begin in Head state (stand_idle): only neck/head pitch, spine stays level.
        player.publish(&class, State { tick: 1, pitch, ..Default::default() }, &mut pose);
        player.place_at(&class, 1., false, &mut pose);
        assert!(joint_elev(&pose, rig, "bone_ribcage").abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_head") - pitch * 0.625).abs() < 1e-6);

        // Transition to explicit AimType=None (fall, blend 0.1s = 6 ticks): relaxes to zero on all bones.
        player.publish(&class, State { tick: 7, air: Air::Fall, pitch, ..Default::default() }, &mut pose);
        player.place_at(&class, 7., false, &mut pose);
        for bone in ["bone_a_spine", "bone_b_spine", "bone_ribcage", "bone_neck", "bone_head", "hp_weapons"] {
            assert!(joint_elev(&pose, rig, bone).abs() < 1e-6, "{bone} should not pitch in None");
        }
    }

    #[test]
    fn aim_type_head_turns_only_neck_and_head_with_neckless_fallback() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();
        let pitch = 0.4;

        player.publish(&class, State { tick: 1, pitch, ..Default::default() }, &mut pose);
        player.place_at(&class, 1., false, &mut pose);
        for bone in ["bone_a_spine", "bone_b_spine", "bone_ribcage", "hp_weapons"] {
            assert!(joint_elev(&pose, rig, bone).abs() < 1e-6, "{bone} pitched in Head");
        }
        assert!((joint_elev(&pose, rig, "bone_neck") - pitch * 0.25).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_head") - pitch * 0.625).abs() < 1e-6);

        // Clamps at +/-0.7 * pi/2.
        player.publish(&class, State { tick: 2, pitch: 1.5, ..Default::default() }, &mut pose);
        player.place_at(&class, 2., false, &mut pose);
        assert!((joint_elev(&pose, rig, "bone_neck") - MAX_AIM_PITCH * 0.25).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_head") - MAX_AIM_PITCH * 0.625).abs() < 1e-6);

        // Without bone_neck, bone_head carries the full 0.625 share alone.
        let neckless = aim_modes_fixture(false, false);
        let nrig = &neckless.animation.rig;
        let mut narena = Arena::new(1, nrig.joints.len()).unwrap();
        let mut npose = narena.slot(0, nrig.joints.len());
        let mut nplayer = Player::default();
        nplayer.publish(&neckless, State { tick: 1, pitch, ..Default::default() }, &mut npose);
        nplayer.place_at(&neckless, 1., false, &mut npose);
        assert!(joint_elev(&npose, nrig, "bone_ribcage").abs() < 1e-6);
        assert!(joint_elev(&npose, nrig, "hp_weapons").abs() < 1e-6);
        assert!((joint_elev(&npose, nrig, "bone_head") - pitch * 0.625).abs() < 1e-6);
    }

    #[test]
    fn aim_type_torso_uses_spine_or_abdomen_chain_and_crossfades_from_head() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();
        let pitch = 0.4;

        // Start in Head (stand_idle), then fire (Torso, 0.1s = 6 tick crossfade).
        player.publish(&class, State { tick: 1, pitch, ..Default::default() }, &mut pose);
        player.publish(&class, State { tick: 4, action: Action::Fire, pitch, ..Default::default() }, &mut pose);
        player.place_at(&class, 4., false, &mut pose);
        // At 50% crossfade: torso_weight = 0.5, head_weight = 0.5 -> ribcage = 0.5*p, head = (0.5 + 0.5*0.625)*p.
        assert!((joint_elev(&pose, rig, "bone_ribcage") - pitch * 0.5).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_head") - pitch * (0.5 + 0.5 * 0.625)).abs() < 1e-6);

        // After crossfade completes: full spine 0.125/0.375/0.5, no extra neck/head pitch.
        player.publish(&class, State { tick: 8, action: Action::Fire, pitch, ..Default::default() }, &mut pose);
        player.place_at(&class, 8., false, &mut pose);
        assert!((joint_elev(&pose, rig, "bone_a_spine") - pitch * 0.125).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_b_spine") - pitch * 0.5).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_ribcage") - pitch).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "hp_weapons") - pitch).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_neck") - pitch).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "bone_head") - pitch).abs() < 1e-6);

        // Two-bone abdomen + ribcage fallback splits 0.5 / 0.5.
        let fallback = aim_modes_fixture(true, true);
        let frig = &fallback.animation.rig;
        let mut farena = Arena::new(1, frig.joints.len()).unwrap();
        let mut fpose = farena.slot(0, frig.joints.len());
        let mut fplayer = Player::default();
        fplayer.publish(&fallback, State { tick: 1, action: Action::Fire, pitch, ..Default::default() }, &mut fpose);
        fplayer.place_at(&fallback, 1., false, &mut fpose);
        assert!((joint_elev(&fpose, frig, "bone_abdomen") - pitch * 0.5).abs() < 1e-6);
        assert!((joint_elev(&fpose, frig, "bone_ribcage") - pitch).abs() < 1e-6);
        assert!((joint_elev(&fpose, frig, "hp_weapons") - pitch).abs() < 1e-6);
    }

    #[test]
    fn aim_type_full_body_aligns_body_yaw_without_spine_or_head_pitch() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();

        // Oblique walk velocity (+45 deg from facing +Z) with AimType=FullBody and pitch=0.4:
        // zero procedural pitch on spine/neck/head AND zero hip yaw twist.
        player.publish(
            &class,
            State {
                tick: 1,
                velocity: [2., 0., 2.],
                pitch: 0.4,
                ..Default::default()
            },
            &mut pose,
        );
        player.place_at(&class, 1., false, &mut pose);
        for bone in ["bone_a_spine", "bone_b_spine", "bone_ribcage", "bone_neck", "bone_head", "hp_weapons"] {
            assert!(joint_elev(&pose, rig, bone).abs() < 1e-6, "{bone} pitched in FullBody");
        }
        let pelvis = rig.joint("bone_pelvis").unwrap();
        let pe = &pose.world[pelvis].elements;
        let pelvis_yaw = pe[8].atan2(pe[10]);
        assert!(pelvis_yaw.abs() < 1e-6, "pelvis yaw twisted {pelvis_yaw} in FullBody");
    }

    #[test]
    fn alert_rows_hold_the_aim_where_the_stance_has_them_and_fall_back_where_it_has_not() {
        let class = aim_modes_fixture(true, false);
        let rig = &class.animation.rig;
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let pitch = 0.4;
        let idle = |alert| State { tick: 1, pitch, alert, ..Default::default() };

        // Plain idle is a Head row: the spine stays level.
        let mut plain = Player::default();
        plain.publish(&class, idle(false), &mut pose);
        plain.place_at(&class, 1., false, &mut pose);
        assert!(joint_elev(&pose, rig, "bone_ribcage").abs() < 1e-6);
        assert!(joint_elev(&pose, rig, "hp_weapons").abs() < 1e-6);

        // Alert idle is a Torso row: the weapon follows the aim at once.
        let mut alert = Player::default();
        alert.publish(&class, idle(true), &mut pose);
        alert.place_at(&class, 1., false, &mut pose);
        assert!((joint_elev(&pose, rig, "bone_ribcage") - pitch).abs() < 1e-6);
        assert!((joint_elev(&pose, rig, "hp_weapons") - pitch).abs() < 1e-6);

        // Walking has no alert rows in this stance: the plain walk plays.
        let walk = |alert| State {
            tick: 1,
            pitch,
            alert,
            velocity: [0., 0., 6.],
            ..Default::default()
        };
        let plain_walk = class.tables.sample(&class.animation, &walk(false), 0.).motion;
        let alert_walk = class.tables.sample(&class.animation, &walk(true), 0.).motion;
        assert!(plain_walk == alert_walk);

        // A state that is not idle, walk or run ignores the flag.
        let falling = |alert| State { air: Air::Fall, alert, ..Default::default() };
        assert!(
            class.tables.sample(&class.animation, &falling(false), 0.).motion
                == class.tables.sample(&class.animation, &falling(true), 0.).motion
        );
    }

    #[test]
    fn a_combo_state_takes_its_aim_type_from_the_animation_block_only() {
        let mesh = json::parse(
            &serde_json::json!({"attach":"hp_weapons","bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"hp_weapons","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]})
            .to_string(),
        )
        .unwrap();
        let wep = zero_hash::crc_hex("hp_weapons");
        let clips: Vec<_> = ["quartz_carbine_stand_idle_full", "quartz_flourish"]
            .iter()
            .enumerate()
            .map(|(i, name)| {
                serde_json::json!({"crc": zero_hash::crc_hex(name), "flags": 0, "offset": i * 14,
                    "frames": 2, "tracks": [wep.clone()]})
            })
            .collect();
        let meta = json::parse(
            &serde_json::json!({"fps": 30, "banks": {"quartz": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let samples: Vec<f32> = (0..4).flat_map(|_| [0., 0., 0., 1., 0., 1., 0.]).collect();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let binding = serde_json::json!({
            "combo": "ember",
            "clipTiming": {"flourish": {"bank": "quartz",
                "crc": zero_hash::crc_hex("quartz_flourish"), "frames": 2, "fps": 30.0}},
            "stateAnimations": {"open": [{"key": "Animation", "name": "flourish", "playback": "loop"}]}
        });
        let def = json::parse(
            &serde_json::json!({"weapons": [{"AnimationBank": "carbine", "comboBindings": [binding]}]})
                .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &serde_json::json!({"ember": {
                "states": [{"values": ["open"], "children": [
                    {"key": "Animation", "values": ["flourish"], "children": [
                        {"key": "AimType", "values": ["FullBody"]}]}]}],
                "animations": [{"values": ["flourish"], "children": [
                    {"key": "AimType", "values": ["Torso"]}]}]
            }})
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind(
            "flourisher",
            &def,
            &["quartz".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let state = State { combo: Some(0), ..Default::default() };
        let row = tables.sample(&animation, &state, 0.).action.unwrap();
        // The animation block says Torso; the state's own child (FullBody) is not read.
        assert_eq!(row.aim_type, crate::animation2::state::AimType::Torso);
        assert!(!row.aim_type.locks_body_yaw());
    }

    #[test]
    fn full_body_jump_holds_upper_body_one_tick_behind_lower_and_advances_first_step() {
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"bone_root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_a_spine","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let root_h = zero_hash::crc_hex("bone_root");
        let spine_h = zero_hash::crc_hex("bone_a_spine");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (suffix, frames) in [
            ("stand_idle", vec![(1.4_f32, 0.0_f32), (1.4, 0.0)]),
            ("jump", vec![(1.0, 0.8), (1.6, 0.4), (2.2, 0.0)]),
        ] {
            clips.push(serde_json::json!({
                "crc": zero_hash::crc_hex(&format!("cobalt_blade_{suffix}")),
                "flags": 0,
                "offset": samples.len(),
                "frames": frames.len(),
                "tracks": [root_h, spine_h]
            }));
            for (ry, _) in &frames {
                samples.extend([0f32, 0., 0., 1., 0., *ry, 0.]);
            }
            for (_, pitch) in &frames {
                let (s, c) = (*pitch * 0.5).sin_cos();
                samples.extend([s, 0., 0., c, 0., 1., 0.]);
            }
        }
        let meta = json::parse(
            &serde_json::json!({"fps": 30, "banks": {"cobalt": {"clips": clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[{"AnimationBank":"blade"}]}"#).unwrap();
        let sets = json::parse(
            r#"{"set":[{"values":["jump"],"children":[{"key":"BlendInTime","values":[0.01]}]}]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "leaper",
            &def,
            &["cobalt".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &sets, &bfe_content::Value::Null).unwrap();
        let class = Class {
            side: String::new(),
            name: "leaper".into(),
            model: String::new(),
            animation,
            tables,
        };
        let rig = &class.animation.rig;
        let root_i = rig.joint("bone_root").unwrap();
        let spine_i = rig.joint("bone_a_spine").unwrap();
        let spine_pitch = |pose: &Pose| {
            let e = &pose.model_space[spine_i].elements;
            e[6].atan2(e[5])
        };
        let mut arena = Arena::new(1, rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, rig.joints.len());
        let mut player = Player::default();

        // Tick 1: standing upright.
        player.publish(&class, State { tick: 1, ..Default::default() }, &mut pose);
        player.place_at(&class, 1., false, &mut pose);
        assert!((pose.model_space[root_i].elements[13] - 1.4).abs() < 1e-5);
        assert!(spine_pitch(&pose).abs() < 1e-5);

        // Tick 2: jump opens at t = 1/60 s (frame 0.5 -> root = 1.3, spine pitch in clip = 0.6).
        // Lower snaps to jump(1/60), while upper holds stand_idle's upright pitch (0.0) for this step.
        player.publish(
            &class,
            State { tick: 2, air: Air::Jump, velocity: [0., 8., 0.], ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 2., false, &mut pose);
        let root_t2 = pose.model_space[root_i].elements[13];
        let pitch_t2 = spine_pitch(&pose);
        assert!((root_t2 - 1.3).abs() < 1e-4, "lower enters jump at t=1/60 (1.3), got {root_t2}");
        assert!(
            pitch_t2.abs() < 1e-4,
            "upper holds stand pitch 0.0 on opening jump step, got {pitch_t2}"
        );

        // Tick 3: jump at t = 2/60 s (frame 1.0 -> root = 1.6, spine pitch = 0.4).
        // Both lower and upper now play jump(2/60), and intermediate draws snap upper rather than smearing.
        player.publish(
            &class,
            State { tick: 3, air: Air::Jump, velocity: [0., 7.7, 0.], ..Default::default() },
            &mut pose,
        );
        player.place_at(&class, 3., false, &mut pose);
        let root_t3 = pose.model_space[root_i].elements[13];
        let pitch_t3 = spine_pitch(&pose);
        assert!((root_t3 - 1.6).abs() < 1e-4, "lower at t=2/60 (1.6), got {root_t3}");
        assert!(
            (pitch_t3 - 0.4).abs() < 1e-4,
            "upper catches up to jump(2/60) pitch 0.4, got {pitch_t3}"
        );
        player.place_at(&class, 2.5, false, &mut pose);
        let root_mid = pose.model_space[root_i].elements[13];
        let pitch_mid = spine_pitch(&pose);
        assert!((root_mid - 1.45).abs() < 1e-4, "lower interpolates smoothly (1.45), got {root_mid}");
        assert!(
            (pitch_mid - 0.4).abs() < 1e-4,
            "upper snaps between tick 2 and 3 on a <=1/60s blend, got {pitch_mid}"
        );
    }

    #[test]
    fn melee_flinch_rocks_whole_body_standing_and_upper_body_when_moving() {
        let mesh = json::parse(
            r#"{"bones":[
                {"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"bone_root","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"bone_l_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_r_thigh","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-0.5,0,1]},
                {"name":"bone_a_spine","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0.2,0,1]}
            ],"parts":[]}"#,
        )
        .unwrap();
        let root_h = zero_hash::crc_hex("bone_root");
        let thigh_h = zero_hash::crc_hex("bone_l_thigh");
        let spine_h = zero_hash::crc_hex("bone_a_spine");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        let mut add = |name: &str, root_y: f32, pitch: f32, thigh_z: f32| {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 4,
                "tracks": [&root_h, &thigh_h, &spine_h]
            }));
            for _ in 0..4 { samples.extend([0f32, 0., 0., 1., 0., root_y, 0.]); }
            for f in 0..4 { samples.extend([0f32, 0., 0., 1., 0., -0.5, thigh_z * f as f32]); }
            // A spine keeps its bind length. The reaction changes its rotation.
            let (x, w) = (pitch * 0.5).sin_cos();
            for _ in 0..4 { samples.extend([x, 0., 0., w, 0., 0.2, 0.]); }
        };
        add("maple_rifle_stand_idle", 1.0, 0.2, 0.0);
        add("maple_rifle_stand_runforward", 1.2, 0.3, 0.1);
        add("maple_rifle_stand_hitfront", 2.5, 0.9, 0.0);
        let meta = json::parse(&j!({"fps": 10, "banks": {"maple": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"MaxSpeed": 6.0, "weapons": [{"AnimationBank": "rifle"}]}"#).unwrap();
        let animation = Character::bind(
            "trooper",
            &def,
            &["maple".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class { side: String::new(), name: "trooper".into(), model: String::new(), animation, tables };
        let rig = &class.animation.rig;
        let root_i = rig.joint("bone_root").unwrap();
        let spine_i = rig.joint("bone_a_spine").unwrap();
        let joints = rig.joints.len();
        let mut arena = Arena::new(1, joints).unwrap();
        let mut pose = arena.slot(0, joints);

        // Standing melee hit: whole body takes stand_hitfront (root moves to 2.5, spine pitch to 0.9).
        let mut p_stand = Player::default();
        p_stand.publish(
            &class,
            State { tick: 1, hit_elapsed: Some(0.05), melee_hit: true, impact: Some(Direction::Forward), ..Default::default() },
            &mut pose,
        );
        let h_stand = &pose.history[p_stand.newest * joints..][..joints];
        assert!((h_stand[root_i].position.y - 2.5).abs() < 1e-6, "standing melee flinch moves root");
        assert!((h_stand[spine_i].rotation.x - 0.45_f64.sin()).abs() < 1e-6, "standing melee flinch moves spine");

        // Running melee hit: lower body keeps runforward (root = 1.2), upper body takes hit (spine pitch = 0.9).
        let mut p_run = Player::default();
        p_run.publish(
            &class,
            State {
                tick: 1,
                velocity: [0., 0., 5.0],
                hit_elapsed: Some(0.05),
                melee_hit: true,
                impact: Some(Direction::Forward),
                ..Default::default()
            },
            &mut pose,
        );
        let h_run = &pose.history[p_run.newest * joints..][..joints];
        assert!((h_run[root_i].position.y - 1.2).abs() < 1e-6, "running melee flinch preserves stride root");
        assert!((h_run[spine_i].rotation.x - 0.45_f64.sin()).abs() < 1e-6, "running melee flinch recoils upper body");
    }

    #[test]
    fn consecutive_same_direction_contact_clip_restarts_its_blend() {
        let mesh = json::parse(
            r#"{"bones":[{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let root_h = zero_hash::crc_hex("root");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (name, ys) in [
            ("ash_sabre_stand_idle", [0.0f32, 0.0, 0.0, 0.0]),
            ("ash_sabre_deflect_loop", [1.0, 1.0, 1.0, 1.0]),
            ("ash_sabre_deflect_left", [2.0, 3.0, 4.0, 5.0]),
        ] {
            clips.push(j!({
                "crc": zero_hash::crc_hex(name),
                "flags": 0,
                "offset": samples.len(),
                "frames": 4,
                "tracks": [&root_h]
            }));
            for y in ys { samples.extend([0f32, 0., 0., 1., 0., y, 0.]); }
        }
        let meta = json::parse(
            &j!({"fps": 10, "banks": {"ash": {"clips": clips}, "ash_sabre": {"clips": []}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            &j!({
                "weapons": [{
                    "AnimationBank": "sabre",
                    "comboBindings": [{
                        "combo": "guard2",
                        "bank": "ash_sabre",
                        "mode": "melee",
                        "stateAnimations": {
                            "DEFLECT": [
                                {"key": "Animation", "name": "deflect_loop", "playback": "loop"},
                                {"key": "DeflectAnimation", "name": "deflect_left"}
                            ]
                        },
                        "clipTiming": {
                            "deflect_loop": {"bank": "ash", "crc": zero_hash::crc_hex("ash_sabre_deflect_loop"), "frames": 4, "fps": 10},
                            "deflect_left": {"bank": "ash", "crc": zero_hash::crc_hex("ash_sabre_deflect_left"), "frames": 4, "fps": 10}
                        }
                    }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        let machines = json::parse(
            &j!({
                "guard2": {
                    "states": [{"values": ["DEFLECT"], "children": []}],
                    "animations": [
                        {"values": ["deflect_left"], "children": [{"key": "BlendInTime", "values": [0.05]}]}
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();
        let animation = Character::bind(
            "duelist",
            &def,
            &["ash".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &machines).unwrap();
        let class = Class { side: String::new(), name: "duelist".into(), model: String::new(), animation, tables };
        let react = class.animation.named_clip("ash_sabre_deflect_left").unwrap();
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        // First block progresses to 0.25 s.
        player.publish(&class, State { tick: 1, combo: Some(0), contact_clip: Some(react), anim_time: 0.0, ..Default::default() }, &mut pose);
        player.publish(&class, State { tick: 16, combo: Some(0), contact_clip: Some(react), anim_time: 0.25, ..Default::default() }, &mut pose);
        // Second block from the same direction restarts anim_time to 0.0: player detects restart and blends cleanly.
        player.publish(&class, State { tick: 17, combo: Some(0), contact_clip: Some(react), anim_time: 0.0, ..Default::default() }, &mut pose);
        let frame = player.clip_at(&class, 17.).expect("restarted deflect clip");
        assert!((frame.time - 0.0).abs() < 1e-6);
        assert!((frame.blend - 0.05).abs() < 1e-6);
        assert!(frame.blend_progress < 1.0, "restarted reaction starts a fresh blend");
    }
}
