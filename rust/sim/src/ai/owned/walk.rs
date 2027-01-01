//! Local floor support for Battlefront II infantry. Heights on the planning
//! plane locate corridors horizontally; collision supplies the walking levels.
use crate::{
    ai::nav::{
        executor::PathExecutor,
        math::Vec3,
        swbf2::goto::{drop_check_reaches, DropCheck, DROP_CHECK_REACH},
        swbf2::walk::{
            drive_limit, ProbeKind, DEEP_DROP, DEEP_DROP_LIMIT, DROP, MAX_DROP, PARAPET_DROP,
        },
    },
    movement::{
        soldier::{Mover, GROUND_NORMAL, V3},
        MovementOwner,
    },
    world::owner::World,
};
#[cfg(test)]
use crate::ai::nav::swbf2::{
    graph::Swbf2Hub,
    walk::{Survey, FLOOR_LIMIT},
};
use three::Vector3;
#[cfg(test)]
mod interior;
mod pocket;
mod steering;
mod work;
pub(crate) use pocket::{spawn_hubs, spawn_shut_in};
use work::Work;

#[cfg(test)]
std::thread_local! {
    static TEST_CASTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn test_cast_count() -> usize {
    TEST_CASTS.with(std::cell::Cell::get)
}

fn count_ray(world: &mut World) {
    #[cfg(test)]
    TEST_CASTS.with(|c| c.set(c.get() + 1));
    world.ai.sync_rays();
    world.ai.rays = world.ai.rays.saturating_add(1);
}

fn cast(world: &mut World, p: Vec3, d: [f64; 3], far: f64) -> Option<crate::units::world::CastHit> {
    count_ray(world);
    let id = crate::units::f3::collision_world_in(&world.units);
    crate::units::native::cast_static_in(
        world,
        id,
        &Vector3::new(p.x, p.y, p.z),
        &Vector3::new(d[0], d[1], d[2]),
        far,
        true,
    )
}

/// Whether `n` more rays fit in this tick's ray room (`TICK_RAY_ROOM`, less the rays held for a waiting walk's drop
/// check).
pub(super) fn ray_room(world: &mut World, n: u32) -> bool {
    world.ai.sync_rays();
    world.ai.rays.saturating_add(n) <= TICK_RAY_ROOM.saturating_sub(world.ai.drop_held)
}

/// The rays left in this tick's room for every user but the waiting walk's drop check.
fn rays_left(world: &World) -> usize {
    TICK_RAY_ROOM.saturating_sub(world.ai.drop_held).saturating_sub(world.ai.rays) as usize
}

/// How far below a goal its floor is looked for.
pub(super) const COLUMN_DEPTH: f64 = 1024.;

/// What a soldier would stand on below `p`, a raised platform or a bridge that moves among it.
fn cast_below(world: &mut World, p: Vec3, far: f64) -> Option<crate::units::world::CastHit> {
    count_ray(world);
    let id = crate::units::f3::collision_world_in(&world.units);
    crate::units::native::scenery_below(world, id, &Vector3::new(p.x, p.y, p.z), far)
}

pub(super) fn leg_floor(world: &mut World, p: Vec3) -> Option<Vec3> {
    let hit = cast_below(world, Vec3::new(p.x, p.y + 0.5, p.z), 8.5)?;
    (hit.normal.y > GROUND_NORMAL).then_some(Vec3::new(p.x, hit.point.y, p.z))
}

/// [`leg_floor`] for a flag carrier's way (not counted in the ray room: `unbudgeted`).
pub(super) fn carrier_floor(world: &mut World, p: Vec3) -> Option<Vec3> {
    unbudgeted(world, |world| leg_floor(world, p))
}

pub(super) fn support(world: &mut World, p: Vec3, above: f64, below: f64) -> Option<Vec3> {
    let hit = cast(
        world,
        Vec3::new(p.x, p.y + above, p.z),
        [0., -1., 0.],
        above + below,
    )?;
    (hit.normal.y > GROUND_NORMAL).then_some(Vec3::new(p.x, hit.point.y, p.z))
}

/// Runs `f`, a query of the bots' movement itself (a floor under a step or a goal, a wall test, a line to an
/// approach): it cannot wait, so its rays are cast whenever asked and are not counted in the tick's ray room. The
/// room bounds the work that can wait (the probe's checks, the drop checks), so the part of it held for the oldest
/// waiting walk stays that walk's whatever else the tick casts.
fn unbudgeted<R>(world: &mut World, f: impl FnOnce(&mut World) -> R) -> R {
    world.ai.sync_rays();
    let before = world.ai.rays;
    let out = f(world);
    let spent = world.ai.rays.saturating_sub(before);
    world.ai.rays -= spent;
    out
}

/// The floor under `p` for the bots' movement (not counted in the ray room: `unbudgeted`).
pub(super) fn floor_at(world: &mut World, p: Vec3, above: f64, below: f64) -> Option<Vec3> {
    unbudgeted(world, |world| support(world, p, above, below))
}

/// Probe the floor nearest the soldier first. Starting the second ray at
/// the top of a possible jump keeps a higher ceiling out of the search.
pub(super) fn landing_floor(world: &mut World, point: Vec3) -> Option<Vec3> {
    floor_at(world, point, 0.32, 1.25).or_else(|| floor_at(world, point, 2.5, MAX_DROP))
}

/// Whether a soldier at `at` sees a goal's approach (not counted in the ray room: `unbudgeted`).
pub(super) fn sees_approach(world: &mut World, at: Vec3, target: Vec3) -> bool {
    unbudgeted(world, |world| sees_approach_in(world, at, target))
}

fn sees_approach_in(world: &mut World, at: Vec3, target: Vec3) -> bool {
    let start = Vec3::new(at.x, at.y + 1.4, at.z);
    let delta = [
        target.x - start.x,
        target.y + 0.85 - start.y,
        target.z - start.z,
    ];
    let length = v8math::hypot(v8math::hypot(delta[0], delta[2]), delta[1]);
    length <= 0.05 || cast(world, start, delta.map(|x| x / length), length - 0.05).is_none()
}

/// Whether a wall stands within `within` metres on the way from a soldier at `a` to a route point at `b`: one ray
/// against the soldier collision from knee height at `a` toward knee height over the floor found under `b` at `a`'s
/// level. A wall (|n.y| < 0.3, the mover's own wall test) blocks; a floor or ramp does not. A rule of ours. Not
/// counted in the ray room (`unbudgeted`).
pub(super) fn wall_between(world: &mut World, a: Vec3, b: Vec3, within: f64) -> bool {
    unbudgeted(world, |world| wall_between_in(world, a, b, within))
}

fn wall_between_in(world: &mut World, a: Vec3, b: Vec3, within: f64) -> bool {
    if ![a.x, a.y, a.z, b.x, b.y, b.z].into_iter().all(f64::is_finite) {
        return false;
    }
    let floor = support(world, Vec3::new(b.x, a.y, b.z), 0.5, 8.).map_or(a.y, |f| f.y);
    wall_toward(world, a, Vec3::new(b.x, floor, b.z), within)
}

/// [`wall_between`] toward `b` standing on its floor already (`b.y`): the one wall ray, counted in the ray room (a
/// corner step's search, which checks the room first).
pub(super) fn wall_toward(world: &mut World, a: Vec3, b: Vec3, within: f64) -> bool {
    wall_ray(world, a, b, within, None)
}

pub(super) fn exit_wall(world: &mut World, a: Vec3, b: Vec3, feet: Vec3) -> bool {
    wall_ray(world, a, b, f64::INFINITY, Some(feet))
}

fn wall_ray(world: &mut World, a: Vec3, b: Vec3, within: f64, feet: Option<Vec3>) -> bool {
    const KNEE: f64 = 0.6;
    if ![a.x, a.y, a.z, b.x, b.y, b.z].into_iter().all(f64::is_finite) {
        return false;
    }
    let floor = b.y;
    let start = Vec3::new(a.x, a.y + KNEE, a.z);
    let delta = [b.x - start.x, floor + KNEE - start.y, b.z - start.z];
    let length = v8math::hypot(v8math::hypot(delta[0], delta[2]), delta[1]);
    let reach = v8math::min(length, within);
    // Points far apart enough to overflow the length give no direction: no ray, no wall.
    if !(length.is_finite() && length > 0.05 && reach > 0.0) {
        return false;
    }
    let d = delta.map(|x| x / length);
    let hit = if let Some(p) = feet {
        count_ray(world);
        let id = crate::units::f3::collision_world_in(&world.units);
        crate::units::native::cast_approach_in(
            world, id, &Vector3::new(start.x, start.y, start.z),
            &Vector3::new(d[0], d[1], d[2]), reach, [p.x, p.y, p.z],
        )
    } else {
        cast(world, start, d, reach)
    };
    hit.is_some_and(|hit| hit.normal.y.abs() < 0.3)
}

/// Spacing of the drop samples along a short walk.
pub(crate) const DROP_SPACING: f64 = 1.5;
/// The drop check's rays in one tick, across all bots (about a millisecond at the worst measured ray cost).
pub(crate) const DROP_RAYS_PER_TICK: usize = 64;
/// The rays the ground probe's budgeted users cast in one tick: the most the second simulation batch's Classic
/// battles cast in a tick (249) less the few a check casts past its share (measured: up to 6). The drop check
/// starts only when its rays fit under it, and a probe check is given only the rays left under it (a check that
/// can wait goes on next tick). A rule of ours for cost.
pub(crate) const TICK_RAY_ROOM: u32 = 241;
/// The rays held at a tick's start, out of both `TICK_RAY_ROOM` and `DROP_RAYS_PER_TICK`, for the oldest walk that
/// waits for its drop check (the direct line and the two legs of its detour, `DROP_CHECK_REACH / DROP_SPACING` samples
/// each): its check is cast that tick, within the room, whatever the other users spend.
pub(crate) const DROP_HOLD: u32 = 60;
/// The rays of a floor check's setup (up to five under the start, one under the end, two of headroom): its first
/// piece, cast only when it fits.
const FLOOR_SETUP_RAYS: usize = 8;

/// Whether a soldier's straight walk from `a` to `b` passes over a drop: the floor is sampled every
/// [`DROP_SPACING`] along the flat line, and a sample whose downward ray meets nothing (floor, slope or wall
/// top) from 1 m above the higher end to 3 m below the lower end is a drop; the check stops at the earliest such
/// sample. [`DropCheck::Unseen`] for a walk it never checks (beyond [`drop_check_reaches`], the one rule for its
/// reach, not a finite line, or no ground probe); [`DropCheck::Wait`] when the tick's ray allowance cannot cover the
/// walk's samples (a check starts only when its worst case fits, so none is cut short). A rule of ours (Utapau's
/// sinkhole rim: a short walk from the rim to the post platform cut the corner over the void).
pub(super) fn drop_between(world: &mut World, a: Vec3, b: Vec3) -> DropCheck {
    drop_between_in(world, a, b, false)
}

/// [`drop_between`] for the walk the tick's held rays are for (the oldest waiting for its check): its rays come out
/// of what is held (`DROP_HOLD`), so the tick's other users cannot spend them first; past what is held it is an
/// ordinary check.
pub(super) fn drop_between_forced(world: &mut World, a: Vec3, b: Vec3) -> DropCheck {
    drop_between_in(world, a, b, true)
}

fn drop_between_in(world: &mut World, a: Vec3, b: Vec3, forced: bool) -> DropCheck {
    if ![a.x, a.y, a.z, b.x, b.y, b.z].into_iter().all(f64::is_finite) || !drop_check_reaches(a, b) {
        return DropCheck::Unseen;
    }
    let length = v8math::hypot(b.x - a.x, b.z - a.z);
    if length <= DROP_SPACING {
        return DropCheck::Clear;
    }
    // No probe to look with: never checked, so never waited for.
    if world.ai.ground_probe.is_none() {
        return DropCheck::Unseen;
    }
    let steps = v8math::trunc(length / DROP_SPACING) as usize;
    world.ai.sync_rays();
    let held = world.ai.drop_held as usize;
    // The held rays are spent from the hold and the allowance together, so the room the others see stays the same.
    // Even these never take the tick past its room: rays cast outside the budgets (a floor under a goal, a wall
    // test) may have used it, and then the walk waits for the next tick's hold.
    let from_hold = forced && steps <= held && world.ai.rays as usize + steps <= TICK_RAY_ROOM as usize;
    if from_hold {
        world.ai.drop_held -= steps as u32;
    } else if rays_left(world) < steps {
        // The tick's other rays come first: a check that would take the tick past its room waits.
        return DropCheck::Wait;
    }
    let keep = if from_hold { 0 } else { world.ai.drop_held as usize };
    let Some(probe) = world.ai.ground_probe.as_mut() else {
        if from_hold {
            world.ai.drop_held += steps as u32;
        }
        return DropCheck::Unseen;
    };
    if !probe.take_drop_rays(steps, keep) {
        if from_hold {
            world.ai.drop_held += steps as u32;
        }
        return DropCheck::Wait;
    }
    let mut floor = a.y;
    let mut used = 0;
    let mut found = false;
    for i in 1..=steps {
        let t = i as f64 * DROP_SPACING / length;
        let top = floor + 1.5;
        let p = Vec3::new(a.x + (b.x - a.x) * t, top, a.z + (b.z - a.z) * t);
        used += 1;
        match cast_below(world, p, 4.5) {
            Some(hit) if hit.point.y >= floor - 0.5 || hit.normal.y > GROUND_NORMAL => {
                floor = hit.point.y;
            }
            _ => {
                found = true;
                break;
            }
        }
    }
    if let Some(probe) = world.ai.ground_probe.as_mut() {
        probe.return_drop_rays(steps - used);
    }
    if from_hold {
        world.ai.drop_held += (steps - used) as u32;
    }
    if found { DropCheck::Drop } else { DropCheck::Clear }
}

/// How far above the floor last found along a walk [`edge_between`] looks for the next: a rise steeper than a soldier
/// walks up is a wall, not an edge.
const EDGE_RISE: f64 = 2.;
/// How far below the floor last found along a walk [`edge_between`] looks for the next: a drop a soldier lands from.
const EDGE_DROP: f64 = 3.;

/// Whether a soldier's straight walk from `a` toward `b` takes him off a floor's edge: the floor is followed every
/// [`DROP_SPACING`] along the flat line and at its end, each sample looked for from [`EDGE_RISE`] above the floor
/// found before it to [`EDGE_DROP`] below; a sample with nothing standable under it is an edge. Unlike [`drop_between`] it is for
/// walks with no route to look along (a recovery's), so it follows the floor rather than the line's ends (a recovery's
/// point may lie metres above or below the floor), never waits, and is not counted in the ray room (`unbudgeted`).
pub(super) fn edge_between(world: &mut World, a: Vec3, b: Vec3) -> bool {
    if !world.ai.edge_walks || ![a.x, a.y, a.z, b.x, b.z].into_iter().all(f64::is_finite) {
        return false;
    }
    let length = v8math::hypot(b.x - a.x, b.z - a.z);
    if length <= 0.25 || !length.is_finite() {
        return false;
    }
    // Match the routed walk's lookahead. Bound the immediate check to
    // twenty local samples even when a recovery picked a far-away point.
    let reach = v8math::min(length, DROP_CHECK_REACH);
    let steps = v8math::ceil(reach / DROP_SPACING) as usize;
    unbudgeted(world, |world| {
        let mut floor = a.y;
        for i in 1..=steps {
            let t = v8math::min(i as f64 * DROP_SPACING, reach) / length;
            let p = Vec3::new(a.x + (b.x - a.x) * t, floor, a.z + (b.z - a.z) * t);
            match cast_below(world, Vec3::new(p.x, floor + EDGE_RISE, p.z), EDGE_RISE + EDGE_DROP) {
                Some(hit) if hit.point.y >= floor - 0.5 || hit.normal.y > GROUND_NORMAL => floor = hit.point.y,
                _ => return true,
            }
        }
        false
    })
}

fn headroom(world: &mut World, p: Vec3) -> bool {
    cast(world, Vec3::new(p.x, p.y + 0.12, p.z), [0., 1., 0.], 1.6).is_none()
}

/// How far a floor line has come.
#[derive(Clone, Copy)]
struct Line {
    start: Vec3,
    end: Vec3,
    at: Vec3,
    step: usize,
}

/// Walkable floor under a straight line. It stops between two steps when
/// `work` is spent, with its place in `line`.
fn floor_line(
    world: &mut World,
    a: Vec3,
    b: Vec3,
    line: &mut Option<Line>,
    work: &mut Work,
) -> Option<bool> {
    if line.is_none() {
        if ![a.x, a.y, a.z, b.x, b.y, b.z]
            .into_iter()
            .all(f64::is_finite)
        {
            return Some(false);
        }
        // The setup's rays (up to five under the start, one under the end, two of headroom) start only when they
        // all fit; otherwise the check goes on next tick.
        if !work.fits(FLOOR_SETUP_RAYS) {
            return None;
        }
        // A narrow crease can place the centre ray on a steep face while the
        // soldier still has ground under its footprint.
        let mut ground = |dx, dz| {
            work.cast();
            support(world, Vec3::new(a.x + dx, a.y, a.z + dz), 0.32, 1.25)
        };
        let Some(start) = ground(0., 0.).or_else(|| {
            [(0.25, 0.), (-0.25, 0.), (0., 0.25), (0., -0.25)]
                .into_iter()
                .find_map(|(dx, dz)| ground(dx, dz))
        }) else {
            return Some(false);
        };
        if a == b {
            work.cast();
            return Some(headroom(world, start));
        }
        work.cast();
        let Some(end) = support(world, b, 0.32, 1.25) else {
            return Some(false);
        };
        let span = v8math::hypot(end.x - start.x, end.z - start.z);
        if span > 256. {
            return Some(false);
        }
        work.cast();
        if !headroom(world, start) {
            return Some(false);
        }
        work.cast();
        if !headroom(world, end) {
            return Some(false);
        }
        if span < 0.01 {
            return Some((start.y - end.y).abs() < 0.15);
        }
        *line = Some(Line {
            start,
            end,
            at: start,
            step: 1,
        });
    }
    let l = line.as_mut().unwrap();
    let (dx, dz) = (l.end.x - l.start.x, l.end.z - l.start.z);
    let span = v8math::hypot(dx, dz);
    let normal = [-dz / span, dx / span];
    let steps = (span / 0.7).ceil() as usize;
    while l.step <= steps {
        // A step's five rays (the floor, headroom, three across) start only when they all fit.
        if work.spent() || !work.fits(5) {
            return None;
        }
        let p = l.at;
        let t = l.step as f64 / steps as f64;
        let at = Vec3::new(l.start.x + t * dx, p.y, l.start.z + t * dz);
        work.cast();
        let Some(q) = support(world, at, 0.65, 0.75) else {
            return Some(false);
        };
        work.cast();
        if !headroom(world, q) {
            return Some(false);
        }
        let dist = v8math::sqrt(
            (q.x - p.x) * (q.x - p.x) + (q.y - p.y) * (q.y - p.y) + (q.z - p.z) * (q.z - p.z),
        );
        let dir = [(q.x - p.x) / dist, (q.y - p.y) / dist, (q.z - p.z) / dist];
        for side in [-0.42, 0., 0.42] {
            let origin = Vec3::new(p.x + side * normal[0], p.y + 0.85, p.z + side * normal[1]);
            work.cast();
            if cast(world, origin, dir, dist + 0.12).is_some() {
                return Some(false);
            }
        }
        l.at = q;
        l.step += 1;
    }
    Some((l.at.y - l.end.y).abs() <= 0.32)
}

/// A direct walking check outside a navigation order uses the combat allowance.
pub fn line_of_walk(world: &mut World, a: Vec3, b: Vec3) -> bool {
    if let Some(probe) = world.ai.ground_probe.as_mut() {
        let Some(left) = probe.direct_checks.checked_sub(1) else {
            return false;
        };
        probe.direct_checks = left;
    }
    try_crosses(world, a, b, 0, ProbeKind::Direct).unwrap_or(false)
}

/// Whether a soldier can walk, jump or drop from `a` to `b`. `None` when the
/// tick's work allowance for `kind` is spent before that is known.
pub(crate) fn try_crosses(
    world: &mut World,
    a: Vec3,
    b: Vec3,
    movement: u8,
    kind: ProbeKind,
) -> Option<bool> {
    if ![a.x, a.y, a.z, b.x, b.y, b.z]
        .into_iter()
        .all(f64::is_finite)
    {
        return Some(false);
    }
    world.ai.sync_rays();
    let Some(mut probe) = world.ai.ground_probe.take() else {
        return Some(false);
    };
    let result = probe.check(world, a, b, movement, kind);
    world.ai.ground_probe = Some(probe);
    result
}

/// Only movement parameters that can affect a normal standing jump enter
/// the survey. Classes with the same parameters share a physical trial.
#[derive(Clone, Copy, PartialEq)]
struct JumpMotion {
    speed: f64,
    strafe: f64,
    turn: f64,
    pitch: f64,
    jump: f64,
    accel: f64,
    scale: [f64; 3],
    threshold: [f64; 3],
    pitch_limits: [f64; 2],
}

impl JumpMotion {
    fn apply(self, mover: &mut Mover) {
        mover.max_speed = self.speed;
        mover.max_strafe = self.strafe;
        mover.max_turn = self.turn;
        mover.max_pitch = self.pitch;
        mover.max_jump = self.jump;
        mover.accel = self.accel;
        mover.scale = self.scale;
        mover.threshold = self.threshold;
        mover.pitch_limits = self.pitch_limits;
    }
}

/// How far a driven body has come.
struct Drive {
    executor: PathExecutor,
    best: f64,
    idle: usize,
    last_ground: f64,
    tick: usize,
    jumped: bool,
}

/// A ground check that can stop between two steps and go on in a later tick.
struct Check {
    a: Vec3,
    b: Vec3,
    movement: u8,
    /// The tick in which it was asked or last gone on with.
    tick: u32,
    line: Option<Line>,
    drive: Option<Drive>,
}

impl Check {
    fn new(a: Vec3, b: Vec3, movement: u8, tick: u32) -> Self {
        Self {
            a,
            b,
            movement,
            tick,
            line: None,
            drive: None,
        }
    }
    fn asks(&self, a: Vec3, b: Vec3, movement: u8) -> bool {
        movement == self.movement && a == self.a && b == self.b
    }
    fn key(&self) -> Asked {
        asked(self.a, self.b, self.movement)
    }
}

/// What a check asks (its two ends and the movement), the key of its request in a slot's lines.
type Asked = [f64; 7];

fn asked(a: Vec3, b: Vec3, movement: u8) -> Asked {
    [a.x, a.y, a.z, b.x, b.y, b.z, f64::from(movement)]
}

/// Room in a slot's lines: one request (and one answer) for every soldier that asks.
const PROBE_ASKS: usize = 256;

/// The private body of one kind of check: the one check in progress (it ran out of work; the slot's mover holds
/// its place), the requests waiting behind it (`ai::line`, oldest first, none dropped), and the answers waiting to
/// be read.
struct Slot {
    mover: u32,
    steering: steering::Steering,
    stopped: Option<Check>,
    waiting: crate::ai::line::Line<Asked, ()>,
    finished: crate::ai::line::Line<Asked, bool>,
    resumed: Option<u32>,
}

/// Private movers serve clearance checks during the battle and stay out of the live mover arena.
pub(super) struct GroundProbe {
    movement: MovementOwner,
    slots: [Slot; ProbeKind::SLOTS],
    epoch: (u64, u64),
    flags: Vec<u8>,
    enabled: usize,
    moves: usize,
    tick: Option<u32>,
    direct_checks: usize,
    work: usize,
    drop_rays: usize,
}

impl GroundProbe {
    // Combat can ask about a walking line before it places a navigation order.
    const DIRECT_CHECKS: usize = 16;
    /// A stopped check, and its answer, lapse when nothing asks for them this long.
    const KEEP: u32 = 8;

    /// The tick the probe's allowances are for.
    pub(super) fn tick(&self) -> Option<u32> {
        self.tick
    }

    pub(super) fn begin_tick(&mut self, tick: u32) {
        if self.tick != Some(tick) {
            self.tick = Some(tick);
            self.direct_checks = Self::DIRECT_CHECKS;
            self.work = 0;
            self.drop_rays = DROP_RAYS_PER_TICK;
        }
    }

    pub(super) fn has_work(&self, kind: ProbeKind) -> bool {
        self.work < kind.allowance()
    }

    #[cfg(test)]
    pub(crate) fn work_used(&self) -> usize {
        self.work
    }

    pub(super) fn new(world: &mut World) -> Self {
        let mut movement = MovementOwner::new();
        movement
            .flags_mut()
            .copy_from_slice(world.movement.flags_mut());
        let id = crate::units::f3::collision_world_in(&world.units);
        let slots = [(); ProbeKind::SLOTS].map(|_| {
            let mover = movement.new_mover(id, |m| {
                m.step_family = bfe_family::GameFamily::Swbf2;
            });
            movement.reserve_mover(mover, 256, 16, 512);
            Slot {
                mover,
                steering: steering::Steering::new(),
                stopped: None,
                waiting: crate::ai::line::Line::with_capacity(PROBE_ASKS),
                finished: crate::ai::line::Line::with_capacity(PROBE_ASKS),
                resumed: None,
            }
        });
        movement.prepare_world_gathers(&world.collision.state, id);
        Self {
            movement,
            slots,
            epoch: (0, 0),
            flags: Vec::with_capacity(crate::collision::MAX_BODIES),
            enabled: 0,
            moves: 0,
            tick: None,
            direct_checks: Self::DIRECT_CHECKS,
            work: 0,
            drop_rays: DROP_RAYS_PER_TICK,
        }
    }

    /// Reserve `n` rays of the tick's drop-check allowance, leaving `keep` (held for a waiting walk); false (and
    /// nothing taken) when they do not fit.
    pub(super) fn take_drop_rays(&mut self, n: usize, keep: usize) -> bool {
        if n.saturating_add(keep) > self.drop_rays {
            return false;
        }
        self.drop_rays -= n;
        true
    }

    /// Give back reserved rays a check did not cast.
    pub(super) fn return_drop_rays(&mut self, n: usize) {
        self.drop_rays = (self.drop_rays + n).min(DROP_RAYS_PER_TICK);
    }

    /// Follow the live collision bodies. Stopped checks belong to the bodies they met.
    fn observe(&mut self, world: &mut World) {
        let state = &world.collision.state;
        let id = crate::units::f3::collision_world_in(&world.units);
        let Some(scene) = state.worlds.get(id) else {
            return;
        };
        let bodies = scene.order.len().min(crate::collision::MAX_BODIES);
        let flags = &world.movement.flags_mut()[..bodies];
        let epoch = (scene.version, state.fixed_version);
        if self.epoch != epoch || self.flags != flags {
            self.epoch = epoch;
            self.flags.clear();
            self.flags.extend_from_slice(flags);
            self.enabled = scene
                .order
                .iter()
                .zip(flags)
                .filter(|(_, &on)| on != 0)
                .count();
            self.moves = scene
                .order
                .iter()
                .filter(|&&b| state.bodies[b as usize].moving)
                .count();
            self.movement.flags_mut()[..bodies].copy_from_slice(flags);
            for slot in &mut self.slots {
                // Answers about the old bodies go; a check in progress starts again on the new ones, first in line.
                if let Some(check) = slot.stopped.take() {
                    slot.waiting.put_back(0, check.key(), f64::from(check.tick), ());
                }
                slot.finished.clear();
            }
        }
    }

    fn check(
        &mut self,
        world: &mut World,
        a: Vec3,
        b: Vec3,
        movement: u8,
        kind: ProbeKind,
    ) -> Option<bool> {
        self.observe(world);
        let tick = self.tick.unwrap_or(0);
        // A check whose asker cannot wait for it (a direct line, a question, a turn) is answered now, as the shipped
        // game answers it: only its kind's work allowance bounds it, not the ray room (`go_on`).
        let fits = |probe: &Self, world: &mut World| {
            probe.has_work(kind) && (!kind.waits() || ray_room(world, FLOOR_SETUP_RAYS as u32))
        };
        if kind.waits() {
            self.serve(world, kind, tick);
            let key = asked(a, b, movement);
            let slot = &mut self.slots[kind.slot()];
            if let Some(done) = slot.finished.get(key) {
                return Some(done.what);
            }
            if let Some(check) = slot.stopped.as_mut().filter(|c| c.asks(a, b, movement)) {
                // Its requester still asks: it keeps its place however long the stall.
                check.tick = tick;
                return None;
            }
            // A request starts at once only with nothing of its kind ahead of it and room for its first piece (the
            // floor setup's rays); otherwise it waits in the line, its place kept, and is served oldest first.
            if slot.stopped.is_some() || !slot.waiting.is_empty() || !fits(self, world) {
                self.slots[kind.slot()].waiting.ask(key, f64::from(tick), ());
                return None;
            }
        } else if !fits(self, world) {
            return None;
        }
        let mut check = Check::new(a, b, movement, tick);
        let result = self.go_on(world, &mut check, kind);
        if result.is_none() && kind.waits() {
            self.slots[kind.slot()].stopped = Some(check);
        }
        result
    }

    /// Once a tick, while work and rays last: the check in progress goes on, then the waiting requests start
    /// oldest first, each finished answer kept for its requester (`KEEP` ticks). A request whose requester stopped
    /// asking, or a check in progress nothing went on with, lapses after `KEEP` ticks.
    fn serve(&mut self, world: &mut World, kind: ProbeKind, tick: u32) {
        let s = kind.slot();
        if self.slots[s].resumed == Some(tick) {
            return;
        }
        self.slots[s].resumed = Some(tick);
        let now = f64::from(tick);
        self.slots[s].finished.forget_unasked(now, f64::from(Self::KEEP));
        self.slots[s].waiting.forget_unasked(now, f64::from(Self::KEEP));
        while self.has_work(kind) && ray_room(world, FLOOR_SETUP_RAYS as u32) {
            let mut check = match self.slots[s].stopped.take() {
                Some(check) if tick.abs_diff(check.tick) <= Self::KEEP => check,
                Some(_) => continue,
                None => match self.slots[s].waiting.take_first() {
                    Some(next) => {
                        let k = next.who;
                        Check::new(Vec3::new(k[0], k[1], k[2]), Vec3::new(k[3], k[4], k[5]), k[6] as u8, tick)
                    }
                    None => break,
                },
            };
            let result = self.go_on(world, &mut check, kind);
            check.tick = tick;
            match result {
                Some(clear) => {
                    self.slots[s].finished.ask(check.key(), now, clear);
                }
                None => {
                    self.slots[s].stopped = Some(check);
                    break;
                }
            }
        }
    }

    /// Goes on with `check` while its kind's work allowance lasts. A check that can wait also stops where the ray
    /// room ends; one that cannot is not counted in the room (`unbudgeted`), as the movement's own rays.
    fn go_on(&mut self, world: &mut World, check: &mut Check, kind: ProbeKind) -> Option<bool> {
        let left = kind.allowance().saturating_sub(self.work);
        let (result, used) = if kind.waits() {
            let mut work = Work::new(left, self.enabled, self.moves).with_rays(rays_left(world));
            let result = self.walk(world, check, kind.slot(), &mut work);
            (result, work.used())
        } else {
            let mut work = Work::new(left, self.enabled, self.moves);
            unbudgeted(world, |world| {
                let result = self.walk(world, check, kind.slot(), &mut work);
                (result, work.used())
            })
        };
        self.work += used;
        result
    }

    /// The floor under the whole line, then the body driven along it.
    fn walk(
        &mut self,
        world: &mut World,
        check: &mut Check,
        slot: usize,
        work: &mut Work,
    ) -> Option<bool> {
        let (a, b, movement) = (check.a, check.b, check.movement);
        if check.drive.is_none() {
            if movement == 0 && !floor_line(world, a, b, &mut check.line, work)? {
                return Some(false);
            }
            if a.x == b.x && a.z == b.z {
                return Some(true);
            }
        }
        let (jump, parapet_drop, drop_limit) = if movement == DROP {
            (false, false, MAX_DROP)
        } else if movement == DEEP_DROP {
            (false, false, DEEP_DROP_LIMIT)
        } else if movement == PARAPET_DROP {
            (true, true, DEEP_DROP_LIMIT)
        } else {
            (movement != 0, false, 0.75)
        };
        self.drive_profile(
            world,
            slot,
            a,
            b,
            jump,
            parapet_drop,
            drop_limit,
            None,
            &mut check.drive,
            work,
        )
    }

    /// The survey drives a body without a limit on its work.
    #[cfg_attr(not(test), allow(dead_code))]
    fn drive(
        &mut self,
        world: &mut World,
        a: Vec3,
        b: Vec3,
        jump: bool,
        drop_limit: f64,
        profile: Option<JumpMotion>,
    ) -> bool {
        let work = &mut Work::unlimited();
        self.drive_profile(
            world,
            0,
            a,
            b,
            jump,
            false,
            drop_limit,
            profile,
            &mut None,
            work,
        ) == Some(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn drive_profile(
        &mut self,
        world: &mut World,
        slot: usize,
        a: Vec3,
        b: Vec3,
        jump: bool,
        parapet_drop: bool,
        drop_limit: f64,
        profile: Option<JumpMotion>,
        drive: &mut Option<Drive>,
        work: &mut Work,
    ) -> Option<bool> {
        let span = v8math::hypot(b.x - a.x, b.z - a.z);
        if span > 256. {
            return Some(false);
        }
        let Self {
            movement, slots, ..
        } = self;
        let Slot {
            mover: id,
            steering,
            ..
        } = &mut slots[slot];
        let id = *id;
        if drive.is_none() {
            let mover = movement.mover(id);
            *mover = Mover::new(mover.world);
            // It drives as the probe always has, but climbs steps by the 2005
            // body's rule, so it finds no step the soldier it routes for refuses.
            mover.step_family = bfe_family::GameFamily::Swbf2;
            mover.max_speed = 6.5;
            mover.max_strafe = 4.5;
            mover.max_jump = 7.5;
            mover.max_turn = 6.;
            mover.max_pitch = 4.;
            mover.accel = 70.;
            if let Some(profile) = profile {
                profile.apply(mover);
            }
            mover.position = V3::new(a.x, a.y, a.z);
            mover.settled = mover.position;
            mover.grounded = true;
            if parapet_drop {
                mover.state_time = 1.0;
            }
            // A waypoint can be entered while turning and decelerating.
            mover.velocity = if profile.is_some() {
                V3::ZERO
            } else {
                V3::new(0.55, 0., 0.)
            };
            *drive = Some(Drive {
                executor: steering.start(a, b, mover),
                best: f64::INFINITY,
                idle: 0,
                last_ground: a.y,
                tick: 0,
                jumped: false,
            });
        }
        let d = drive.as_mut().unwrap();
        while d.tick < drive_limit(span) {
            if work.spent() {
                return None;
            }
            let m = movement.mover(id);
            if !jump && d.last_ground - m.position.y > drop_limit {
                // A descending capsule can lose contact briefly on a supported slope.
                let feet = Vec3::new(m.position.x, m.position.y, m.position.z);
                work.cast();
                if support(world, feet, 0.15, 0.75).is_none() {
                    return Some(false);
                }
                d.last_ground = m.position.y;
            }
            if m.grounded {
                d.last_ground = m.position.y;
            }
            let dx = b.x - m.position.x;
            let dz = b.z - m.position.z;
            let left = v8math::hypot(dx, dz);
            if left < 0.32 && (m.position.y - b.y).abs() < 0.4 && m.grounded {
                return Some(true);
            }
            if left + 0.1 < d.best {
                d.best = left;
                d.idle = 0;
            } else {
                d.idle += 1;
            }
            if d.idle > 90 || m.position.y < v8math::min(a.y, b.y) - 1.5 {
                return Some(false);
            }
            let mut input = if parapet_drop {
                steering.tick_aim(&mut d.executor, m, Some(b), m.position.y <= b.y + 0.75)
            } else {
                steering.tick(&mut d.executor, m)
            };
            if parapet_drop {
                if !d.jumped && m.grounded && d.idle >= 4 && left > 0.25 {
                    let (fx, fz) = (v8math::sin(m.aim_yaw), v8math::cos(m.aim_yaw));
                    if fx * dx + fz * dz > 0.7 * left {
                        input.jump = true;
                        input.right = 0.0;
                        input.forward = v8math::max(input.forward, 0.75);
                        d.jumped = true;
                    }
                }
            } else {
                input.jump = jump && d.tick == usize::from(profile.is_none());
            }
            m.forget_climb();
            movement.advance(&mut world.collision.state, id, &input, 1. / 60.);
            let climbs = movement.mover(id).tried_climb();
            work.step(movement.gathered_triangles(), climbs);
            d.tick += 1;
        }
        Some(false)
    }
}

#[cfg(test)]
pub(super) struct GroundSurvey<'a> {
    world: &'a mut World,
    pub(super) probe: GroundProbe,
    bottom: f64,
    top: f64,
    sectors: Vec<interior::Sector>,
    doors: Vec<Vec3>,
    jump_motions: Option<Vec<JumpMotion>>,
}

#[cfg(test)]
impl<'a> GroundSurvey<'a> {
    pub fn new(world: &'a mut World, bounds: Option<&bfe_content::Value>) -> Self {
        let y = |key| bounds?.get(key)?.at(1)?.as_f64();
        let probe = GroundProbe::new(world);
        Self {
            world,
            probe,
            bottom: y("min").unwrap_or(-2048.) - 2.,
            top: y("max").unwrap_or(2048.) + 2.,
            sectors: Vec::new(),
            doors: Vec::new(),
            jump_motions: Some(Vec::new()),
        }
    }

    fn stand_clear(&mut self, at: Vec3) -> bool {
        if !headroom(self.world, at) {
            return false;
        }
        for [x, z] in [
            [1., 0.],
            [-1., 0.],
            [0., 1.],
            [0., -1.],
            [0.707, 0.707],
            [-0.707, 0.707],
            [0.707, -0.707],
            [-0.707, -0.707],
        ] {
            if cast(
                self.world,
                Vec3::new(at.x, at.y + 0.85, at.z),
                [x, 0., z],
                0.6,
            )
            .is_some()
            {
                return false;
            }
        }
        true
    }

    fn drive(&mut self, a: Vec3, b: Vec3, jump: bool) -> bool {
        self.probe.drive(self.world, a, b, jump, 0.75, None)
    }
}

#[cfg(test)]
impl Survey for GroundSurvey<'_> {
    fn floors(&mut self, hub: &Swbf2Hub, out: &mut Vec<Vec3>) {
        // Offset samples recover a hub whose centre is just inside a doorframe.
        for [ox, oz] in [[0., 0.], [1., 0.], [-1., 0.], [0., 1.], [0., -1.]] {
            let offset = v8math::min(hub.radius, 2.) * 0.65;
            let (x, z) = (hub.x + offset * ox, hub.z + offset * oz);
            let mut y = self.top;
            for _ in 0..64 {
                if y <= self.bottom || out.len() == FLOOR_LIMIT {
                    break;
                }
                let Some(hit) = cast(
                    self.world,
                    Vec3::new(x, y, z),
                    [0., -1., 0.],
                    y - self.bottom,
                ) else {
                    break;
                };
                let floor = Vec3::new(x, hit.point.y, z);
                y = hit.point.y - 0.12;
                if hit.normal.y > GROUND_NORMAL
                    && out.iter().all(|p| (p.y - floor.y).abs() > 1.2)
                    && self.stand_clear(floor)
                {
                    out.push(floor);
                }
            }
        }
    }
    fn floor_sites(
        &mut self,
        hub: &Swbf2Hub,
        points: &mut Vec<Vec3>,
        barriers: &mut crate::ai::nav::barriers::BarrierSet,
    ) {
        if self.sectors.is_empty() {
            self.floors(hub, points);
            return;
        }
        // Cover the disc rather than assuming its centre can hold a soldier.
        let directions = [
            [1., 0.],
            [0., 1.],
            [-1., 0.],
            [0., -1.],
            [0.707, 0.707],
            [-0.707, 0.707],
            [-0.707, -0.707],
            [0.707, -0.707],
        ];
        // Barriers switch on and off during a battle (the game tests a hub's
        // point against them as they stand when it walks), so a hub whose
        // floor lies only inside barriers keeps that floor; the routes test
        // the barriers live.
        for clear_only in [true, false] {
            if !clear_only && !points.is_empty() {
                break;
            }
            for fraction in [0., 0.25, 0.5, 0.8] {
                for [dx, dz] in directions {
                    let x = hub.x + dx * hub.radius * fraction;
                    let z = hub.z + dz * hub.radius * fraction;
                    let mut levels = [(0., 0.); 8];
                    let mut n = 0;
                    for sector in &self.sectors {
                        if let Some(range) = sector.range(x, z) {
                            if n < levels.len() {
                                levels[n] = range;
                                n += 1;
                            }
                        }
                    }
                    // Outside every sector is outdoors (Hoth's snow field, a
                    // courtyard): its floor is what lies under it in the whole
                    // column, as a map without sectors reads it.
                    if n == 0 {
                        levels[0] = (self.bottom, self.top);
                        n = 1;
                    }
                    for &(low, high) in &levels[..n] {
                        let mut y = high;
                        for _ in 0..32 {
                            if y <= low || points.len() == FLOOR_LIMIT {
                                break;
                            }
                            let Some(hit) =
                                cast(self.world, Vec3::new(x, y, z), [0., -1., 0.], y - low)
                            else {
                                break;
                            };
                            y = hit.point.y - 0.12;
                            let p = Vec3::new(x, hit.point.y, z);
                            if hit.normal.y > GROUND_NORMAL
                                && points.iter().all(|q| (p.y - q.y).abs() > 1.2)
                                && (!clear_only || barriers.point_clear(p, 0.55, 1).0)
                                && self.stand_clear(p)
                            {
                                points.push(p);
                            }
                        }
                    }
                    if fraction == 0. {
                        break;
                    }
                }
            }
        }
    }
    fn doorway(&self, a: Vec3, b: Vec3) -> Option<Vec3> {
        let (dx, dz) = (b.x - a.x, b.z - a.z);
        let span = dx * dx + dz * dz;
        if span < 1. || self.sectors.is_empty() {
            return None;
        }
        self.doors
            .iter()
            .filter_map(|&p| {
                let t = ((p.x - a.x) * dx + (p.z - a.z) * dz) / span;
                if !(0.05..=0.95).contains(&t) || (p.y - a.y - t * (b.y - a.y)).abs() > 3.5 {
                    return None;
                }
                let x = p.x - a.x - t * dx;
                let z = p.z - a.z - t * dz;
                let d = x * x + z * z;
                (d < 100.).then_some((d, p))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, p)| p)
    }
    fn floor(&mut self, near: Vec3) -> Option<Vec3> {
        support(self.world, near, 1.4, 1.8).filter(|p| self.stand_clear(*p))
    }
    fn open_landing(&mut self, from: Vec3, to: Vec3) -> bool {
        let drop = from.y - to.y;
        drop < 2.
            || cast(
                self.world,
                Vec3::new(to.x, to.y + 0.2, to.z),
                [0., 1., 0.],
                drop + 1.5,
            )
            .is_none()
    }
    fn crosses(&mut self, a: Vec3, b: Vec3, flags: u8) -> bool {
        if flags == DROP {
            return self.probe.drive(self.world, a, b, false, MAX_DROP, None);
        }
        if flags & crate::ai::nav::swbf2::ARC_JUMP != 0 {
            return self.drive(a, b, true)
                && self.jump_motions.as_ref().is_some_and(|profiles| {
                    profiles
                        .iter()
                        .all(|&p| self.probe.drive(self.world, a, b, true, 0.75, Some(p)))
                });
        }
        let floor = floor_line(self.world, a, b, &mut None, &mut Work::unlimited()) == Some(true);
        (floor || flags != 0) && self.drive(a, b, flags != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::context::Context;
    use crate::ai::nav::swbf2::goto::DROP_CHECK_REACH;
    use bfe_content::{
        bvh::{build, Positions},
        collision::{triangle_bounds, MapCollision},
    };

    fn stepped_floor() -> Context {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut strip = |left: f32, right: f32, low_z: f32, high_z: f32, y0: f32, y1: f32| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend([
                left, y0, low_z, right, y1, low_z, right, y1, high_z, left, y0, high_z,
            ]);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        strip(-11., 13., -6., 4., 0., 0.);
        strip(-11., -1., -5., 3., 3., 3.);
        strip(-11., 13., 7., 15., 3., 0.);
        strip(-5., 6., 18., 23., 0., 0.);
        strip(-0.05, 0.05, 19., 22., 0., 0.26);
        // Matching endpoints on an unclimbable ledge and a walkable slope.
        strip(-1., 0.5, 26., 28., 0., 0.);
        strip(0.5, 2., 26., 28., 1., 1.);
        strip(0., 0.8, 31., 33., 0., 1.);
        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let scene = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let tree = build(Positions::F32(&scene.positions), &scene.indices);
        let installed = ctx.collision_install(&scene, &tree, None).unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
        })
        .unwrap();
        ctx
    }

    #[test]
    fn post_exit_distinguishes_a_high_step_from_a_ramp() {
        let ctx = stepped_floor();
        ctx.world(|world| {
            for (z, clear) in [(27., false), (32., true)] {
                let from = Vec3::new(0., 0., z);
                let to = Vec3::new(0.8, 1., z);
                let climbed = crate::ai::nav::swbf2::goto::exit_climb(
                    from, to, |p| leg_floor(world, p),
                );
                assert_eq!(climbed, clear, "lane at {z}");
            }
        }).unwrap();
    }

    fn crosses(world: &mut World, a: Vec3, b: Vec3, movement: u8) -> bool {
        try_crosses(world, a, b, movement, ProbeKind::Leg) == Some(true)
    }

    #[test]
    fn a_soldier_can_walk_from_a_crease_under_its_feet() {
        stepped_floor().world(|world| {
            let feet = Vec3::new(0., 0.13, 20.);
            let flat = Vec3::new(3., 0., 20.);
            assert!(support(world, feet, 0.32, 1.25).is_none());
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            assert!(crosses(world, feet, flat, 0));
            assert!(crosses(world, feet, feet, 0));
            assert!(!crosses(world, Vec3::new(8., 0., 20.), flat, 0));
            assert!(!crosses(world, flat, feet, 0));
        }).unwrap();
    }

    // An invented map with one interior sector far from a hub on open ground:
    // the hub, outside every sector, still finds the floor under it.
    #[test]
    fn a_hub_outside_every_sector_finds_its_floor_in_the_whole_column() {
        stepped_floor().world(|world| {
            let mut survey = GroundSurvey::new(world, None);
            let rows = bfe_content::json::parse(r#"[{"base":40,"height":10,"points":[[100,100],[110,100],[110,110]]}]"#).unwrap();
            survey.sectors = interior::Sector::read(Some(&rows)).unwrap();
            let hub = |x: f64, z: f64| Swbf2Hub { index: 0, name: None, x, y: -256., z, radius: 2., slots: [255; 8], mask: 1,
                weight_counts: [0; crate::ai::nav::swbf2::graph::TABLE_COUNT], valid: true };
            let mut barriers = crate::ai::nav::barriers::BarrierSet::new(Vec::new());
            let mut points = Vec::new();
            survey.floor_sites(&hub(10., 0.), &mut points, &mut barriers);
            assert!(points.iter().any(|p| p.y.abs() < 0.01), "{points:?}");
            // Inside the sector the survey keeps to its storey, which holds no floor here.
            points.clear();
            survey.floor_sites(&hub(107., 102.), &mut points, &mut barriers);
            assert!(points.is_empty(), "{points:?}");
        })
        .unwrap();
    }

    #[test]
    fn a_hub_whose_floor_lies_only_inside_a_barrier_keeps_that_floor() {
        stepped_floor().world(|world| {
            let mut survey = GroundSurvey::new(world, None);
            let rows = bfe_content::json::parse(r#"[{"base":40,"height":10,"points":[[100,100],[110,100],[110,110]]}]"#).unwrap();
            survey.sectors = interior::Sector::read(Some(&rows)).unwrap();
            let hub = Swbf2Hub { index: 0, name: None, x: 10., y: -256., z: 0., radius: 2., slots: [255; 8], mask: 1,
                weight_counts: [0; crate::ai::nav::swbf2::graph::TABLE_COUNT], valid: true };
            // An invented barrier over the whole disc (a gate a mission opens later).
            let gate = crate::ai::nav::barriers::Barrier { index: 0, name: None, flags: 31, cx: 10., cy: 0., cz: 0.,
                xx: 1., xy: 0., xz: 0., zx: 0., zy: 0., zz: 1., hx: 6., hy: 4., hz: 6., bound: 9. };
            let mut barriers = crate::ai::nav::barriers::BarrierSet::new(vec![gate]);
            let mut points = Vec::new();
            survey.floor_sites(&hub, &mut points, &mut barriers);
            assert!(points.iter().any(|p| p.y.abs() < 0.01), "{points:?}");
        })
        .unwrap();
    }

    #[test]
    fn ordinary_descent_needs_continuous_floor_under_the_mover() {
        stepped_floor().world(|world| {
            let mut survey = GroundSurvey::new(world, None);
            let shelf = Vec3::new(-6., 3., 0.);
            let landing = Vec3::new(7., 0., 0.);
            assert!(!survey.drive(shelf, landing, false));
            assert!(survey.drive(shelf, landing, true));
            assert!(survey.drive(Vec3::new(-7., 2.5, 10.), Vec3::new(9., 0.5, 10.), false));
        })
        .unwrap();
    }

    #[test]
    fn direct_walks_from_combat_share_one_allowance_per_tick() {
        stepped_floor().world(|world| {
            let start = Vec3::new(-6., 3., 0.);
            let end = Vec3::new(-4., 3., 0.);
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            for _ in 0..GroundProbe::DIRECT_CHECKS {
                world.ai.ground_probe.as_mut().unwrap().begin_tick(10);
                // This test is about the direct checks' own allowance: the tick's ray room is left out of it.
                world.ai.rays = 0;
                assert!(line_of_walk(world, start, end));
            }
            assert!(!line_of_walk(world, start, end));
            // An order still gets its clearance.
            assert!(crate::ai::owned::live::line_of_walk(world, start, end));
            assert!(crosses(world, start, end, 0));
            let probe = world.ai.ground_probe.as_mut().unwrap();
            probe.begin_tick(11);
            probe.work = ProbeKind::Direct.allowance();
            assert!(!line_of_walk(world, start, end));
            world.ai.ground_probe.as_mut().unwrap().begin_tick(12);
            assert!(line_of_walk(world, start, end));
        })
        .unwrap();
    }

    /// A direct check's asker cannot wait for it: with the tick's ray room spent by the work that can wait, a clear
    /// line is still found clear (as the shipped game finds it), and its rays are not counted in the room. (Before,
    /// the spent room made every such line read "not walkable", and the answer was lost.)
    #[test]
    fn a_direct_check_is_answered_whatever_the_ray_room() {
        stepped_floor().world(|world| {
            let start = Vec3::new(-6., 3., 0.);
            let end = Vec3::new(-4., 3., 0.);
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.begin_probe_tick(10);
            world.ai.rays = TICK_RAY_ROOM;
            assert!(line_of_walk(world, start, end));
            assert_eq!(world.ai.rays, TICK_RAY_ROOM, "not counted in the room");
        })
        .unwrap();
    }

    #[test]
    fn the_drop_check_stays_inside_its_ray_allowance_per_tick() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.ground_probe.as_mut().unwrap().begin_tick(10);
            // A clear 20 m walk on the deck: 13 samples, all floor.
            let (a, b) = (Vec3::new(0., 0., -4.), Vec3::new(20., 0., -4.));
            let per = v8math::trunc(20. / DROP_SPACING) as usize;
            let before = test_cast_count();
            let mut answered = 0;
            loop {
                match drop_between(world, a, b) {
                    DropCheck::Clear => {}
                    DropCheck::Wait => break,
                    other => panic!("the deck has floor all along: {other:?}"),
                }
                answered += 1;
                assert!(answered <= DROP_RAYS_PER_TICK, "the allowance ends");
            }
            assert_eq!(answered, DROP_RAYS_PER_TICK / per, "whole checks only, until the allowance is spent");
            assert!(test_cast_count() - before <= DROP_RAYS_PER_TICK, "never more rays than the allowance in a tick");
            // The next tick has its allowance back; a walk longer than the reach is not judged.
            world.ai.ground_probe.as_mut().unwrap().begin_tick(11);
            assert_eq!(drop_between(world, a, b), DropCheck::Clear);
            assert_eq!(drop_between(world, a, Vec3::new(a.x + DROP_CHECK_REACH + 1., 0., -4.)), DropCheck::Unseen);
            // Over the deck's end there is nothing below: a drop.
            assert_eq!(drop_between(world, Vec3::new(40., 0., -4.), Vec3::new(60., 0., -4.)), DropCheck::Drop);
        })
        .unwrap();
    }

    /// The reach of the drop check at its boundary: a walk whose squared length is exactly 900 (its root exactly 30)
    /// while `v8math::hypot` gives 30.000000000000004. Before, the planner counted it within reach (by the square) and the
    /// check did not (by `hypot`), and its "cannot tell" read as "no rays yet": the walk waited for ever, holding the
    /// tick's drop rays from every other bot. One rule (`drop_check_reaches`) now decides the boundary for both, and
    /// a walk out of reach is answered as such, never as a wait.
    #[test]
    fn a_walk_at_the_drop_checks_reach_is_answered() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.begin_probe_tick(10);
            let (a, b) = (Vec3::new(0., 0., 0.), Vec3::new(28.273508513, 0., 10.030389641749544));
            let (dx, dz) = (b.x - a.x, b.z - a.z);
            assert!(dx * dx + dz * dz <= 900. && v8math::sqrt(dx * dx + dz * dz) <= 30., "within the planner's old gates");
            assert!(v8math::hypot(dx, dz) > 30., "beyond the check's old reach");
            assert!(!drop_check_reaches(a, b), "the one rule: out of reach");
            assert_eq!(drop_between(world, a, b), DropCheck::Unseen);
            assert_eq!(drop_between_forced(world, a, b), DropCheck::Unseen);
            // Just inside the reach it is checked.
            let c = Vec3::new(28.27, 0., 10.);
            assert!(drop_check_reaches(a, c));
            assert!(matches!(drop_between(world, a, c), DropCheck::Clear | DropCheck::Drop));
            // A line that is not finite, or no probe to look with: never checked, never a wait.
            assert_eq!(drop_between(world, a, Vec3::new(f64::NAN, 0., 0.)), DropCheck::Unseen);
            world.ai.ground_probe = None;
            assert_eq!(drop_between(world, a, c), DropCheck::Unseen);
        })
        .unwrap();
    }

    #[test]
    fn the_drop_check_yields_when_the_ticks_rays_reach_their_room() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.begin_probe_tick(10);
            let (a, b) = (Vec3::new(0., 0., -4.), Vec3::new(20., 0., -4.));
            let per = v8math::trunc(20. / DROP_SPACING) as u32;
            // The tick's other users have cast all but a check's worth less one: it waits, and casts nothing.
            world.ai.rays = TICK_RAY_ROOM - per + 1;
            let before = test_cast_count();
            assert_eq!(drop_between(world, a, b), DropCheck::Wait);
            assert_eq!(test_cast_count(), before, "no ray past the room");
            // With its rays' worth left it runs, and every ray it casts counts.
            world.ai.rays = TICK_RAY_ROOM - per;
            assert_eq!(drop_between(world, a, b), DropCheck::Clear);
            assert!(world.ai.rays <= TICK_RAY_ROOM);
            // The next tick starts its count again.
            world.ai.begin_probe_tick(11);
            assert_eq!(world.ai.rays, 0);
        })
        .unwrap();
    }

    /// A walk waits for its drop check: the next tick holds rays for it at its start. The tick's other users spend
    /// all they may; their checks cannot tell, the waiting walk's check (direct line and both detour legs) is cast
    /// from the held rays, and the tick never passes its room or its drop allowance. (Before, the waiting walk's
    /// check was cast whatever the room: six of them took a tick 78 rays past it.)
    #[test]
    fn the_rays_held_for_a_waiting_walk_keep_its_check_inside_the_ticks_room() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.begin_probe_tick(10);
            world.ai.hold_drop_rays(10, true);
            let (a, b) = (Vec3::new(0., 0., -4.), Vec3::new(20., 0., -4.));
            let per = v8math::trunc(20. / DROP_SPACING) as u32;
            // Every other user has cast its whole room.
            world.ai.rays = TICK_RAY_ROOM - DROP_HOLD;
            assert!(!ray_room(world, 1), "the held rays are not the others'");
            assert_eq!(drop_between(world, a, b), DropCheck::Wait, "an ordinary check waits");
            let before = test_cast_count();
            for _ in 0..3 {
                assert_eq!(drop_between_forced(world, a, b), DropCheck::Clear);
            }
            assert_eq!(test_cast_count() - before, 3 * per as usize);
            assert!(world.ai.rays <= TICK_RAY_ROOM, "rays {}", world.ai.rays);
            // The allowance's held part was the walk's: nothing is left past it for another check this tick.
            assert_eq!(drop_between(world, a, b), DropCheck::Wait);
            // A tick with no walk waiting holds nothing.
            world.ai.begin_probe_tick(11);
            world.ai.hold_drop_rays(11, false);
            assert_eq!(world.ai.drop_held, 0);
            assert_eq!(drop_between(world, a, b), DropCheck::Clear);
            // The movement's own floor rays, however many, are not counted in the room: the held rays stay the
            // waiting walk's. (Before, 237 of them a tick left it nothing, tick after tick.)
            world.ai.begin_probe_tick(12);
            world.ai.hold_drop_rays(12, true);
            for _ in 0..237 {
                let _ = floor_at(world, a, 0.32, 1.25);
            }
            assert_eq!(world.ai.rays, 0);
            assert_eq!(drop_between_forced(world, a, b), DropCheck::Clear);
            // And the held rays never take the counted rays past the room.
            world.ai.begin_probe_tick(13);
            world.ai.hold_drop_rays(13, true);
            world.ai.rays = TICK_RAY_ROOM - 5;
            assert_eq!(drop_between_forced(world, a, b), DropCheck::Wait);
            assert_eq!(world.ai.rays, TICK_RAY_ROOM - 5);
        })
        .unwrap();
    }

    fn multi_body_corridor() -> Context {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend(a);
            vertices.extend(b);
            vertices.extend(c);
            vertices.extend(d);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        // Flat 52 m deck (z = -6..6, y = 0) with a solid wall blocking only the z = 2..6 strip at x = 18.
        quad([-2., 0., -6.], [50., 0., -6.], [50., 0., 6.], [-2., 0., 6.]);
        quad([18., 0., 2.], [18., 0., 6.], [18., 3., 6.], [18., 3., 2.]);
        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let deck = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        // Overhead structural beam at y = 2.7 (clear of soldier headroom at 1.72 m, inside local body bounds).
        let beam_verts = vec![
            -2.0f32, 2.7, -5.0, 50.0, 2.7, -5.0, 50.0, 2.7, 5.0, -2.0, 2.7, 5.0,
        ];
        let beam_tris = vec![0u32, 2, 1, 0, 3, 2];
        let beam_scene = MapCollision {
            tri_bounds: triangle_bounds(&beam_verts, &beam_tris),
            positions: beam_verts.into(),
            indices: beam_tris.into(),
            polygons: vec![0, 1].into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let deck_tree = build(Positions::F32(&deck.positions), &deck.indices);
        let installed = ctx.collision_install(&deck, &deck_tree, None).unwrap();
        let beam_tree = build(Positions::F32(&beam_scene.positions), &beam_scene.indices);
        let beam = ctx
            .collision_install(&beam_scene, &beam_tree, None)
            .unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
            let beam_tree_id = world.collision.state.worlds[beam.world as usize].tree as u32;
            let count = 64u32;
            let mut slots = Vec::with_capacity(count as usize);
            for i in 0..count {
                let slot = world.collision.body_new(beam_tree_id, 0) as u32;
                let y = if i < 8 { 2.7 } else { 20.0 + f64::from(i) };
                world.collision.io_mut()[20..26].copy_from_slice(&[-2., y, -5., 50., y + 0.2, 5.]);
                world.collision.body_set(slot);
                world.collision.enable_body(slot, true);
                slots.push(slot);
            }
            world
                .collision
                .world_order_slots(installed.world as u32, count)
                .copy_from_slice(&slots);
            for place in 0..count as usize {
                world.movement.flags_mut()[place] = 1;
            }
        })
        .unwrap();
        ctx
    }

    fn probe(world: &mut World) -> &mut GroundProbe {
        world.ai.ground_probe.as_mut().unwrap()
    }

    /// A tick in which other checks have left this much work for plans.
    fn begin(world: &mut World, tick: u32, left: usize) {
        let probe = probe(world);
        probe.begin_tick(tick);
        probe.work = ProbeKind::Plan.allowance() - left;
    }

    /// Two requests of one kind that find the tick's rays spent both wait, in the order asked; the next tick answers
    /// both, oldest first, whichever asks first then. (Before the line, the second took the first's place as the
    /// stopped check and the first was lost.)
    #[test]
    fn two_requests_without_rays_both_wait_and_are_answered_oldest_first() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let a = Vec3::new(0., 0., 0.);
            let (first, second) = (Vec3::new(1.5, 0., 0.), Vec3::new(0., 0., -1.5));
            begin(world, 1, 400);
            let _ = ray_room(world, 0);
            world.ai.rays = TICK_RAY_ROOM;
            assert_eq!(try_crosses(world, a, first, 0, ProbeKind::Plan), None);
            assert_eq!(try_crosses(world, a, second, 0, ProbeKind::Plan), None);
            let order: Vec<Asked> = probe(world).slots[0].waiting.iter().map(|w| w.who).collect();
            assert_eq!(order, [asked(a, first, 0), asked(a, second, 0)]);
            assert!(probe(world).slots[0].stopped.is_none(), "nothing started without its rays");
            begin(world, 2, 400);
            assert_eq!(try_crosses(world, a, second, 0, ProbeKind::Plan), Some(true));
            assert!(probe(world).slots[0].finished.get(asked(a, first, 0)).is_some(), "the first was served first");
            let spent = probe(world).work;
            assert_eq!(try_crosses(world, a, first, 0, ProbeKind::Plan), Some(true));
            assert_eq!(probe(world).work, spent, "its answer was waiting");
        })
        .unwrap();
    }

    #[test]
    fn a_check_that_runs_out_of_work_goes_on_first_in_the_next_tick() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let (a, b) = (Vec3::new(0., 0., 0.), Vec3::new(42., 0., 0.));
            let (near, beside) = (Vec3::new(1.5, 0., 0.), Vec3::new(0., 0., -1.5));
            begin(world, 1, 400);
            assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Plan), None);
            assert!(!probe(world).has_work(ProbeKind::Plan));
            // Its kind has no work left in this tick. A step and a leg still do.
            assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Plan), None);
            assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Step), Some(true));
            assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Leg), Some(true));
            // Whoever asks first in the next tick, the stopped check goes on.
            let mut tick = 1;
            while probe(world).slots[0].finished.get(asked(a, b, 0)).is_none() {
                tick += 1;
                assert!(tick < 12);
                begin(world, tick, 400);
                let _ = try_crosses(world, a, beside, 0, ProbeKind::Plan);
            }
            assert!(tick > 3);
            let spent = probe(world).work;
            assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Plan), Some(true));
            assert_eq!(probe(world).work, spent, "a finished answer costs nothing");

            // Stopping and going on leaves the body where one run does.
            let end = |probe: &mut GroundProbe, slot: usize| {
                let m = probe.movement.mover(probe.slots[slot].mover);
                [m.position.x, m.position.y, m.position.z].map(f64::to_bits)
            };
            let mut whole = GroundProbe::new(world);
            whole.observe(world);
            let mut check = Check::new(a, b, 0, 0);
            let work = &mut Work::unlimited();
            assert_eq!(whole.walk(world, &mut check, 3, work), Some(true));
            let mut split = GroundProbe::new(world);
            split.observe(world);
            let mut check = Check::new(a, b, 0, 0);
            let mut parts = 0;
            while split
                .walk(world, &mut check, 3, &mut Work::new(400, 64, 0))
                .is_none()
            {
                parts += 1;
            }
            assert!(parts > 5);
            assert_eq!(end(&mut split, 3), end(&mut whole, 3));
        })
        .unwrap();
    }

    #[test]
    fn a_changed_body_drops_a_stopped_check_and_its_answer() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let (a, b) = (Vec3::new(0., 0., 0.), Vec3::new(42., 0., 0.));
            let near = Vec3::new(1.5, 0., 0.);
            let mut tick = 0;
            let mut finish = |world: &mut World, stopped_once: bool| {
                tick += 1;
                begin(world, tick, 400);
                assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Plan), None);
                assert!(probe(world).slots[0].stopped.is_some());
                if stopped_once {
                    return;
                }
                loop {
                    tick += 1;
                    begin(world, tick, 400);
                    if try_crosses(world, a, b, 0, ProbeKind::Plan).is_some() {
                        break;
                    }
                }
                assert!(!probe(world).slots[0].finished.is_empty());
            };
            for stopped_once in [true, false] {
                finish(world, stopped_once);
                let flag = &mut world.movement.flags_mut()[0];
                *flag = 1 - *flag;
                assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Leg), Some(true));
                let slot = &probe(world).slots[0];
                assert!(slot.stopped.is_none() && slot.finished.is_empty());
                if stopped_once {
                    // The check in progress starts again on the new bodies, first in its line.
                    assert_eq!(slot.waiting.place(asked(a, b, 0)), Some(0));
                }
            }
            // Nothing asks for a while. The bodies that move on their own may
            // stand elsewhere by then.
            finish(world, true);
            probe(world).begin_tick(100);
            assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Plan), Some(true));
            assert!(probe(world).slots[0].stopped.is_none());
        })
        .unwrap();
    }

    #[test]
    fn a_starved_kind_does_not_refresh_or_charge_its_stopped_check() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let (a, b) = (Vec3::new(0., 0., 0.), Vec3::new(42., 0., 0.));
            let near = Vec3::new(1.5, 0., 0.);
            begin(world, 1, 400);
            assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Plan), None);
            assert_eq!(probe(world).slots[0].stopped.as_ref().unwrap().tick, 1);
            // Exhaust work past Plan's allowance across more than KEEP ticks.
            for tick in 2..=10 {
                probe(world).begin_tick(tick);
                probe(world).work = ProbeKind::Plan.allowance();
                assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Plan), None);
                assert_eq!(probe(world).work, ProbeKind::Plan.allowance());
                assert_eq!(probe(world).slots[0].stopped.as_ref().unwrap().tick, 1);
            }
            // Once work returns after KEEP ticks without progress, the stale check lapses; the request that kept
            // asking meanwhile waited in the line and is answered.
            probe(world).begin_tick(11);
            assert_eq!(try_crosses(world, a, near, 0, ProbeKind::Plan), Some(true));
            assert!(probe(world).slots[0].stopped.is_none());
            assert!(probe(world).slots[0].finished.get(asked(a, b, 0)).is_none());
        })
        .unwrap();
    }

    #[test]
    fn all_kinds_of_checks_share_the_work_of_a_tick() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            probe(world).begin_tick(1);
            let kinds = [
                ProbeKind::Plan,
                ProbeKind::Step,
                ProbeKind::Question,
                ProbeKind::Direct,
                ProbeKind::Leg,
                ProbeKind::Turn,
            ];
            let mut last = 0;
            for kind in kinds {
                for n in 0..40 {
                    // Half of them press against the wall in the deck.
                    let z = if n % 2 == 0 { 4. } else { -4. + 0.1 * n as f64 };
                    let (a, b) = (Vec3::new(0., 0., z), Vec3::new(42., 0., z));
                    // The work allowance alone: the tick's ray room is left out of this test.
                    world.ai.rays = 0;
                    let _ = try_crosses(world, a, b, 0, kind);
                }
                let work = probe(world).work;
                // A waiting kind's first check stops on its work or on the tick's rays, and the requests after it
                // then wait in its line instead of starting more checks; other kinds start a check each time.
                let stopped = kind.waits() && probe(world).slots[kind.slot()].stopped.is_some();
                assert!((work >= kind.allowance() || stopped) && work < kind.allowance() + 200, "{kind:?} {work}");
                assert!(work >= last);
                last = work;
            }
        })
        .unwrap();
    }

    #[test]
    fn ground_probe_tracks_appended_moving_bodies_in_scene_order() {
        multi_body_corridor().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let world_id = crate::units::f3::collision_world_in(&world.units);
            let beam_tree = world.collision.state.bodies[0].tree as u32;
            let (a, b) = (Vec3::new(0., 0., 0.), Vec3::new(1.5, 0., 0.));
            probe(world).begin_tick(1);
            assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Leg), Some(true));
            assert_eq!(probe(world).moves, 0);
            assert_eq!(probe(world).flags.len(), 64);

            // Create an inactive prepared moving body not yet in scene order, then
            // append a second moving body to scene order after admission.
            let prepared = world.collision.body_new(beam_tree, 1) as u32;
            let appended = world.collision.body_new(beam_tree, 1) as u32;
            assert_ne!(prepared, appended);
            world.collision.io_mut()[20..26].copy_from_slice(&[10., 25., -2., 14., 27., 2.]);
            world.collision.body_set(appended);
            world.collision.enable_body(appended, true);
            {
                let scene = &mut world.collision.state.worlds[world_id];
                scene.order.push(appended);
                scene.version += 1;
            }
            world.movement.flags_mut()[64] = 1;

            probe(world).begin_tick(2);
            assert_eq!(try_crosses(world, a, b, 0, ProbeKind::Leg), Some(true));
            // Flags slice tracks scene.order (65), not state.bodies (66), and counts
            // the appended moving body.
            assert_eq!(probe(world).flags.len(), 65);
            assert_eq!(probe(world).moves, 1);
            assert_eq!(probe(world).enabled, 65);
        })
        .unwrap();
    }

    fn parapet_rooftop() -> Context {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend(a);
            vertices.extend(b);
            vertices.extend(c);
            vertices.extend(d);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        let mut add_box = |x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32| {
            // +Y top and -Y bottom
            quad([x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]);
            quad([x0, y0, z0], [x0, y0, z1], [x1, y0, z1], [x1, y0, z0]);
            // -X and +X faces
            quad([x0, y0, z0], [x0, y1, z0], [x0, y1, z1], [x0, y0, z1]);
            quad([x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]);
            // -Z and +Z faces
            quad([x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]);
            quad([x0, y0, z1], [x0, y1, z1], [x1, y1, z1], [x1, y0, z1]);
        };
        // Open street at y = 0.
        add_box(-20., -1., -20., 25., 0., 20.);
        // Building 1: flat roof at y = 4.5 ringed by a 0.6 m parapet (y = 4.5..5.1).
        add_box(-4., 0., -4., 4., 4.5, 4.);
        add_box(3.75, 4.5, -4., 4.0, 5.1, 4.);
        add_box(-4.0, 4.5, -4., -3.75, 5.1, 4.);
        add_box(-4.0, 4.5, 3.75, 4.0, 5.1, 4.0);
        add_box(-4.0, 4.5, -4.0, 4.0, 5.1, -3.75);
        // Building 2: flat roof at y = 4.5 blocked on +X by a 2.2 m wall (y = 4.5..6.7).
        add_box(10., 0., -4., 18., 4.5, 4.);
        add_box(17.75, 4.5, -4., 18.0, 6.7, 4.);

        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let scene = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let tree = build(Positions::F32(&scene.positions), &scene.indices);
        let installed = ctx.collision_install(&scene, &tree, None).unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
        })
        .unwrap();
        ctx
    }

    #[test]
    fn parapet_drop_vaults_low_rooftop_parapet_and_rejects_tall_wall() {
        use crate::ai::nav::swbf2::walk::PARAPET_DROP;
        parapet_rooftop().world(|world| {
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let landing = Vec3::new(5.0, 0.0, 0.0);
            let near_parapet = Vec3::new(3.1, 4.5, 0.0);
            let mid_roof = Vec3::new(-1.5, 4.5, 0.0);
            let close_parapet = Vec3::new(3.1, 4.5, 0.0);
            let close_landing = Vec3::new(4.5, 0.0, 0.0);

            probe(world).begin_tick(1);
            assert!(!crosses(world, near_parapet, landing, DROP));
            assert!(!crosses(world, mid_roof, landing, DROP));

            probe(world).begin_tick(2);
            assert!(crosses(world, near_parapet, landing, PARAPET_DROP));
            probe(world).begin_tick(3);
            assert!(crosses(world, mid_roof, landing, PARAPET_DROP));
            probe(world).begin_tick(4);
            assert!(crosses(world, close_parapet, close_landing, PARAPET_DROP));

            // A 2.2 m wall on top of the roof cannot be vaulted.
            probe(world).begin_tick(5);
            assert!(!crosses(
                world,
                Vec3::new(15.0, 4.5, 0.0),
                Vec3::new(19.0, 0.0, 0.0),
                PARAPET_DROP
            ));
        })
        .unwrap();
    }

    #[test]
    fn the_straight_walk_edge_check_is_made_only_with_its_switch_on() {
        stepped_floor().world(|world| {
            let (from, along, off) = (Vec3::new(5., 0., 0.), Vec3::new(10., 0., 0.), Vec3::new(5., 0., -10.));
            assert!(!edge_between(world, from, off), "a battle makes no check while the switch is off");
            world.ai.edge_walks = true;
            assert!(edge_between(world, from, off), "past z = -6 there is no floor");
            assert!(edge_between(world, from, Vec3::new(from.x, from.y, -300.)));
            assert!(!edge_between(world, from, along));
        })
        .unwrap();
    }

    #[test]
    fn a_straight_walk_steps_off_a_roof_deeper_than_a_planned_drop() {
        use crate::ai::nav::swbf2::walk::{drop_kind, DEEP_DROP};
        assert_eq!(drop_kind(0.5), None);
        assert_eq!(drop_kind(4.0), Some(DROP));
        assert_eq!(drop_kind(7.3), Some(DEEP_DROP));
        assert_eq!(drop_kind(9.0), None);
        let mut vertices: Vec<f32> = Vec::new();
        let mut triangles: Vec<u32> = Vec::new();
        let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend(a);
            vertices.extend(b);
            vertices.extend(c);
            vertices.extend(d);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        // A street at y = 0 and a block whose flat roof stands 7.3 m above it.
        quad([-30.0, 0.0, -30.0], [30.0, 0.0, -30.0], [30.0, 0.0, 30.0], [-30.0, 0.0, 30.0]);
        let (x0, y0, z0, x1, y1, z1) = (-6.0, 0.0, -5.0, 3.0, 7.3, 5.0);
        quad([x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]);
        quad([x0, y0, z0], [x0, y1, z0], [x0, y1, z1], [x0, y0, z1]);
        quad([x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]);
        quad([x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]);
        quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]);
        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let scene = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let tree = build(Positions::F32(&scene.positions), &scene.indices);
        let installed = ctx.collision_install(&scene, &tree, None).unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            let edge = Vec3::new(2.2, 7.3, 0.0);
            let street = Vec3::new(4.6, 0.0, 0.0);
            probe(world).begin_tick(1);
            assert!(!crosses(world, edge, street, DROP), "a planned drop stops at its limit");
            probe(world).begin_tick(2);
            assert!(crosses(world, edge, street, DEEP_DROP), "the deep drop reaches the street");
        })
        .unwrap();
    }

    #[test]
    fn ground_probe_uses_the_2005_step_rule_on_ramps_and_sloped_risers() {
        let mut vertices: Vec<f32> = Vec::new();
        let mut triangles: Vec<u32> = Vec::new();
        let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend(a);
            vertices.extend(b);
            vertices.extend(c);
            vertices.extend(d);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        // Lane A (z in [-3, 3]): floor to x = 2, 0.35 m riser, 26 deg sloped tread to x = 3.2, level top to x = 12.
        let rad = |deg: f64| deg * std::f64::consts::PI / 180.0;
        let top = (0.35 + 1.2 * v8math::tan(rad(26.0))) as f32;
        quad([-4., 0., -3.], [2., 0., -3.], [2., 0., 3.], [-4., 0., 3.]);
        quad([2., 0., -3.], [2., 0.35, -3.], [2., 0.35, 3.], [2., 0., 3.]);
        quad([2., 0.35, -3.], [3.2, top, -3.], [3.2, top, 3.], [2., 0.35, 3.]);
        quad([3.2, top, -3.], [12., top, -3.], [12., top, 3.], [3.2, top, 3.]);
        // Lane B (z in [8, 14]): continuous two-slope ramp (16 deg then 28 deg) with a flat top.
        let y1 = (2.0 * v8math::tan(rad(16.0))) as f32;
        let y2 = y1 + (2.0 * v8math::tan(rad(28.0))) as f32;
        quad([-4., 0., 8.], [0., 0., 8.], [0., 0., 14.], [-4., 0., 14.]);
        quad([0., 0., 8.], [2., y1, 8.], [2., y1, 14.], [0., 0., 14.]);
        quad([2., y1, 8.], [4., y2, 8.], [4., y2, 14.], [2., y1, 14.]);
        quad([4., y2, 8.], [12., y2, 8.], [12., y2, 14.], [4., y2, 14.]);

        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let scene = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let tree = build(Positions::F32(&scene.positions), &scene.indices);
        let installed = ctx.collision_install(&scene, &tree, None).unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            probe(world).begin_tick(1);
            assert!(
                crosses(world, Vec3::new(-1.0, 0.0, 0.0), Vec3::new(6.0, f64::from(top), 0.0), 0),
                "probe must climb a 0.35 m riser with a 26 deg sloped tread"
            );
            let slot_mover = probe(world).slots[0].mover;
            assert_eq!(
                probe(world).movement.mover(slot_mover).step_family,
                bfe_family::GameFamily::Swbf2,
                "probe mover must use the 2005 step rule"
            );
            probe(world).begin_tick(2);
            assert!(
                crosses(world, Vec3::new(-1.0, 0.0, 11.0), Vec3::new(7.0, f64::from(y2), 11.0), 0),
                "probe must climb a continuous two-slope ramp"
            );
        })
        .unwrap();
    }

    #[test]
    fn a_route_can_cross_a_raised_platform_but_not_a_vehicle_or_a_lowered_platform() {
        use crate::space::tests::{add_synthetic_box, make_synthetic_f3_world};
        let (mut world, scene) = make_synthetic_f3_world();
        let (_, id) = add_synthetic_box(&mut world, scene, [-4., -0.2, -4.], [4., 0., 4.], true);
        let set_height = |world: &mut World, y: f64, prop: bool| {
            let body = &mut world.collision.state.bodies[id as usize];
            body.moving = true;
            body.prop = prop;
            body.matrix = three::Matrix4::default().elements;
            body.matrix[13] = y;
            body.inverse = three::Matrix4::default().elements;
            body.inverse[13] = -y;
            body.bounds = [-4., y - 0.2, -4., 4., y, 4.];
        };
        let sample = Vec3::new(1., 11.5, 1.);
        set_height(&mut world, 10., true);
        let before = test_cast_count();
        assert_eq!(leg_floor(&mut world, sample).map(|p| p.y), Some(10.));
        assert_eq!(test_cast_count() - before, 1);
        // A straight walk along it, and one off its side, by both of a walk's own checks.
        world.ai.ground_probe = Some(Box::new(GroundProbe::new(&mut world)));
        world.ai.edge_walks = true;
        let (from, along, off) = (Vec3::new(1., 10., 1.), Vec3::new(-2., 10., 2.), Vec3::new(1., 10., 7.));
        let walks = |world: &mut World, tick: u32| {
            probe(world).begin_tick(tick);
            [along, off].map(|to| (edge_between(world, from, to), drop_between(world, from, to)))
        };
        let (floor, edge) = ((false, DropCheck::Clear), (true, DropCheck::Drop));
        assert_eq!(walks(&mut world, 1), [floor, edge]);
        set_height(&mut world, 3., true);
        assert!(leg_floor(&mut world, sample).is_none());
        assert_eq!(walks(&mut world, 2), [edge, edge]);
        set_height(&mut world, 10., false);
        assert!(leg_floor(&mut world, sample).is_none());
        assert_eq!(walks(&mut world, 3), [edge, edge]);
    }

    #[test]
    fn multilevel_drop_and_edge_checks_catch_pits_below_upper_decks_and_under_ceilings() {
        let mut vertices: Vec<f32> = Vec::new();
        let mut triangles: Vec<u32> = Vec::new();
        let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
            let base = (vertices.len() / 3) as u32;
            vertices.extend(a);
            vertices.extend(b);
            vertices.extend(c);
            vertices.extend(d);
            triangles.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        };
        // Lane 0 (z = -3..3): upper walkway at y = 10 (x = -10..4) above a lower floor at y = 0 (x = -10..20).
        quad([-10., 10., -3.], [4., 10., -3.], [4., 10., 3.], [-10., 10., 3.]);
        quad([-10., 0., -3.], [20., 0., -3.], [20., 0., 3.], [-10., 0., 3.]);
        // Lane 1 (z = 8..14): lower floor at y = 0 (x = -10..4), open pit (x = 4..20), overhead ceiling at y = 10.
        quad([-10., 0., 8.], [4., 0., 8.], [4., 0., 14.], [-10., 0., 14.]);
        quad([-10., 10., 8.], [20., 10., 8.], [20., 10., 14.], [-10., 10., 14.]);
        // Lane 2 (z = 18..24): continuous ramp climbing from y = 0 at x = -2 to y = 4 at x = 10.
        quad([-2., 0., 18.], [10., 4., 18.], [10., 4., 24.], [-2., 0., 24.]);

        // Two landing decks under a ceiling that a broad downward probe
        // from eight metres above the takeoff point would hit first.
        quad([-5., 4., 30.], [5., 4., 30.], [5., 4., 34.], [-5., 4., 34.]);
        quad([-5., -2., 30.], [-1., -2., 30.], [-1., -2., 34.], [-5., -2., 34.]);
        quad([1., 1., 30.], [5., 1., 30.], [5., 1., 34.], [1., 1., 34.]);
        let polygons = (0..triangles.len() as u32 / 3).collect::<Vec<_>>();
        let scene = MapCollision {
            tri_bounds: triangle_bounds(&vertices, &triangles),
            positions: vertices.into(),
            indices: triangles.into(),
            polygons: polygons.into(),
            masks: Vec::new().into(),
            grid: None,
            terrain_positions: Vec::new().into(),
            terrain_indices: Vec::new().into(),
            has_terrain: false,
            kill_y: -40.,
        };
        let ctx = Context::new();
        let tree = build(Positions::F32(&scene.positions), &scene.indices);
        let installed = ctx.collision_install(&scene, &tree, None).unwrap();
        ctx.world(|world| {
            crate::units::f3::f3_init_in(world, installed.world, -40., 0).unwrap();
            world.ai.ground_probe = Some(Box::new(GroundProbe::new(world)));
            world.ai.begin_probe_tick(1);
            assert_eq!(landing_floor(world, Vec3::new(-3., 0., 32.)).unwrap().y, -2.);
            assert_eq!(landing_floor(world, Vec3::new(3., 0., 32.)).unwrap().y, 1.);
            assert!(landing_floor(world, Vec3::new(0., 0., 32.)).is_none());
            // Upper walkway to a lower-level target 10 m below must detect the drop instead of hitting y = 0.
            assert_eq!(
                drop_between(world, Vec3::new(0., 10., 0.), Vec3::new(10., 0., 0.)),
                DropCheck::Drop
            );
            // Lower floor to an upper-level target over a pit must detect the pit instead of hitting the ceiling.
            assert_eq!(
                drop_between(world, Vec3::new(0., 0., 11.), Vec3::new(10., 10., 11.)),
                DropCheck::Drop
            );
            // Valid ascending ramp remains clear.
            assert_eq!(
                drop_between(world, Vec3::new(0., 0.67, 21.), Vec3::new(9., 3.67, 21.)),
                DropCheck::Clear
            );
            // Short (< 1.5 m) straight recovery walk off an upper walkway edge is rejected.
            world.ai.edge_walks = true;
            assert!(edge_between(world, Vec3::new(3.5, 10., 0.), Vec3::new(4.5, 10., 0.)));
            assert!(!edge_between(world, Vec3::new(0., 10., 0.), Vec3::new(3.0, 10., 0.)));
        })
        .unwrap();
    }
}
