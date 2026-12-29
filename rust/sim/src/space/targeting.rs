//! The target a player's seat in a Battlefront II craft holds, and the lock its
//! missiles build on it.
//!
//! The lock key picks an enemy and keeps it until it is gone, out of reach for
//! a while or let go; every weapon of the seat shares it. A launcher's missile
//! locks on that target alone, on its own, while the seat aims near it.

use super::combat::{LockCandidate, PROVISIONAL_LOCK_LOS_NEAR_M, PROVISIONAL_LOCK_LOS_SHORT_M, PROVISIONAL_LOCK_LOS_TARGET_TOL_M};
use super::digest::Fnv;
use super::flight::{SpaceLockState, SpaceLockTargetKind, SpaceOrdnanceKind, SpaceWeaponSpec};
use crate::collision::{CollisionOwner, Ray, MISS};

/// The lock key held this long lets the target go.
pub const RELEASE_HOLD: f64 = 0.3;
/// A press this long after the last pick starts a new round of targets.
pub const NEW_ROUND: f64 = 0.5;
/// How long a pilot's target may be out of sight or range.
pub const PILOT_GRACE: f64 = 10.0;
/// The same for a gunner's.
pub const GUNNER_GRACE: f64 = 2.0;
/// A pilot picks a target anywhere around the craft, a gunner only one near
/// the sight (cosine).
pub const PILOT_CONE: f64 = -1.0;
pub const GUNNER_CONE: f64 = 0.8;
/// Beyond these cosines of the aim a target is under the sight, or at its very
/// middle, and comes before all that are not: its distance counts for less.
const UNDER_SIGHT: (f64, f64) = (0.98, 1e-6);
const DEAD_CENTRE: (f64, f64) = (0.998, 1e-8);
/// The cosine of the aim within which a missile locks and keeps its lock.
pub const MISSILE_CONE: f64 = 0.9;
/// Targets one round of presses remembers.
const ROUND: usize = 64;

/// Where a seat looks from and what its target must be.
#[derive(Clone, Copy, Debug)]
pub struct SeatView {
    pub position: [f64; 3],
    pub aim: [f64; 3],
    pub team: i32,
    pub body: Option<u32>,
    pub range: f64,
    pub lose_range: f64,
    pub cone: f64,
    pub grace: f64,
}

impl SeatView {
    /// The way to a target: its distance and the cosine of its angle off the aim.
    fn to(&self, at: [f64; 3]) -> ([f64; 3], f64, f64) {
        let d: [f64; 3] = std::array::from_fn(|i| at[i] - self.position[i]);
        let distance = v8math::hypot3(d[0], d[1], d[2]);
        if distance < 1e-6 {
            return (self.aim, distance, 1.0);
        }
        let dir = d.map(|v| v / distance);
        (dir, distance, dir[0] * self.aim[0] + dir[1] * self.aim[1] + dir[2] * self.aim[2])
    }
}

/// Whether nothing solid stands between `from` and the target.
pub fn in_sight(
    collision: &mut CollisionOwner,
    collision_world: usize,
    from: [f64; 3],
    own_body: Option<u32>,
    target: &LockCandidate,
    dir: [f64; 3],
    distance: f64,
) -> bool {
    if distance <= PROVISIONAL_LOCK_LOS_NEAR_M {
        return true;
    }
    let ray = Ray { ox: from[0], oy: from[1], oz: from[2], dx: dir[0], dy: dir[1], dz: dir[2] };
    match collision.ray_hit(collision_world as u32, ray, distance - PROVISIONAL_LOCK_LOS_SHORT_M, own_body.map_or(-1, |k| k as i32)) {
        None => true,
        Some((code, hit)) => {
            code == MISS
                || target.kernel_body == Some(code as u32)
                || hit.distance >= distance - PROVISIONAL_LOCK_LOS_TARGET_TOL_M
        }
    }
}

/// The life of a ship's object as a lock names it, small enough for the wire.
pub fn object_life(life: f64) -> u32 {
    life as u32
}

pub(super) fn names(lock: &SpaceLockState, c: &LockCandidate) -> bool {
    lock.kind == c.kind && lock.target_index == c.index && lock.target_generation == c.generation
}

fn hostile(c: &LockCandidate, team: i32) -> bool {
    c.alive && c.team != 0 && c.team != team
}

/// One seat's target and the state of its lock key.
#[derive(Clone, Copy, Debug)]
pub struct SeatTarget {
    /// The target; `progress` counts how long it has been held and
    /// `lost_los_time` how long it has been out of sight or range.
    pub current: SpaceLockState,
    down: bool,
    down_for: f64,
    round: [u32; ROUND],
    picked: u8,
}

impl Default for SeatTarget {
    fn default() -> Self {
        Self { current: SpaceLockState::default(), down: false, down_for: 0.0, round: [0; ROUND], picked: 0 }
    }
}

impl SeatTarget {
    fn key(c: &LockCandidate) -> u32 {
        ((c.kind as u32) << 24) | (c.index as u32 & 0xff_ffff)
    }

    fn set(&mut self, c: &LockCandidate) {
        self.current = SpaceLockState {
            kind: c.kind,
            target_index: c.index,
            target_generation: c.generation,
            ..Default::default()
        };
    }

    fn remember(&mut self, c: &LockCandidate) {
        let at = usize::from(self.picked) % ROUND;
        self.round[at] = Self::key(c);
        self.picked = (at + 1) as u8;
    }

    /// The target among `candidates`.
    pub fn find<'a>(&self, candidates: &'a [LockCandidate]) -> Option<&'a LockCandidate> {
        if self.current.kind == SpaceLockTargetKind::None {
            return None;
        }
        candidates.iter().find(|c| names(&self.current, c))
    }

    /// The enemy under the sight if there is one, else the one that is both
    /// near and near the aim; none of this round's earlier picks.
    fn best(
        &self,
        view: &SeatView,
        candidates: &[LockCandidate],
        collision: &mut CollisionOwner,
        collision_world: usize,
    ) -> Option<LockCandidate> {
        let mut best: Option<(LockCandidate, f64)> = None;
        for c in candidates {
            if !hostile(c, view.team) || self.round[..usize::from(self.picked)].contains(&Self::key(c)) {
                continue;
            }
            let (dir, distance, cos) = view.to(c.position);
            if distance > view.range || cos < view.cone {
                continue;
            }
            let mut score = distance * distance;
            for (middle, scale) in [UNDER_SIGHT, DEAD_CENTRE] {
                if cos > middle { score *= scale; }
            }
            let cos = v8math::max(cos, 0.1);
            score /= cos * cos;
            if best.is_none_or(|(_, least)| score < least) && in_sight(collision, collision_world, view.position, view.body, c, dir, distance) {
                best = Some((*c, score));
            }
        }
        best.map(|(c, _)| c)
    }

    /// One tick: keep the target, then read the lock key. `key` is the key's
    /// level; a press picks the next target, a long hold lets it go.
    pub fn step(
        &mut self,
        key: bool,
        view: &SeatView,
        dt: f64,
        candidates: &[LockCandidate],
        collision: &mut CollisionOwner,
        collision_world: usize,
    ) {
        self.current.progress += dt;
        if self.current.kind != SpaceLockTargetKind::None {
            match self.find(candidates).filter(|c| hostile(c, view.team)) {
                None => self.current = SpaceLockState::default(),
                Some(c) => {
                    let (dir, distance, _) = view.to(c.position);
                    let kept = distance <= view.lose_range
                        && in_sight(collision, collision_world, view.position, view.body, c, dir, distance);
                    self.current.lost_los_time = if kept { 0.0 } else { self.current.lost_los_time + dt };
                    if self.current.lost_los_time >= view.grace {
                        self.current = SpaceLockState::default();
                    }
                }
            }
        }
        let pressed = key && !self.down;
        self.down = key;
        if !key {
            self.down_for = 0.0;
            return;
        }
        if !pressed {
            let before = self.down_for;
            self.down_for += dt;
            if before < RELEASE_HOLD && self.down_for >= RELEASE_HOLD {
                self.current = SpaceLockState::default();
            }
            return;
        }
        if self.current.progress > NEW_ROUND {
            self.picked = 0;
            if let Some(c) = self.find(candidates).copied() {
                self.remember(&c);
            }
        }
        let mut next = self.best(view, candidates, collision, collision_world);
        if next.is_none() && self.picked > 0 {
            self.picked = 0;
            next = self.best(view, candidates, collision, collision_world);
        }
        if let Some(c) = next {
            self.remember(&c);
            self.set(&c);
        }
    }

    pub(super) fn digest(&self, m: &mut Fnv) {
        let c = &self.current;
        m.small(c.kind as u8);
        m.count(c.target_index);
        m.le(c.target_generation.to_le_bytes());
        m.bits(c.progress);
        m.bits(c.lost_los_time);
        m.small(self.down);
        m.bits(self.down_for);
        m.small(self.picked);
        for &key in &self.round[..usize::from(self.picked)] {
            m.small(key);
        }
    }
}

/// Whether a weapon's missiles lock and home on a player's target.
pub fn seeks(spec: &SpaceWeaponSpec) -> bool {
    spec.ordnance_kind == SpaceOrdnanceKind::Missile && spec.launcher && spec.lock_time > 0.0
}

/// One tick of a player's weapon between shots. It always names the seat's
/// target; only a loaded launcher whose missiles may hit that target builds a
/// lock on it, near the aim and in sight. Anything else starts the lock over.
#[allow(clippy::too_many_arguments)]
pub fn step_player_lock(
    lock: &mut SpaceLockState,
    weapon_index: u8,
    target: Option<&LockCandidate>,
    view: &SeatView,
    spec: &SpaceWeaponSpec,
    ready: bool,
    dt: f64,
    collision: &mut CollisionOwner,
    collision_world: usize,
) {
    let Some(c) = target else {
        *lock = SpaceLockState::default();
        return;
    };
    let allowed = match c.kind {
        SpaceLockTargetKind::Fighter => spec.targets_vehicle,
        SpaceLockTargetKind::Object => spec.targets_building,
        SpaceLockTargetKind::None => false,
    };
    let (dir, distance, cos) = view.to(c.position);
    let builds = ready
        && seeks(spec)
        && allowed
        && names(lock, c)
        && cos >= MISSILE_CONE
        && in_sight(collision, collision_world, view.position, view.body, c, dir, distance);
    if !builds {
        *lock = SpaceLockState {
            weapon_index,
            kind: c.kind,
            target_index: c.index,
            target_generation: c.generation,
            ..Default::default()
        };
        return;
    }
    lock.progress = v8math::min(spec.lock_time, lock.progress + dt);
    lock.locked = lock.progress >= spec.lock_time;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::SPACE_FIXED_DT as DT;
    use bfe_content::bvh::{build, Positions};
    use bfe_content::install::CollisionKernel;

    fn empty() -> (CollisionOwner, usize) {
        let mut c = CollisionOwner::new();
        let at = c.positions(&[]);
        let tree = c.tree(at, &[], &build(Positions::F32(&[]), &[]));
        let w = c.world_new(tree, -1, -1) as usize;
        (c, w)
    }

    /// Enemy craft `index` at `distance` and `degrees` off the nose.
    fn craft(index: usize, distance: f64, degrees: f64) -> LockCandidate {
        let a = degrees.to_radians();
        LockCandidate {
            kind: SpaceLockTargetKind::Fighter, index, generation: 1, team: 2, alive: true,
            position: [distance * v8math::sin(a), 0.0, distance * v8math::cos(a)], kernel_body: None,
        }
    }

    const PILOT: SeatView = SeatView {
        position: [0.0; 3], aim: [0.0, 0.0, 1.0], team: 1, body: None,
        range: 20_000.0, lose_range: 25_000.0, cone: PILOT_CONE, grace: PILOT_GRACE,
    };
    const GUNNER: SeatView = SeatView { range: 2_500.0, lose_range: 3_500.0, cone: GUNNER_CONE, grace: GUNNER_GRACE, ..PILOT };

    struct Seat { target: SeatTarget, view: SeatView, coll: (CollisionOwner, usize) }
    impl Seat {
        fn new(view: SeatView) -> Self { Self { target: Default::default(), view, coll: empty() } }
        fn hold(&mut self, key: bool, seconds: f64, all: &[LockCandidate]) -> Option<usize> {
            for _ in 0..v8math::round(seconds / DT) as u32 {
                self.target.step(key, &self.view, DT, all, &mut self.coll.0, self.coll.1);
            }
            (self.target.current.kind != SpaceLockTargetKind::None).then_some(self.target.current.target_index)
        }
        /// A tap, then `rest` seconds with the key up.
        fn tap(&mut self, rest: f64, all: &[LockCandidate]) -> Option<usize> {
            self.hold(true, DT, all);
            self.hold(false, rest, all)
        }
        fn with_launcher(mut self, spec: SpaceWeaponSpec) -> impl FnMut(bool, &[LockCandidate]) -> SpaceLockState {
            let mut lock = SpaceLockState::default();
            move |key, all: &[LockCandidate]| {
                self.hold(key, DT, all);
                let target = self.target.find(all);
                step_player_lock(&mut lock, 1, target, &self.view, &spec, true, DT, &mut self.coll.0, self.coll.1);
                lock
            }
        }
    }

    #[test]
    fn a_pilot_picks_only_with_the_key_and_any_way_round() {
        let mut s = Seat::new(PILOT);
        let behind = [craft(4, 900.0, 170.0)];
        assert_eq!(s.hold(false, 1.0, &behind), None, "nothing is picked by itself");
        assert_eq!(s.tap(1.0, &behind), Some(4));
        // The one under the sight comes before a nearer one off to the side.
        let both = [craft(1, 100.0, 40.0), craft(2, 3000.0, 5.0)];
        assert_eq!(Seat::new(PILOT).tap(0.1, &both), Some(2));
        // Neither under the sight: near and near the aim.
        assert_eq!(Seat::new(PILOT).tap(0.1, &[craft(1, 400.0, 30.0), craft(2, 3000.0, 20.0)]), Some(1));
        let friend = LockCandidate { team: 1, ..craft(1, 100.0, 0.0) };
        assert_eq!(Seat::new(PILOT).tap(0.1, &[friend, LockCandidate { team: 0, ..friend }]), None);
        assert_eq!(Seat::new(PILOT).tap(0.1, &[craft(1, 20_100.0, 0.0)]), None);
    }

    #[test]
    fn quick_presses_go_round_every_enemy_and_a_long_hold_lets_go() {
        let all = [craft(0, 500.0, 30.0), craft(1, 600.0, 30.0), craft(2, 700.0, 30.0)];
        let mut s = Seat::new(PILOT);
        let picks: Vec<_> = (0..4).map(|_| s.tap(0.1, &all).unwrap()).collect();
        assert_eq!(picks, [0, 1, 2, 0]);
        // After a while with one target a press starts over with the best other.
        assert_eq!(s.tap(1.0, &all), Some(1));
        assert_eq!(s.tap(0.1, &all), Some(0));
        assert_eq!(s.hold(true, 0.25, &all), Some(2));
        assert_eq!(s.hold(true, 0.1, &all), None);
        assert_eq!(s.hold(true, 1.0, &all), None, "the same press picks no other");
    }

    #[test]
    fn a_target_out_of_reach_is_kept_ten_seconds_by_a_pilot_and_two_by_a_gunner() {
        assert_eq!(Seat::new(GUNNER).tap(0.1, &[craft(3, 500.0, 40.0)]), None, "a gunner's must be near the sight");
        for (view, keeps, loses) in [(PILOT, 9.5, 1.0), (GUNNER, 1.5, 1.0)] {
            let mut s = Seat::new(view);
            assert_eq!(s.tap(0.1, &[craft(3, 500.0, 10.0)]), Some(3));
            assert_eq!(s.hold(false, 20.0, &[craft(3, 500.0, 175.0)]), Some(3), "no angle loses it");
            let far = [craft(3, 26_000.0, 10.0)];
            assert_eq!(s.hold(false, keeps, &far), Some(3));
            assert_eq!(s.hold(false, loses, &far), None);
            s.tap(0.1, &[craft(3, 500.0, 10.0)]);
            assert_eq!(s.hold(false, DT, &[LockCandidate { generation: 2, ..craft(3, 500.0, 10.0) }]), None, "gone at once");
        }
    }

    fn launcher(lock_time: f64) -> SpaceWeaponSpec {
        SpaceWeaponSpec {
            ordnance_kind: SpaceOrdnanceKind::Missile, launcher: true, lock_time, lock_on_range: 550.0,
            targets_building: false, ..Default::default()
        }
    }

    #[test]
    fn picking_a_target_never_borrows_time_from_the_sight_or_another_life() {
        let mut tick = Seat::new(PILOT).with_launcher(launcher(4.0 * DT));
        let a = craft(1, 200.0, 0.0);
        let b = craft(2, 250.0, 5.0);
        for _ in 0..10 {
            assert_eq!(tick(false, &[a]), SpaceLockState::default());
        }
        let picked = tick(true, &[a]);
        assert!(names(&picked, &a) && !picked.locked && picked.progress == 0.0);
        assert_eq!(tick(false, &[a]).progress, DT);
        assert_eq!(tick(true, &[a]).progress, 2.0 * DT, "cycling back to the only target keeps its time");
        assert!(!tick(false, &[a]).locked);
        assert!(tick(false, &[a]).locked);
        assert!(tick(true, &[a]).locked, "the same live target keeps a completed lock");
        tick(false, &[a, b]);
        let switched = tick(true, &[a, b]);
        assert!(names(&switched, &b) && !switched.locked && switched.progress == 0.0);
        for _ in 0..3 { assert!(!tick(false, &[b]).locked); }
        assert!(tick(false, &[b]).locked);
        let replacement = LockCandidate { generation: 2, ..b };
        let reused = tick(true, &[replacement]);
        assert!(names(&reused, &replacement) && !reused.locked && reused.progress == 0.0);
        assert_eq!(tick(false, &[LockCandidate { alive: false, ..replacement }]), SpaceLockState::default());
    }

    #[test]
    fn losing_sight_keeps_the_pick_but_restarts_the_launchers_clock() {
        let mut seat = Seat::new(PILOT);
        let (c, world) = &mut seat.coll;
        let wall = [-10., -10., 100., 0., 10., 100., 10., -10., 100.];
        let indices = [0, 1, 2];
        let pos = c.positions(&wall);
        let tree = c.tree(pos, &indices, &build(Positions::F32(&wall), &indices));
        *world = c.world_new(tree, -1, -1) as usize;
        let mut tick = seat.with_launcher(launcher(2.0 * DT));
        let clear = [craft(1, 50.0, 0.0)];
        tick(true, &clear);
        tick(false, &clear);
        assert!(tick(false, &clear).locked);
        let hidden = tick(false, &[craft(1, 150.0, 0.0)]);
        assert!(names(&hidden, &clear[0]) && !hidden.locked && hidden.progress == 0.0);
        let visible = tick(false, &clear);
        assert!(!visible.locked && visible.progress == DT);
        assert!(tick(false, &clear).locked);
    }

    #[test]
    fn a_players_missile_locks_far_past_a_bots_range_and_starts_over_outside_its_cone() {
        let (mut c, w) = empty();
        let mut lock = SpaceLockState::default();
        let mut run = |lock: &mut SpaceLockState, spec: &SpaceWeaponSpec, t: LockCandidate, ready, seconds: f64| {
            for _ in 0..v8math::round(seconds / DT) as u32 {
                step_player_lock(lock, 1, Some(&t), &PILOT, spec, ready, DT, &mut c, w);
            }
        };
        let torpedo = launcher(3.0);
        run(&mut lock, &torpedo, craft(2, 4000.0, 25.0), true, 2.9);
        assert!(!lock.locked && lock.progress > 2.8);
        run(&mut lock, &torpedo, craft(2, 4000.0, 25.0), true, 0.2);
        assert!(lock.locked);
        run(&mut lock, &torpedo, craft(2, 4000.0, 26.5), true, DT);
        assert!(!lock.locked && lock.progress == 0.0 && lock.target_index == 2, "it still names the target");
        run(&mut lock, &torpedo, craft(2, 400.0, 0.0), false, 4.0);
        assert_eq!(lock.progress, 0.0, "no lock while it reloads");
        // A weapon that may not hit buildings names a ship system and never locks it.
        let system = LockCandidate { kind: SpaceLockTargetKind::Object, ..craft(2, 400.0, 0.0) };
        run(&mut lock, &torpedo, system, true, 4.0);
        assert!(lock.kind == SpaceLockTargetKind::Object && lock.progress == 0.0);
        run(&mut lock, &SpaceWeaponSpec { targets_building: true, ..torpedo }, system, true, 4.0);
        assert!(lock.locked);
        // A gun shows the target too.
        run(&mut lock, &SpaceWeaponSpec { launcher: false, ..launcher(0.1) }, craft(5, 400.0, 0.0), true, 1.0);
        assert!(lock.target_index == 5 && !lock.locked);
    }
}
