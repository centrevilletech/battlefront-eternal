//! 2005 ground movement helper and per-tick control update, completely
//! separate from the released 2004 `GroundGoto` implementation in `nav/goto.rs`.
//!
//! Plans routes directly on the map's 2005 planning graph (`Swbf2Graph` with
//! weighted alternate routing and dynamic arc-group deltas) and 2D planning
//! barriers (`BarrierSearch` + 2-pass corner smoothing), streaming legs ahead
//! into `PathExecutor` with horizontal arrival, live barrier lookahead, and
//! jump/jet-jump arc triggers.

use super::super::analogs::{analogs_with_turn, apply_jet_and_posture, Intent};
use super::super::barriers::{BarrierSet, Work};
use super::super::goto::{GotoMode, GotoWorld};
use super::super::math::{d2, f32, h2, normalize, Vec3};
use super::super::planner::PathNode;
use super::super::units::{
    has_jetpack, kind, traversal_mask, traversal_radius, Air, NavUnit, UnitRef,
};
use super::super::{ControlHost, Nav};
use crate::gen::Character;
use crate::store::Ref;
use super::cursor::Swbf2Cursor;
use super::graph::{RouteQuery, ARC_JET_JUMP, ARC_JUMP};
use super::exits::Exit;
use super::{ProbeKind, RouteRefusal, WalkLeg};

/// Path node flag bit requesting a ground jump on entering the segment.
const NODE_FLAG_JUMP: i32 = 0x20;
/// Path node flag bit requesting a jet-jump launch on entering the segment.
const NODE_FLAG_JET_JUMP: i32 = 0x40;
/// Maximum horizontal distance from a jump-arc landing node at which the jump
/// triggers without first meeting a floor edge or low obstacle.
const JUMP_TRIGGER_REACH: f64 = 5.5;
/// Lookahead (metres) for detecting a floor edge ahead on a jump arc.
const JUMP_EDGE_LOOK: f64 = 1.25;
/// Lookahead (metres) for detecting a low obstacle/parapet ahead on a jump arc.
const JUMP_WALL_LOOK: f64 = 1.8;
/// Vertical difference above which a planning-graph waypoint's Y belongs to a
/// map-wide planning plane or another storey rather than the soldier's landing deck.
const LANDING_Y_REPROJECT_THRESHOLD: f64 = 6.0;

/// Horizontal distance (metres) at or above which routed orders plan on the
/// planning graph rather than trying local barrier search first.
const GRAPH_RANGE_SQ: f64 = 2500.0;
/// The longest walk the drop check looks along.
pub(crate) const DROP_CHECK_REACH: f64 = 30.0;

/// Whether a straight walk from `from` to `to` lies within the drop check's reach: the one rule for that boundary,
/// used by the check itself and by the walks that wait for it (a walk outside it, or not a finite line, is never
/// checked and never waited for).
pub(crate) fn drop_check_reaches(from: Vec3, to: Vec3) -> bool {
    v8math::hypot(to.x - from.x, to.z - from.z) <= DROP_CHECK_REACH
}

/// A straight push ends where its last floor probe lands. A longer order
/// can ask for another leg from there, with a fresh view of the floor.
fn checked_endpoint(unit: &NavUnit, origin: Vec3, end: Vec3) -> Vec3 {
    if !matches!(unit.kind, kind::SOLDIER | kind::DROIDEKA)
        || h2(origin.x, origin.z, end.x, end.z) <= DROP_CHECK_REACH * DROP_CHECK_REACH
    {
        return end;
    }
    let t = DROP_CHECK_REACH / v8math::hypot(end.x - origin.x, end.z - origin.z);
    Vec3::new(
        origin.x + (end.x - origin.x) * t,
        origin.y + (end.y - origin.y) * t,
        origin.z + (end.z - origin.z) * t,
    )
}

/// What the drop check of a soldier's straight walk answered ([`Swbf2GotoWorld::drop_between`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropCheck {
    /// Floor under every sample.
    Clear,
    /// A sample with nothing under it.
    Drop,
    /// The tick's rays cannot cover it now: the walk waits for the rays held for it in a later tick.
    Wait,
    /// It is never checked: beyond [`drop_check_reaches`], not a finite line, or no collision to look with. The
    /// walk is not waited for.
    Unseen,
}

/// Lookahead distance (metres) tested against 2D planning barriers every tick.
const BARRIER_LOOKAHEAD: f64 = 5.0;
const BARRIER_LOOKAHEAD_SQ: f64 = BARRIER_LOOKAHEAD * BARRIER_LOOKAHEAD;

fn lookahead_radius(radius: f64) -> f64 {
    v8math::min(0.15, radius * 0.5)
}

/// Extra barrier work shared by flag carriers each tick. Each search checks half this threshold, or what
/// remains if less, between expansions. The last expansion can take the count over the threshold.
pub(super) const CARRIER_WORK_PER_TICK: f64 = 4096.0;
/// The most floor samples one such way is judged by.
const CARRIER_FLOOR_RAYS: f64 = 120.0;

/// Cosine threshold (~10.3 deg) below which `smooth_path` rounds a sharp corner.
const SMOOTH_CORNER_DOT: f64 = 0.984;

/// Local barrier search work cap per leg.
const LOCAL_SEARCH_CAP: f64 = 128.0;

/// Pool two more local searches per admitted route start. A single difficult
/// exit can use the pool without multiplying its cost by the size of a wave.
pub(super) const EXIT_WORK_PER_TICK: f64 =
    2.0 * LOCAL_SEARCH_CAP * super::Swbf2Nav::ORDER_STARTS_PER_TICK as f64;

/// Maximum buffered nodes kept in a streamed executor before holding off lookahead.
const STREAM_NODE_SOFT_CAP: usize = 22;

/// Stuck thresholds matching the path follower's clocks.
const STALL_SECONDS: f64 = 3.0;
const STALL_SECONDS_DROIDEKA: f64 = 6.0;
const STALL_RADIUS: f64 = 2.0;
const NO_GAIN_SECONDS: f64 = 5.0;
const NO_GAIN_SECONDS_DROIDEKA: f64 = 6.0;
const NODE_NEAR: f64 = 0.2;
const STUCK_NOW: f64 = 6.5;

/// Sustained opposing wall-contact thresholds for stepping back and around low
/// parapets and ledges without triggering facing reversals on brief wall grazes.
const WALL_PRESS_TRIGGER: f64 = 0.35;
const WALL_DETOUR_DURATION: f64 = 0.65;
const WALL_NORMAL_HOLD: f64 = 4.0;
const WALL_PROGRESS_RADIUS_SQ: f64 = 0.45 * 0.45;
/// How far along a sidestep the drop check looks: about the ground a running soldier covers in the step's
/// [`WALL_DETOUR_DURATION`].
const DETOUR_LOOK: f64 = 4.5;

/// The drop check along a sidestep from `at` in the horizontal direction `(dx, dz)`.
fn sidestep_drop(world: &mut dyn Swbf2GotoWorld, at: Vec3, (dx, dz): (f64, f64)) -> DropCheck {
    world.drop_between(at, Vec3::new(at.x + DETOUR_LOOK * dx, at.y, at.z + DETOUR_LOOK * dz), false)
}

/// The floor samples of one [`sidestep_level`].
const DETOUR_RAYS: u32 = 6;

/// Whether the floor goes on along a sidestep without a ledge higher than a step, up or down. A platform's raised rim
/// fails, and so does the slope below it.
fn sidestep_level(world: &mut dyn Swbf2GotoWorld, at: Vec3, (dx, dz): (f64, f64)) -> bool {
    let mut y = at.y;
    for i in 1..=DETOUR_RAYS {
        let distance = DETOUR_LOOK * f64::from(i) / f64::from(DETOUR_RAYS);
        let point = Vec3::new(at.x + distance * dx, y, at.z + distance * dz);
        let Some(floor) = world.corner_floor(point) else { return false };
        if v8math::abs(floor.y - y) > crate::movement::soldier::STEP_HEIGHT {
            return false;
        }
        y = floor.y;
    }
    true
}

/// How far a step round a wall's corner may go to either side of the way (tried in quarters of it), how far the way
/// on from the step must be clear of walls (past the corner), and the room kept to either side of that way for the
/// soldier's body.
const CORNER_STEP: f64 = 3.0;
const CORNER_LOOK: f64 = 4.0;
const CORNER_ROOM: f64 = 0.4;
/// The spacing of a corner step's floor samples: no coarser than the soldier's body (twice [`CORNER_ROOM`]).
const CORNER_SAMPLE: f64 = 2.0 * CORNER_ROOM;
/// A judged leg's floor samples ([`super::super::route::MapNavigation::leg_keeps_floor`]): their spacing, the most on
/// one straight piece, and how far below the last a soldier lands from.
const LEG_SAMPLE: f64 = 1.5;
const LEG_STEPS: f64 = 60.0;
const LEG_DROP: f64 = 3.0;
/// The most rays one corner step candidate casts, all counted in the tick's ray room: one wall ray to the step, the
/// floor samples to it (at most `CORNER_STEP / CORNER_SAMPLE`, rounded up: 4), three wall rays on the way on and its
/// floor samples over [`CORNER_LOOK`] (5). A search casts one more first, for the floor under the first point.
pub(super) const CORNER_CANDIDATE_RAYS: u32 = 13;
/// The most rays a look at the ledge a soldier presses against casts: six for a landing beyond it, three for its top and
/// the samples of the way on (six metres).
const LEDGE_RAYS: u32 = 9 + 12;

/// Maximum raised-floor height above the soldier's feet that Enhanced may jump onto (within JumpHeight = 1.5 m).
const LEDGE_JUMP_HEIGHT: f64 = 1.25;

/// Whether a raised ledge or parapet directly ahead along `(ux, uz)` has a
/// continuous raised deck or floor across the landing.
fn ledge_ahead(
    world: &mut dyn Swbf2GotoWorld,
    pos: Vec3,
    ux: f64,
    uz: f64,
    to_len: f64,
    flag_battle: bool,
) -> bool {
    const LANDING: [f64; 6] = [1.5, 2.0, 3.0, 4.0, 5.0, 6.0];
    if !world.corner_room(LEDGE_RAYS) {
        return false;
    }
    let mut raised = |d: f64| {
        let p = Vec3::new(pos.x + ux * d, pos.y, pos.z + uz * d);
        let floor = if flag_battle { world.ledge_floor(p) } else { world.corner_floor(p) };
        floor.filter(|f| {
            let rise = f.y - pos.y;
            rise > crate::movement::soldier::STEP_HEIGHT && rise <= LEDGE_JUMP_HEIGHT
        })
    };
    let deck = LANDING.into_iter().all(|d| raised(d).is_some());
    let ledge = if deck {
        None
    } else {
        [0.75, 1.0, 1.25].into_iter().find_map(&mut raised)
    };
    deck || ledge.is_some_and(|top| {
        // The jump can carry the soldier past a nearby waypoint.
        let reach = if flag_battle { LANDING[5] } else { v8math::min(to_len, LANDING[5]) };
        floor_run(
            world,
            top,
            Vec3::new(pos.x + ux * reach, top.y, pos.z + uz * reach),
            f64::INFINITY,
            false,
        )
        .is_some()
    })
}

/// The floor under the way from `from` (on its floor) toward `to`, sampled every [`CORNER_SAMPLE`] or closer over
/// its first `upto` metres, the last sample at `upto` (or at `to`, when nearer). `level`: each sample's floor lies
/// within a step's height of the soldier's own floor (`from`'s); else of the sample before it (a ramp). The floor at
/// the last sample, or None at a sample with no floor within a step.
fn floor_run(world: &mut dyn Swbf2GotoWorld, from: Vec3, to: Vec3, upto: f64, level: bool) -> Option<Vec3> {
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    let length = v8math::hypot(dx, dz);
    let span = v8math::min(length, upto);
    if !span.is_finite() || span <= 0.0 {
        return Some(from);
    }
    let n = v8math::ceil(span / CORNER_SAMPLE) as u32;
    let mut last = from;
    for i in 1..=n {
        let t = span * f64::from(i) / f64::from(n) / length;
        let y = if level { from.y } else { last.y };
        last = world.corner_floor(Vec3::new(from.x + dx * t, y, from.z + dz * t))?;
    }
    Some(last)
}

const EXIT_LIVE_RAYS: u32 = 2 * 24;

enum ExitCheck {
    Wait,
    Blocked,
    Clear(Vec3),
}

/// A steady climb and a single high ledge can have the same endpoints.
/// At 0.2 m spacing even the steepest walkable ramp rises less than the
/// mover's step height. Check each rise, including the final one.
pub(in crate::ai) fn exit_climb(
    from: Vec3, to: Vec3, mut floor: impl FnMut(Vec3) -> Option<Vec3>,
) -> bool {
    use crate::movement::soldier::STEP_HEIGHT;
    let mut y = from.y;
    for part in [0.25, 0.5, 0.75] {
        let probe = Vec3::new(
            from.x + (to.x - from.x) * part,
            from.y + (to.y - from.y) * part,
            from.z + (to.z - from.z) * part,
        );
        let Some(sample) = floor(probe) else { return false };
        if !(-LEG_DROP..=STEP_HEIGHT).contains(&(sample.y - y)) {
            return false;
        }
        y = sample.y;
    }
    (-LEG_DROP..=STEP_HEIGHT).contains(&(to.y - y))
}

/// Check one step on the current floor, including moving platforms. Short
/// wall rays follow the slope so a crest cannot hide a wall further on.
/// Check both shoulders during planning and the actual step while steering.
fn exit_step(world: &mut dyn Swbf2GotoWorld, from: Vec3, to: Vec3, wide: bool) -> ExitCheck {
    let (dx, dz) = (to.x - from.x, to.z - from.z);
    let length = v8math::hypot(dx, dz);
    if !length.is_finite() || !from.y.is_finite() {
        return ExitCheck::Blocked;
    }
    if length == 0. {
        return ExitCheck::Clear(from);
    }
    // Leave two live rays each for 24 more walkers. A larger reservation
    // can starve a late planner once earlier walkers are already moving.
    if !world.corner_room(if wide { 4 + EXIT_LIVE_RAYS } else { 2 }) {
        return ExitCheck::Wait;
    }
    // A ground normal of 0.6 allows a rise of four thirds of the run.
    // The live floor probe already starts 0.5 m above the supplied height.
    const RISE: f64 = CORNER_SAMPLE * 4. / 3.;
    let y = from.y + (RISE - 0.5);
    let next = if length <= CORNER_SAMPLE {
        Vec3::new(to.x, y, to.z)
    } else {
        let t = CORNER_SAMPLE / length;
        Vec3::new(from.x + dx * t, y, from.z + dz * t)
    };
    let Some(at) = world.leg_floor_below(next) else { return ExitCheck::Blocked };
    let rise = at.y - from.y;
    if !(-LEG_DROP..=RISE).contains(&rise) || (at.x == from.x && at.z == from.z) {
        return ExitCheck::Blocked;
    }
    if rise > crate::movement::soldier::STEP_HEIGHT {
        // Three more floor samples, then the remaining wall rays.
        if !world.corner_room(if wide { 6 + EXIT_LIVE_RAYS } else { 4 }) {
            return ExitCheck::Wait;
        }
        if !exit_climb(from, at, |p| world.leg_floor_below(p)) {
            return ExitCheck::Blocked;
        }
    }
    if !wide && world.corner_wall(from, at, f64::INFINITY) {
        return ExitCheck::Blocked;
    }
    if wide {
        if world.exit_wall(from, at, from) {
            return ExitCheck::Blocked;
        }
        for side in [CORNER_ROOM, -CORNER_ROOM] {
            let offset = |p: Vec3| Vec3::new(p.x - side * dz / length, p.y, p.z + side * dx / length);
            if world.exit_wall(offset(from), offset(at), from) {
                return ExitCheck::Blocked;
            }
        }
    }
    ExitCheck::Clear(at)
}

/// A rule of ours for soldiers: the way from `start` to a route's first point `first` meets a wall within its first
/// metres (the corner of a wall the leg clips), and no start hub elsewhere would do. The step round it: the nearest
/// point square to the way, up to [`CORNER_STEP`] to either side (the left first at each distance), to which the step
/// is clear of walls and planning barriers (`blocked`, the walk's own), with a floor under every sample of the way
/// there and under the step itself within a step's height of the soldier's own floor, and from which the way on to
/// `first` is clear of walls for [`CORNER_LOOK`], along its middle and [`CORNER_ROOM`] to either side, of barriers,
/// and of drops: its floor sampled as the way to the step is over [`CORNER_LOOK`], and past that the walk's own drop
/// check. The soldier walks there and keeps his route. (Turning to a start hub elsewhere sent Jabba's flag carrier to
/// a hub 8 m behind him whose route led back past him, and his next plan turned him round again. A step across a
/// barrier cannot be walked: on Kamino a soldier planned one every few ticks and never moved. A step checked only by
/// the walk's drop check, which samples every 1.5 m short of the end, could leave a bridge's edge at 0.75, 1.5 or
/// 2.25 m.) A check that has to wait (`waits`, or the tick's rays spent) counts as a drop: no step is taken
/// unchecked. Cost: at most eight steps, each two barrier tests and [`CORNER_CANDIDATE_RAYS`] rays, every one counted
/// in the tick's ray room (a step whose rays do not fit is not tried: the search ends there), and one walk drop check.
pub(super) fn corner_step(
    world: &mut dyn Swbf2GotoWorld,
    blocked: &mut dyn FnMut(Vec3, Vec3) -> bool,
    start: Vec3,
    first: Vec3,
    waits: bool,
    forced: bool,
) -> Option<Vec3> {
    let (dx, dz) = (first.x - start.x, first.z - start.z);
    let length = v8math::hypot(dx, dz);
    if !length.is_finite() || length <= 0.5 || waits || !world.corner_room(1 + CORNER_CANDIDATE_RAYS) {
        return None;
    }
    let (lx, lz) = (-dz / length, dx / length);
    let beside = |p: Vec3, by: f64| Vec3::new(p.x + lx * by, p.y, p.z + lz * by);
    // The way on aims at knee height over the floor under the first point, found once at the soldier's level.
    let first_floor = world.corner_floor_below(Vec3::new(first.x, start.y, first.z)).map_or(start.y, |f| f.y);
    for quarter in 1..=4 {
        let reach = CORNER_STEP * f64::from(quarter) / 4.0;
        for side in [1.0, -1.0] {
            let step = beside(start, reach * side);
            if blocked(start, step) || blocked(step, first) {
                continue;
            }
            if !world.corner_room(CORNER_CANDIDATE_RAYS) {
                return None;
            }
            if world.corner_wall(start, step, reach) {
                continue;
            }
            let Some(step) = floor_run(world, start, step, reach, true) else { continue };
            let on = |p: Vec3, by: f64| {
                let b = beside(p, by);
                Vec3::new(b.x, first_floor, b.z)
            };
            if [0.0, CORNER_ROOM, -CORNER_ROOM].into_iter().any(|by| world.corner_wall(beside(step, by), on(first, by), CORNER_LOOK)) {
                continue;
            }
            if floor_run(world, step, first, CORNER_LOOK, false).is_none() {
                continue;
            }
            let onward = v8math::hypot(first.x - step.x, first.z - step.z);
            let drop = if onward > CORNER_LOOK { world.drop_between(step, first, forced) } else { DropCheck::Clear };
            match drop {
                DropCheck::Clear | DropCheck::Unseen => return Some(step),
                DropCheck::Wait => return None,
                DropCheck::Drop => {}
            }
        }
    }
    None
}

/// The leap branch of a 2005 soldier's controller update: one jump press
/// carrying the request's vector while no jet sequence runs.
pub(super) fn leap_swbf2(unit: &NavUnit, intent: &mut Intent, vector: Vec3) -> bool {
    let Some(s) = unit.soldier.as_ref() else {
        return false;
    };
    if s.lock > 0.0 || s.air != Air::None {
        return true;
    }
    let aimed = (vector.x * vector.x + vector.y * vector.y + vector.z * vector.z > 0.0)
        .then_some(vector);
    intent.jump = true;
    intent.jet_direction = Some(aimed);
    true
}

/// The jet branch of a 2005 soldier's controller update, then the posture branch.
pub(super) fn apply_jet_and_posture_swbf2(
    unit: &NavUnit,
    intent: &mut Intent,
    pending: bool,
    jetting: bool,
    vector: Vec3,
    stance: f64,
    end: bool,
) -> (bool, bool, bool) {
    // A 2005 droideka folds and unfolds only through wanted_mode; sending
    // crouch from posture control would toggle its deploy state every tick.
    if unit.kind == kind::DROIDEKA {
        return (pending, jetting, end);
    }
    let running = pending || jetting;
    let Some(s) = unit.soldier.as_ref().filter(|_| running) else {
        let (pending, jetting) =
            apply_jet_and_posture(unit, intent, pending, jetting, vector, stance);
        return (pending, jetting, end);
    };
    if s.lock > 0.0 {
        return (false, jetting, end);
    }
    let aimed = (vector.x * vector.x + vector.y * vector.y + vector.z * vector.z > 0.0)
        .then_some(vector);
    let mut jetting = jetting;
    if end && s.air == Air::Jet {
        intent.jump = true;
    }
    if s.air == Air::Jump {
        intent.jump = true;
        intent.jet_direction = Some(aimed);
    } else if !jetting {
        intent.jump = true;
        intent.jet_direction = Some(aimed);
        jetting = true;
    } else if s.air != Air::Jet {
        jetting = false;
    }
    (false, jetting, false)
}

/// Extended world queries used on 2005 navigation paths.
pub trait Swbf2GotoWorld: GotoWorld {
    fn as_goto_world_mut(&mut self) -> &mut dyn GotoWorld;

    fn line_of_walk(&mut self, from: Vec3, to: Vec3, unit: &NavUnit) -> bool;
    /// Whether a wall stands between a soldier at `from` and a route point at `to` (a rule of ours, see
    /// [`Swbf2Cursor::init_graph`]). A world without collision sees none.
    fn wall_between(&mut self, _from: Vec3, _to: Vec3, _within: f64) -> bool {
        false
    }
    /// Whether a soldier's straight walk from `from` to `to` passes over a drop (a rule of ours: the floor
    /// sampled along the line, under a per-tick ray allowance). [`DropCheck::Wait`] when the tick's allowance
    /// cannot cover it (`forced` casts from the rays held for the oldest waiting walk); [`DropCheck::Unseen`] when
    /// it is never checked. A world without collision sees none.
    fn drop_between(&mut self, _from: Vec3, _to: Vec3, _forced: bool) -> DropCheck {
        DropCheck::Clear
    }
    /// Whether the floor ends on a straight recovery walk from `from` to `to`.
    /// A world without collision sees no edge.
    fn edge_between(&mut self, _from: Vec3, _to: Vec3) -> bool {
        false
    }
    /// Whether `rays` more rays fit in the tick's ray room, which counts a corner step's rays ([`corner_step`]). A
    /// world without collision has room.
    fn corner_room(&mut self, _rays: u32) -> bool {
        true
    }
    /// The walkable floor within a step's height of `p` (from 0.65 m above it to 0.75 m below, as
    /// [`Self::step_floor`]), its ray counted in the tick's ray room.
    fn corner_floor(&mut self, p: Vec3) -> Option<Vec3> {
        self.step_floor(p)
    }
    /// The walkable floor within a jump's height of `p` (from 1.25 m above it to 0.75 m below),
    /// used by Enhanced ledge-jump checks; its ray is counted in the tick's ray room.
    fn ledge_floor(&mut self, p: Vec3) -> Option<Vec3> {
        self.corner_floor(p)
    }
    /// The floor under `p` from 0.5 m above it to 8 m below (where [`Self::wall_between`] aims), its ray counted in
    /// the tick's ray room.
    fn corner_floor_below(&mut self, p: Vec3) -> Option<Vec3> {
        self.foot(p)
    }
    /// Like [`Self::corner_floor_below`], including a moving platform in its current position.
    fn leg_floor_below(&mut self, p: Vec3) -> Option<Vec3> {
        self.corner_floor_below(p)
    }
    /// [`Self::leg_floor_below`] for a flag carrier's way: not counted in the tick's ray room, which the other bots
    /// leave too little of for a way across a hall.
    fn carrier_floor_below(&mut self, p: Vec3) -> Option<Vec3> {
        self.leg_floor_below(p)
    }
    /// [`Self::wall_between`] toward `to` standing on its floor already (`to.y`): one ray, counted in the tick's ray
    /// room.
    fn corner_wall(&mut self, from: Vec3, to: Vec3, within: f64) -> bool {
        self.wall_between(from, to, within)
    }
    /// A planning ray. Both shoulders use the same foot position for door triggers.
    fn exit_wall(&mut self, from: Vec3, to: Vec3, _feet: Vec3) -> bool {
        self.corner_wall(from, to, f64::INFINITY)
    }
    fn crosses(&mut self, from: Vec3, to: Vec3, unit: &NavUnit, _movement: u8) -> bool {
        self.line_of_walk(from, to, unit)
    }
    fn try_crosses(
        &mut self,
        from: Vec3,
        to: Vec3,
        unit: &NavUnit,
        movement: u8,
        _kind: ProbeKind,
    ) -> Option<bool> {
        Some(self.crosses(from, to, unit, movement))
    }
    fn observe_navigation(&mut self, nav: &mut super::super::route::MapNavigation) -> bool {
        self.collision_snapshot()
            .is_some_and(|(e, f)| nav.observe_collision(e, f))
    }
    fn collision_snapshot(&mut self) -> Option<((u64, u64), &[u8])> {
        None
    }
    fn objective_approach_radius(&self, _unit: &NavUnit, _point: Vec3) -> Option<f64> {
        None
    }
    /// A soldier responding to an enemy flag pickup can follow a one-way jump down to a lower deck.
    fn enemy_has_flag(&self, _unit: &NavUnit) -> bool {
        false
    }
    /// In a battle for flags, the unit's routes leave out an open arc of the planning graph that barriers shut (`shut.rs`).
    fn avoids_shut_arcs(&self, _unit: &NavUnit) -> bool {
        false
    }
    /// An Enhanced walker's step round a wall keeps off raised rims where it can.
    fn keeps_off_ledges(&self, _unit: &NavUnit) -> bool {
        false
    }
    /// Enhanced soldiers can jump onto a low ledge after pressing against it.
    fn can_jump_ledge(&self, _unit: &NavUnit) -> bool {
        false
    }
    fn objective_area(&self, _unit: &NavUnit, _point: Vec3) -> bool {
        false
    }
    /// An Enhanced bot walking to its assigned post in a ground battle.
    fn enhanced_post_walk(&self, _unit: &NavUnit, _point: Vec3) -> bool {
        false
    }
    /// The Character the unit is, to find it among the flag carriers ([`super::Swbf2Nav::carriers`]).
    fn character(&self, _unit: &NavUnit) -> Option<Ref<Character>> {
        None
    }
    /// Ground battles attach floorless goals horizontally; space battles refuse
    /// off-graph floorless goals outside capital-ship interiors.
    fn attaches_floorless_goals(&self) -> bool {
        false
    }
    fn step_floor(&mut self, point: Vec3) -> Option<Vec3> {
        self.foot(point)
    }
    fn combat_floor(&mut self, point: Vec3) -> Option<Vec3> {
        self.foot(point)
    }
    fn sees_approach(&mut self, _at: Vec3, _target: Vec3) -> bool {
        true
    }
    fn approach_floor(&mut self, point: Vec3) -> Option<Vec3> {
        self.foot(point)
    }
    /// A jump or a hub waypoint must land on the same reachable level.
    /// A broader search for an approach can find an overhead deck instead.
    fn landing_floor(&mut self, point: Vec3) -> Option<Vec3> {
        self.approach_floor(point).filter(|f| f.y <= point.y + 2.5 && f.y >= point.y - super::walk::MAX_DROP)
    }
    fn column_floor(&mut self, _point: Vec3) -> Option<Vec3> {
        None
    }
    fn foot(&mut self, p: Vec3) -> Option<Vec3> {
        Some(p)
    }
}

fn craft(unit: &NavUnit) -> bool {
    unit.kind == kind::HOVER || unit.kind == kind::WALKER
}

fn arrival_reach(unit: &NavUnit) -> f64 {
    if craft(unit) {
        v8math::max(super::super::executor::near_radius(unit), 1.0)
    } else {
        1.0
    }
}

/// Turn-rate scale for 2005 bots (soldiers turn at four times MaxTurnSpeed).
pub(crate) fn bot_turn(unit: &NavUnit) -> f64 {
    if unit.kind == kind::SOLDIER {
        crate::movement::soldier::swbf2::SWBF2_AI_TURN
    } else {
        1.0
    }
}

fn airborne(unit: &NavUnit) -> bool {
    unit.soldier.as_ref().is_some_and(|s| s.air != Air::None)
}

/// Horizontal steering stick while jetting toward a target point.
pub(super) fn jet_stick(unit: &NavUnit, point: Vec3) -> Option<(f64, f64)> {
    let s = unit.soldier.as_ref()?;
    if s.air != Air::Jet {
        return None;
    }
    let (dx, dz) = (point.x - unit.position.x, point.z - unit.position.z);
    let d = v8math::hypot(dx, dz);
    if d <= 1e-6 || !d.is_finite() {
        return Some((0.0, 0.0));
    }
    let coef = super::super::analogs::coefficients(unit);
    let yaw = s.aim_yaw.unwrap_or(0.0);
    let (fx, fz) = (v8math::sin(yaw), v8math::cos(yaw));
    let (ux, uz) = (dx / d, dz / d);
    let a = fx * ux + fz * uz;
    let b = -(fz * ux - fx * uz);
    if coef.strafe <= 1e-9 {
        return Some((v8math::min(v8math::max(a, 0.0), 1.0), 0.0));
    }
    let (u, w) = (a / coef.forward, b / coef.strafe);
    let (au, aw) = (v8math::abs(u), v8math::abs(w));
    Some(if au <= aw {
        (u / aw, if w <= 0.0 { -1.0 } else { 1.0 })
    } else {
        (if u <= 0.0 { -1.0 } else { 1.0 }, w / au)
    })
}

/// Mid-air landing stick during a jump or fall so the soldier touches down on
/// the current waypoint instead of overshooting.
fn landing_stick(unit: &NavUnit, waypoint: Vec3) -> Option<(f64, f64)> {
    let s = unit.soldier.as_ref()?;
    if !matches!(s.air, Air::Jump | Air::Other) {
        return None;
    }
    let (p, v) = (unit.position, unit.velocity);
    let g = crate::movement::soldier::GRAVITY;
    let disc = v.y * v.y + 2.0 * g * (p.y - waypoint.y);
    let t = if disc > 0.0 {
        (v.y + v8math::sqrt(disc)) / g
    } else {
        v.y / g
    };
    if t <= 1.0 / 60.0 || !t.is_finite() {
        return None;
    }
    let (wx, wz) = ((waypoint.x - p.x) / t - v.x, (waypoint.z - p.z) / t - v.z);
    let need = v8math::hypot(wx, wz);
    if need <= 1e-6 || !need.is_finite() {
        return Some((0.0, 0.0));
    }
    let scale = v8math::min(need, 1.0);
    let coef = super::super::analogs::coefficients(unit);
    let yaw = s.aim_yaw.unwrap_or(0.0);
    let (fx, fz) = (v8math::sin(yaw), v8math::cos(yaw));
    let (ux, uz) = (wx / need, wz / need);
    let a = fx * ux + fz * uz;
    let b = -(fz * ux - fx * uz);
    if coef.strafe <= 1e-9 {
        return Some((v8math::min(v8math::max(a, 0.0), 1.0) * scale, 0.0));
    }
    let (u, w) = (a / coef.forward, b / coef.strafe);
    let (au, aw) = (v8math::abs(u), v8math::abs(w));
    Some(if au <= aw {
        ((u / aw) * scale, (if w <= 0.0 { -1.0 } else { 1.0 }) * scale)
    } else {
        ((if u <= 0.0 { -1.0 } else { 1.0 }) * scale, (w / au) * scale)
    })
}

/// Dedicated 2005 ground movement helper. Chosen once at helper construction
/// when `Nav::swbf2` is present, leaving 2004 `GroundGoto` untouched.
#[derive(Clone, Debug)]
pub struct Swbf2GroundGoto {
    pub control: usize,
    pub destination: Vec3,
    requested: Vec3,
    mode: GotoMode,
    pub failed: bool,
    pub cursor: Option<Swbf2Cursor>,
    arrived: bool,
    target: Option<UnitRef>,
    follow_distance: f64,
    remembered: bool,
    combat: bool,
    last_refresh: f64,
    last_tick_time: Option<f64>,
    pub(crate) replans: u8,
    progress_origin: Vec3,
    stationary: f64,
    best_to_goal: f64,
    best_for: Vec3,
    no_gain: f64,
    aim_point: Vec3,
    aim_target: Option<UnitRef>,
    deferred: bool,
    /// With `deferred`: the walk itself waits for the tick's route starts (its order is set up; it begins again
    /// with `begin_walk`), not a whole order given in the air.
    walk_waits: bool,
    rerouted: bool,
    // A retry close to the door can now fit the ordinary search. It must
    // still check for the wall or drop that stopped this same post walk.
    guarded_post: bool,
}

impl Swbf2GroundGoto {
    pub fn new(control: usize) -> Self {
        Self {
            control,
            destination: Vec3::default(),
            requested: Vec3::default(),
            mode: GotoMode::Route,
            failed: false,
            cursor: None,
            arrived: true,
            target: None,
            follow_distance: 0.0,
            remembered: false,
            combat: false,
            last_refresh: 0.0,
            last_tick_time: None,
            replans: 0,
            progress_origin: Vec3::default(),
            stationary: 0.0,
            best_to_goal: f64::INFINITY,
            best_for: Vec3::default(),
            no_gain: 0.0,
            aim_point: Vec3::default(),
            aim_target: None,
            deferred: false,
            walk_waits: false,
            rerouted: false,
            guarded_post: false,
        }
    }
}

/// Push `point` horizontally out of enabled 2D planning barriers, falling back
/// to cluster face ejection when multiple barriers overlap.
fn push_out_of_barriers(
    barriers: &mut BarrierSet,
    point: Vec3,
    radius: f64,
    mask: u32,
) -> Vec3 {
    if mask == 0 || barriers.point_clear(point, radius, mask).0 {
        return point;
    }
    let mut corrected = point;
    if barriers.correct(&mut corrected, radius, mask)
        && barriers.point_clear(corrected, radius, mask).0
    {
        return corrected;
    }
    let mut cluster = [Vec3::default(); 16];
    let count = barriers.eject_cluster(point, radius, mask, &mut cluster);
    let mut best = corrected;
    let mut best_d2 = f64::INFINITY;
    for &cand in &cluster[..count] {
        if barriers.point_clear(cand, radius, mask).0 {
            let d = h2(point.x, point.z, cand.x, cand.z);
            if d < best_d2 {
                best_d2 = d;
                best = cand;
            }
        }
    }
    best
}

/// Run two passes of barrier-checked corner smoothing: sharp corners
/// (`dot <= 0.984`) receive chamfer vertices at `+-radius` with the corner
/// moved to the triangle centroid when clear of barriers; collinear interior
/// vertices with no special flag are simplified when clear.
/// Returns false if an interior point ran out of room in either pass.
fn smooth_path(
    pts: &mut [Vec3; 32],
    flags: &mut [i32; 32],
    len: &mut usize,
    barriers: &mut BarrierSet,
    radius: f64,
    mask: u32,
) -> bool {
    if *len < 3 || mask == 0 {
        return true;
    }
    let mut complete = true;
    let chamfer_r = v8math::max(radius, 0.5);
    for _pass in 0..2 {
        if *len < 3 {
            break;
        }
        let mut out_pts = [Vec3::default(); 32];
        let mut out_flags = [0i32; 32];
        let mut out_len = 0usize;
        out_pts[0] = pts[0];
        out_flags[0] = flags[0];
        out_len += 1;

        for i in 1..(*len - 1) {
            // The last slot is reserved for the endpoint. A second pass
            // can shorten the result again, so remember either pass filling up.
            complete &= out_len + 1 < out_pts.len();
            let prev = out_pts[out_len - 1];
            let cur = pts[i];
            let next = pts[i + 1];
            let f = flags[i];
            let special = ((f | flags[i - 1]) & (NODE_FLAG_JUMP | NODE_FLAG_JET_JUMP)) != 0;
            if special {
                if out_len + 1 < 32 {
                    out_pts[out_len] = cur;
                    out_flags[out_len] = f;
                    out_len += 1;
                }
                continue;
            }
            let (ax, az) = (cur.x - prev.x, cur.z - prev.z);
            let (bx, bz) = (next.x - cur.x, next.z - cur.z);
            let la = v8math::hypot(ax, az);
            let lb = v8math::hypot(bx, bz);
            if la < 0.05 || lb < 0.05 {
                if f != 0 && out_len + 1 < 32 {
                    out_pts[out_len] = cur;
                    out_flags[out_len] = f;
                    out_len += 1;
                }
                continue;
            }
            let (ux, uz) = (ax / la, az / la);
            let (vx, vz) = (bx / lb, bz / lb);
            let dot = ux * vx + uz * vz;
            if dot <= SMOOTH_CORNER_DOT && out_len + 4 <= 32 {
                let ca = v8math::min(chamfer_r, la * 0.35);
                let cb = v8math::min(chamfer_r, lb * 0.35);
                let ya = cur.y + (prev.y - cur.y) * (ca / la);
                let yb = cur.y + (next.y - cur.y) * (cb / lb);
                let before = Vec3::new(f32(cur.x - ux * ca), ya, f32(cur.z - uz * ca));
                let after = Vec3::new(f32(cur.x + vx * cb), yb, f32(cur.z + vz * cb));
                let mid = Vec3::new(
                    f32((before.x + cur.x + after.x) / 3.0),
                    (before.y + cur.y + after.y) / 3.0,
                    f32((before.z + cur.z + after.z) / 3.0),
                );
                let clear = barriers.point_clear(before, radius, mask).0
                    && barriers.point_clear(mid, radius, mask).0
                    && barriers.point_clear(after, radius, mask).0
                    && !barriers.segment_blocked(prev, before, radius, mask, None)
                    && !barriers.segment_blocked(before, mid, radius, mask, None)
                    && !barriers.segment_blocked(mid, after, radius, mask, None)
                    && !barriers.segment_blocked(after, next, radius, mask, None);
                if clear {
                    out_pts[out_len] = before;
                    out_flags[out_len] = 0;
                    out_len += 1;
                    out_pts[out_len] = mid;
                    out_flags[out_len] = 0;
                    out_len += 1;
                    out_pts[out_len] = after;
                    out_flags[out_len] = f;
                    out_len += 1;
                    continue;
                }
            } else if dot > SMOOTH_CORNER_DOT
                && f == 0
                && !barriers.segment_blocked(prev, next, radius, mask, None)
            {
                continue;
            }
            if out_len + 1 < 32 {
                out_pts[out_len] = cur;
                out_flags[out_len] = f;
                out_len += 1;
            }
        }
        out_pts[out_len] = pts[*len - 1];
        out_flags[out_len] = flags[*len - 1];
        out_len += 1;

        pts[..out_len].copy_from_slice(&out_pts[..out_len]);
        flags[..out_len].copy_from_slice(&out_flags[..out_len]);
        *len = out_len;
    }
    complete
}

/// On overlapping margins the first panel's only clear exit can be on the
/// far side of its neighbour. The search starts at the ejection point. A
/// short ejection keeps the original position as a prefix, a long one
/// replaces it. Check the actual approach in both cases.
fn blocked_exit(barriers: &mut BarrierSet, from: Vec3, pts: &[Vec3], mask: u32) -> bool {
    let mut first = if pts.len() > 2 && pts[0] == from { pts[1] } else { pts[0] };
    first != from && barriers.obstruct_solid_body_outside_start(from, &mut first, mask)
}

/// Build one local leg `(from -> to)` using 2D planning barriers and
/// `BarrierSearch`, smoothing detour corners with two passes of [`smooth_path`].
#[allow(clippy::too_many_arguments)]
fn build_local_leg(
    barriers: &mut BarrierSet,
    search: &mut super::super::search::BarrierSearch,
    from: Vec3,
    to: Vec3,
    radius: f64,
    mask: u32,
    arc_flags: u8,
    pts: &mut [Vec3; 32],
    flags: &mut [i32; 32],
) -> Option<usize> {
    flags.fill(0);
    // Jump and jet-jump arcs travel directly across the gap with node flags.
    if arc_flags != 0 {
        let mut nf = 0i32;
        if arc_flags & ARC_JUMP != 0 {
            nf |= NODE_FLAG_JUMP;
        }
        if arc_flags & ARC_JET_JUMP != 0 {
            nf |= NODE_FLAG_JET_JUMP;
        }
        pts[0] = from;
        pts[1] = to;
        flags[1] = nf;
        return Some(2);
    }
    let mut prefix_len = 0usize;
    let mut leg_start = from;
    if mask != 0 && !barriers.point_clear(from, radius, mask).0 {
        let escaped = push_out_of_barriers(barriers, from, radius, mask);
        let escape_sq = h2(from.x, from.z, escaped.x, escaped.z);
        let margin_limit = radius + 0.5;
        if escape_sq > margin_limit * margin_limit {
            let mut probe = to;
            if !barriers.obstruct_solid_body_outside_start(from, &mut probe, mask) {
                pts[0] = from;
                pts[1] = to;
                return Some(2);
            }
            leg_start = escaped;
        } else if escape_sq > 1e-4 {
            pts[0] = from;
            prefix_len = 1;
            leg_start = escaped;
        }
    }
    if mask == 0
        || h2(leg_start.x, leg_start.z, to.x, to.z) <= 1e-4
        || !barriers.segment_blocked(leg_start, to, radius, mask, None)
    {
        pts[prefix_len] = leg_start;
        pts[prefix_len + 1] = to;
        let mut n = prefix_len + 2;
        if prefix_len == 0 && n > 2 {
            smooth_path(pts, flags, &mut n, barriers, radius, mask);
        }
        return Some(n);
    }
    if search.begin_local(barriers, leg_start, to, radius, mask) {
        let mut work = Work {
            count: 0.0,
            cap: LOCAL_SEARCH_CAP,
        };
        search.step(barriers, &mut work);
        let mut raw = [Vec3::default(); 32];
        if let Some(raw_len) = search.collect_path(&mut raw) {
            if raw_len >= 2 && prefix_len + raw_len <= 32 {
                pts[prefix_len..prefix_len + raw_len].copy_from_slice(&raw[..raw_len]);
                let mut n = prefix_len + raw_len;
                if prefix_len == 0 {
                    smooth_path(pts, flags, &mut n, barriers, radius, mask);
                }
                return Some(n);
            }
        }
    }
    // Single-barrier fallback for narrow margins where best-first search stops early.
    if let Some(detour) = super::walk::barrier_detour(barriers, leg_start, to, radius, mask) {
        let mids = detour.points();
        if !mids.is_empty() && prefix_len + mids.len() + 2 <= 32 {
            pts[prefix_len] = leg_start;
            let mut k = prefix_len + 1;
            for &m in mids {
                pts[k] = m;
                k += 1;
            }
            pts[k] = to;
            let mut n = k + 1;
            if prefix_len == 0 {
                smooth_path(pts, flags, &mut n, barriers, radius, mask);
            }
            return Some(n);
        }
    }
    None
}

/// Whether a walk by `nodes` keeps to the floor from `start`: under a sample every [`LEG_SAMPLE`] or closer it goes
/// down no more than a soldier lands from ([`LEG_DROP`]) since the last. A walk the tick's rays cannot cover does not
/// pass. A flag `carrier`'s way casts up to [`CARRIER_FLOOR_RAYS`] outside the tick's room.
fn way_keeps_floor(start: Vec3, mut nodes: impl Iterator<Item = Vec3>, world: &mut dyn Swbf2GotoWorld, carrier: bool) -> bool {
    let mut at = start;
    let mut left = CARRIER_FLOOR_RAYS;
    nodes.all(|node| {
        let (from, length) = (at, v8math::hypot(node.x - at.x, node.z - at.z));
        let steps = v8math::ceil(length / LEG_SAMPLE);
        let room = if carrier {
            left -= steps;
            left >= 0.0
        } else {
            steps <= LEG_STEPS && world.corner_room(steps as u32)
        };
        room && (1..=steps as u32).all(|i| {
            let t = f64::from(i) / steps;
            let above = Vec3::new(from.x + (node.x - from.x) * t, at.y + LEG_SAMPLE, from.z + (node.z - from.z) * t);
            match if carrier { world.carrier_floor_below(above) } else { world.leg_floor_below(above) } {
                Some(floor) if floor.y >= at.y - LEG_DROP => { at = floor; true }
                _ => false,
            }
        })
    })
}

/// A one-way jump can lead to a lower deck. Check both the near side of
/// the landing and the authored centre, avoiding a random point on its rim.
/// Keep the actual height for steering in the air.
fn lower_landing(from: Vec3, to: Vec3, world: &mut dyn Swbf2GotoWorld) -> Option<Vec3> {
    use super::walk::MAX_DROP;
    let distance = v8math::hypot(to.x - from.x, to.z - from.z);
    if distance > 2.0 * MAX_DROP || !world.corner_room(6) {
        return None;
    }
    // Look from the takeoff level first so we never target a deck through another floor.
    let mut probe = |t: f64| {
        let mut p = Vec3::new(from.x + (to.x - from.x) * t, from.y, from.z + (to.z - from.z) * t);
        world.corner_floor_below(p).or_else(|| {
            p.y -= MAX_DROP;
            world.corner_floor_below(p)
        })
    };
    let deck = probe(1.0)?;
    let drop = from.y - deck.y;
    if drop <= MAX_DROP || drop > 2.0 * MAX_DROP { return None; }
    // One jump reaches a nearer landing: what lies between (the steep side of a tower) only slides him down to it.
    if distance < JUMP_TRIGGER_REACH { return Some(deck); }
    for reach in [JUMP_TRIGGER_REACH, (JUMP_TRIGGER_REACH + distance) * 0.5] {
        let floor = probe(reach / distance)?;
        if (floor.y - deck.y).abs() > 0.75 { return None; }
    }
    Some(deck)
}

impl super::super::route::MapNavigation {
    /// Consume one-shot jump (`0x20`) or jet-jump (`0x40`) node flags when the
    /// executor steps onto a flagged node while grounded. Returns `true` when
    /// an unsafe jump across an unlandable drop was aborted so the caller stops
    /// immediately at the rim.
    fn trigger_node_actions(
        &mut self,
        control: usize,
        unit: &NavUnit,
        executor: &super::super::executor::PathExecutor,
        world: &mut dyn Swbf2GotoWorld,
    ) -> bool {
        if airborne(unit) {
            return false;
        }
        let path = executor.path;
        let idx = executor.index;
        let Some(node) = self.common.store.paths[path].nodes.get_mut(idx) else {
            return false;
        };
        let nflag = node.flag;
        if nflag & NODE_FLAG_JET_JUMP != 0 {
            node.flag &= !NODE_FLAG_JET_JUMP;
            let wp = Vec3::new(node.x, node.y, node.z);
            let dx = wp.x - unit.position.x;
            let dz = wp.z - unit.position.z;
            let h = v8math::hypot(dx, dz);
            // The launch rises at least as steeply as the 0.7071 (45 degree) lift of the jet-jump node.
            #[allow(clippy::approx_constant)]
            let dy = v8math::max(wp.y - unit.position.y, 0.7071 * h);
            let mut dir = Vec3::new(dx, dy, dz);
            normalize(&mut dir);
            self.common.controls[control].jet.pending = true;
            self.common.controls[control].jet.vector = dir;
        } else if nflag & NODE_FLAG_JUMP != 0 {
            let wp = Vec3::new(node.x, node.y, node.z);
            let dx = wp.x - unit.position.x;
            let dz = wp.z - unit.position.z;
            let h = v8math::hypot(dx, dz);
            if !h.is_finite() || h <= 0.5 {
                node.flag &= !NODE_FLAG_JUMP;
                return false;
            }
            let (ux, uz) = (dx / h, dz / h);
            let chase = world.enemy_has_flag(unit);
            let landing = self.swbf2.as_ref().and_then(|state| {
                let leg = state.legs.get(control)?.as_ref()?;
                let graph = state.graph.as_ref()?;
                let arc = graph.arcs.get(leg.arc?)?;
                if !arc.one_way() || !arc.jump() { return None; }
                Some((graph.hubs.get(arc.end)?.pos(), leg.radius, leg.mask))
            });
            let edge_look = v8math::min(if chase && landing.is_some() { JUMP_WALL_LOOK } else { JUMP_EDGE_LOOK }, h);
            let ahead = Vec3::new(
                unit.position.x + ux * edge_look,
                unit.position.y,
                unit.position.z + uz * edge_look,
            );
            // A low rail is floor to the step probe and can sit just below the knee ray.
            let at_edge = world.step_floor(ahead).is_none_or(|floor| {
                chase && landing.is_some() && floor.y - unit.position.y > crate::movement::soldier::STEP_HEIGHT
            });
            let at_wall = !at_edge
                && world.wall_between(unit.position, wp, v8math::min(JUMP_WALL_LOOK, h));
            if !at_edge && !at_wall && h > JUMP_TRIGGER_REACH {
                return false;
            }
            // The ordinary floor check rejects decks more than one drop below.
            if let Some(deck) = landing.and_then(|(centre, radius, mask)| {
                // A landing at the foot of a tower lies in the margin of the tower's own barrier.
                let near = h2(centre.x, centre.z, unit.position.x, unit.position.z) < JUMP_TRIGGER_REACH * JUMP_TRIGGER_REACH;
                if !near && !self.common.barriers.point_clear(centre, radius, mask).0 { return None; }
                lower_landing(unit.position, centre, world)
            }) {
                node.flag &= !NODE_FLAG_JUMP;
                let state = self.swbf2.as_mut().unwrap();
                let leg = state.legs[control].as_mut().unwrap();
                leg.movement = super::walk::PARAPET_DROP;
                leg.end = deck;
                let mut dir = Vec3::new(deck.x - unit.position.x, 0., deck.z - unit.position.z);
                normalize(&mut dir);
                state.set_jump_pending_directed(control, dir);
                return false;
            }
            // Verify a reachable landing floor within one foot-jump's reach before
            // launching; ignore upper decks/ceilings (> 2.5 m up) and deep pits (> MAX_DROP).
            let landing_supported = [2.5, 4.0, 5.5, 6.5].into_iter().any(|reach| {
                let d = v8math::min(reach, h);
                let probe = Vec3::new(
                    unit.position.x + ux * d,
                    unit.position.y,
                    unit.position.z + uz * d,
                );
                world.landing_floor(probe).is_some()
            });
            node.flag &= !NODE_FLAG_JUMP;
            if landing_supported {
                if let Some(state) = self.swbf2.as_mut() {
                    state.set_jump_pending_directed(control, Vec3::new(ux, 0.0, uz));
                }
            } else {
                if let Some(leg) = self
                    .swbf2
                    .as_mut()
                    .and_then(|s| s.legs.get_mut(control))
                    .and_then(Option::as_mut)
                {
                    leg.barrier_blocked = true;
                }
                return true;
            }
        }
        false
    }

    /// 2005 per-tick path update: runs the path executor, triggers jump /
    /// jet-jump node flags, and performs 5.0 m live 2D barrier lookahead.
    pub fn swbf2_control_update(
        &mut self,
        control: usize,
        dt: f64,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
    ) {
        if matches!(self.swbf2.as_ref().and_then(|s| s.legs.get(control)),
            Some(Some(WalkLeg { exit: Exit::Waiting | Exit::Checking { .. } | Exit::Blocked, .. }))) {
            self.hold_exit(control, unit);
            return;
        }
        let leader_ref = self.controls[control].leader;
        let leader = leader_ref.and_then(|r| world.leader(r));
        if let Some(leader) = &leader {
            self.control_sample_trail(control, dt, leader, world.as_goto_world_mut(), unit);
        }
        let has_executor = self.controls[control].executor.is_some();
        if !has_executor && self.controls[control].stranded {
            self.controls[control].stranded_for = f32(self.controls[control].stranded_for + dt);
        } else if self.controls[control].stranded_for != 0.0
            && d2(unit.position, self.controls[control].stranded_at) > 4.0
        {
            self.controls[control].stranded_for = 0.0;
        }
        let Some(mut executor) = self.controls[control].executor.take() else {
            return;
        };
        if let Some(leg) = self
            .swbf2
            .as_mut()
            .and_then(|s| s.legs.get_mut(control))
            .and_then(Option::as_mut)
        {
            leg.start = unit.position;
        }
        let mut aborted_jump = self.trigger_node_actions(control, unit, &executor, world);
        let escaping_barrier = if unit.soldier.is_some() {
            let state = self.swbf2.as_ref().unwrap();
            let leg = state.legs[control];
            let esc = leg.is_some_and(|l| {
                l.local
                    && executor.last(&self.common.store)
                    && !self
                        .common
                        .barriers
                        .point_clear(unit.position, l.radius, l.mask)
                        .0
                    && self
                        .common
                        .barriers
                        .point_clear(unit.position, 0.0, l.mask)
                        .0
                    && self
                        .common
                        .barriers
                        .point_clear(executor.waypoint, l.radius, l.mask)
                        .0
            });
            executor.hold = state.held[control] || airborne(unit) || esc;
            esc
        } else {
            let state = self.swbf2.as_ref().unwrap();
            executor.hold = state.held[control];
            false
        };
        // Live 5 m barrier lookahead along the active segment.
        if !airborne(unit) && !escaping_barrier {
            let check = self
                .swbf2
                .as_ref()
                .and_then(|s| s.legs.get(control))
                .and_then(|l| *l)
                .filter(|l| l.movement == 0 && l.mask != 0)
                // Do not turn back from the very panel this leg was checked
                // to cross. The approach and later arcs keep their lookahead.
                .filter(|l| !(l.checked_crossing && l.exit == Exit::Guarded && executor.waypoint == l.queued_end));
            if let Some(l) = check {
                let p = unit.position;
                let wp = executor.waypoint;
                let (dx, dz) = (wp.x - p.x, wp.z - p.z);
                let dist_sq = dx * dx + dz * dz;
                let look_r = lookahead_radius(l.radius);
                if dist_sq > 0.04
                    && self.common.barriers.point_clear(p, look_r, l.mask).0
                {
                    let probe = if dist_sq > BARRIER_LOOKAHEAD_SQ {
                        let scale = BARRIER_LOOKAHEAD / v8math::sqrt(dist_sq);
                        Vec3::new(p.x + dx * scale, p.y, p.z + dz * scale)
                    } else {
                        wp
                    };
                    if self
                        .common
                        .barriers
                        .segment_blocked(p, probe, look_r, l.mask, None)
                    {
                        if let Some(leg) = self.swbf2.as_mut().unwrap().legs[control].as_mut() {
                            leg.barrier_blocked = true;
                        }
                    }
                }
            }
        }
        let wp_before = executor.waypoint;
        let segs_before = self.common.controls[control].segments;
        let complete = {
            let Nav {
                store,
                controls,
                queue,
                current,
                ..
            } = &mut self.common;
            let mut host = ControlHost {
                controls,
                queue,
                current,
                control,
            };
            executor.tick(store, &mut host, dt, unit);
            executor.complete
        };
        let segs_after = self.common.controls[control].segments;
        if segs_after < segs_before {
            if let Some(leg) = self
                .swbf2
                .as_mut()
                .and_then(|s| s.legs.get_mut(control))
                .and_then(Option::as_mut)
            {
                if leg.queued_arc.is_some() || leg.queued_final {
                    leg.arc = leg.queued_arc.take();
                    leg.end = leg.queued_end;
                    leg.movement = leg.queued_movement;
                    leg.final_leg = leg.queued_final;
                    leg.queued_movement = 0;
                    leg.queued_final = false;
                }
            }
        }
        if !complete && !aborted_jump && executor.waypoint != wp_before {
            aborted_jump = self.trigger_node_actions(control, unit, &executor, world);
        }
        if aborted_jump {
            self.common.controls[control].request.valid = false;
        }
        // The follower can advance early or cut a turn. Check its actual
        // steering after advancing, even while the first leg is still active.
        self.guard_exit(control, unit, world);
        if complete && leader.is_none() {
            executor.release(&mut self.store);
        } else if self.controls[control].executor.is_none() {
            self.controls[control].executor = Some(executor);
        } else {
            executor.release(&mut self.store);
        }
    }

    fn hold_exit(&mut self, control: usize, unit: &NavUnit) {
        let request = &mut self.common.controls[control].request;
        request.valid = false;
        request.steering_target = unit.position;
    }

    fn guard_exit(&mut self, control: usize, unit: &NavUnit, world: &mut dyn Swbf2GotoWorld) {
        let request = self.common.controls[control].request;
        if !request.valid || airborne(unit) {
            return;
        }
        if let Some(Some(leg)) = self.swbf2.as_mut().and_then(|s| s.legs.get_mut(control)) {
            if leg.exit != Exit::Guarded || leg.movement != 0 {
                return;
            }
            match exit_step(world, unit.position, request.steering_target, false) {
                ExitCheck::Wait => self.hold_exit(control, unit),
                ExitCheck::Blocked => {
                    leg.exit = Exit::Blocked;
                    self.hold_exit(control, unit);
                }
                ExitCheck::Clear(_) => {}
            }
        }
    }

    /// Sustained parapet/ledge unstick for 2005 ground units: brief wall brushes
    /// keep steering straight at the node (avoiding corridor facing reversals),
    /// while pressing into an opposing wall without progress steps back and around
    /// along the outward wall normal and reports `avoid_side` to recovery.
    /// Two rules of ours for soldiers and droidekas: a sidestep never walks off a drop (the side over a drop gives way
    /// to the other, and with drops on both there is no step), and when a sidestep ends the walk plans its way again
    /// from where the body stands ([`WallPress::rejoin`]), so it does not cut back across a gap to its old line.
    fn update_wall_press(
        &mut self,
        control: usize,
        dt: f64,
        unit: &NavUnit,
        contact: Option<Vec3>,
        world: &mut dyn Swbf2GotoWorld,
    ) {
        if unit.kind != kind::SOLDIER && unit.kind != kind::DROIDEKA {
            return;
        }
        let req = self.common.controls[control].request;
        let flag_battle = self.swbf2.as_ref().is_some_and(|state| state.flag_battle);
        let walking = self.common.controls[control].executor.as_ref().is_some_and(|e| !e.hold);
        let Some(wp_slot) = self
            .swbf2
            .as_mut()
            .and_then(|s| s.wall_press.get_mut(control))
        else {
            return;
        };
        if wp_slot.normal_age < WALL_NORMAL_HOLD {
            wp_slot.normal_age = v8math::min(WALL_NORMAL_HOLD, wp_slot.normal_age + dt);
        }
        if !req.valid || airborne(unit) {
            wp_slot.pressed = 0.0;
            wp_slot.detour_left = 0.0;
            return;
        }
        let pos = unit.position;
        if wp_slot.detour_left > 0.0 {
            wp_slot.detour_left = v8math::max(0.0, wp_slot.detour_left - dt);
            if let Some(c) = contact {
                let cl = v8math::sqrt(c.x * c.x + c.z * c.z);
                if cl > 1e-6 {
                    let (nx, nz) = (c.x / cl, c.z / cl);
                    if nx * wp_slot.detour_x + nz * wp_slot.detour_z < -0.35 {
                        // Detour ran into a corner wall: end early and flip side after cooldown.
                        wp_slot.detour_left = 0.0;
                        wp_slot.pressed = 0.0;
                        wp_slot.side = if wp_slot.side >= 0.0 { -1.0 } else { 1.0 };
                        wp_slot.normal_x = nx;
                        wp_slot.normal_z = nz;
                        wp_slot.normal_age = 0.0;
                        wp_slot.rejoin = true;
                        return;
                    }
                }
            }
            if wp_slot.detour_left <= 0.0 {
                wp_slot.rejoin = true;
            }
            let (dx, dz, side) = (wp_slot.detour_x, wp_slot.detour_z, wp_slot.side);
            self.common.controls[control].request.steering_target =
                Vec3::new(pos.x + 3.0 * dx, pos.y, pos.z + 3.0 * dz);
            self.common.controls[control].avoid_side = side;
            return;
        }
        if h2(pos.x, pos.z, wp_slot.anchor_x, wp_slot.anchor_z) > WALL_PROGRESS_RADIUS_SQ {
            wp_slot.anchor_x = pos.x;
            wp_slot.anchor_z = pos.z;
            wp_slot.pressed = v8math::max(0.0, wp_slot.pressed - dt * 2.0);
            wp_slot.leapt = false;
        }
        let to_x = req.waypoint.x - pos.x;
        let to_z = req.waypoint.z - pos.z;
        let to_len = v8math::sqrt(to_x * to_x + to_z * to_z);
        if to_len <= 0.05 {
            if contact.is_none() {
                wp_slot.pressed = v8math::max(0.0, wp_slot.pressed - dt * 2.0);
            }
            return;
        }
        let (ux, uz) = (to_x / to_len, to_z / to_len);
        let Some(c) = contact else {
            // A sloped parapet foot pushes back with a steep non-walkable normal
            // that produces no horizontal wall-avoidance vector. In Enhanced,
            // when a walking soldier makes no forward progress toward his waypoint,
            // still test for a jumpable ledge ahead.
            let stalled_forward = flag_battle && walking
                && !wp_slot.leapt
                && unit.kind == kind::SOLDIER
                && world.can_jump_ledge(unit)
                && (unit.velocity.x * ux + unit.velocity.z * uz) < 1.5;
            if stalled_forward {
                wp_slot.pressed += dt;
                if wp_slot.pressed >= WALL_PRESS_TRIGGER {
                    wp_slot.pressed = 0.0;
                    if ledge_ahead(world, pos, ux, uz, to_len, flag_battle) {
                        wp_slot.leapt = true;
                        self.swbf2
                            .as_mut()
                            .unwrap()
                            .set_jump_pending_directed(control, Vec3::new(ux, 0.0, uz));
                    }
                }
            } else {
                wp_slot.pressed = v8math::max(0.0, wp_slot.pressed - dt * 2.0);
            }
            return;
        };
        let cl = v8math::sqrt(c.x * c.x + c.z * c.z);
        if cl <= 1e-6 {
            return;
        }
        let (nx, nz) = (c.x / cl, c.z / cl);
        if nx * ux + nz * uz >= -0.25 {
            return;
        }
        wp_slot.normal_x = nx;
        wp_slot.normal_z = nz;
        wp_slot.normal_age = 0.0;
        wp_slot.pressed += dt;
        if wp_slot.pressed < WALL_PRESS_TRIGGER {
            return;
        }
        // A sidestep rejoins the same line when the floor itself is just too high to step onto.
        // Require a raised landing all the way across the jump, or floor on from the ledge across the jump (the
        // stairs behind a courtyard's parapet), so a railing over a drop fails.
        // Something above the floor can still stop the jump, so it takes turns with the sidestep.
        if !wp_slot.leapt
            && unit.kind == kind::SOLDIER
            && world.can_jump_ledge(unit)
            && ledge_ahead(world, pos, ux, uz, to_len, flag_battle)
        {
            wp_slot.pressed = 0.0;
            wp_slot.leapt = true;
            self.swbf2
                .as_mut()
                .unwrap()
                .set_jump_pending_directed(control, Vec3::new(ux, 0.0, uz));
            return;
        }
        wp_slot.leapt = false;
        let (tx, tz) = (nz, -nx);
        let mut chosen = if wp_slot.side != 0.0 {
            wp_slot.side
        } else if tx * ux + tz * uz >= 0.0 {
            1.0
        } else {
            -1.0
        };
        let toward = |side: f64| {
            let rx = 0.55 * nx + 0.85 * side * tx;
            let rz = 0.55 * nz + 0.85 * side * tz;
            let rl = v8math::sqrt(rx * rx + rz * rz);
            if rl > 1e-6 { (rx / rl, rz / rl) } else { (nx, nz) }
        };
        // The step is looked along before it is taken; when the tick's rays cannot tell, the body presses on and
        // looks again on the next tick.
        match sidestep_drop(world, pos, toward(chosen)) {
            DropCheck::Wait => return,
            DropCheck::Drop => match sidestep_drop(world, pos, toward(-chosen)) {
                DropCheck::Clear | DropCheck::Unseen => chosen = -chosen,
                DropCheck::Wait => return,
                DropCheck::Drop => {
                    wp_slot.pressed = 0.0;
                    return;
                }
            },
            DropCheck::Clear | DropCheck::Unseen if flag_battle && world.keeps_off_ledges(unit) => {
                // Over a rim he would stand where no route leads on.
                if !world.corner_room(DETOUR_RAYS) { return; }
                if !sidestep_level(world, pos, toward(chosen)) {
                    if !world.corner_room(DETOUR_RAYS) { return; }
                    if sidestep_level(world, pos, toward(-chosen)) {
                        match sidestep_drop(world, pos, toward(-chosen)) {
                            DropCheck::Clear | DropCheck::Unseen => chosen = -chosen,
                            DropCheck::Wait => return,
                            DropCheck::Drop => {}
                        }
                    }
                }
            }
            DropCheck::Clear | DropCheck::Unseen => {}
        }
        let (dx, dz) = toward(chosen);
        wp_slot.detour_x = dx;
        wp_slot.detour_z = dz;
        wp_slot.detour_left = WALL_DETOUR_DURATION;
        wp_slot.pressed = 0.0;
        wp_slot.side = chosen;
        wp_slot.anchor_x = pos.x;
        wp_slot.anchor_z = pos.z;
        self.common.controls[control].request.steering_target =
            Vec3::new(pos.x + 3.0 * dx, pos.y, pos.z + 3.0 * dz);
        self.common.controls[control].avoid_side = chosen;
    }

    /// 2005 navigation half of the AI input step.
    pub fn swbf2_navigation_input(
        &mut self,
        control: usize,
        unit: &mut NavUnit,
        dt: f64,
        aim: Option<Vec3>,
        facing: bool,
        world: &mut dyn Swbf2GotoWorld,
    ) -> Intent {
        self.control_attach(control, Some(unit));
        let wall_contact = unit
            .soldier
            .as_ref()
            .and_then(|s| s.avoidance)
            .filter(|c| c.x * c.x + c.z * c.z > 1e-6);
        // The path follower steers straight at its active node without 1-tick wall-contact swings.
        if let Some(s) = unit.soldier.as_mut().filter(|s| s.avoidance.is_some()) {
            s.avoidance = Some(Vec3::default());
        }
        self.swbf2_control_update(control, dt, unit, world);
        let steering = self.controls[control].request.steering_target;
        self.update_wall_press(control, dt, unit, wall_contact, world);
        if self.controls[control].request.steering_target != steering {
            self.guard_exit(control, unit, world);
        }
        let (request, hold) = {
            let c = &self.controls[control];
            (c.request, c.executor.as_ref().map(|e| e.hold))
        };
        let active_leg = self
            .swbf2
            .as_ref()
            .and_then(|s| s.legs.get(control))
            .and_then(|l| *l);
        let escaping_barrier = active_leg.is_some_and(|l| {
            l.local
                && request.valid
                && !self
                    .common
                    .barriers
                    .point_clear(unit.position, l.radius, l.mask)
                    .0
        });
        let hold_used = if escaping_barrier { Some(false) } else { hold };
        let mut intent =
            analogs_with_turn(unit, Some(&request), aim, dt, facing, hold_used, bot_turn(unit), true);
        if request.valid {
            let mut target_wp = request.waypoint;
            if let Some(leg) = active_leg.filter(|l| l.movement == super::walk::PARAPET_DROP) {
                target_wp = leg.end;
            } else if v8math::abs(unit.position.y - target_wp.y) > LANDING_Y_REPROJECT_THRESHOLD {
                let probe = Vec3::new(target_wp.x, unit.position.y, target_wp.z);
                target_wp.y = world.landing_floor(probe).map_or(unit.position.y, |f| f.y);
            }
            if let Some((forward, right)) = landing_stick(unit, target_wp) {
                intent.forward = forward;
                intent.right = right;
            }
        }
        if let Some((forward, right)) = self.controls[control]
            .jet
            .steer
            .and_then(|point| jet_stick(unit, point))
        {
            intent.forward = forward;
            intent.right = right;
        }
        let (pending, jetting, vector, stance, end, leap) = {
            let c = &self.controls[control];
            (
                c.jet.pending,
                c.jetting,
                c.jet.vector,
                c.stance,
                c.jet.end,
                c.jet.leap,
            )
        };
        let leaped = leap && !(pending || jetting) && leap_swbf2(unit, &mut intent, vector);
        let (pending, jetting, end) =
            apply_jet_and_posture_swbf2(unit, &mut intent, pending, jetting, vector, stance, end);
        let c = &mut self.controls[control];
        c.jet.pending = pending;
        c.jetting = jetting;
        c.jet.end = end;
        if leaped {
            c.jet.leap = false;
            c.jet.vector = Vec3::default();
        }
        if let Some(swbf2) = self.swbf2.as_mut() {
            if let Some(dir) = swbf2.take_jump_pending_directed(control) {
                intent.jump = true;
                if let Some(v) = dir {
                    intent.jet_direction = Some(Some(v));
                }
            }
        }
        intent
    }

    /// Cheap, deterministic, zero-allocation reachability and route-length query
    /// between two world points. Works uniformly across 2005 graphs, 2004 graphs,
    /// and graphless barrier arenas.
    #[allow(clippy::too_many_arguments)]
    pub fn route_distance<F>(
        &mut self,
        from: Vec3,
        to: Vec3,
        radius: f64,
        mask: u32,
        can_jet: bool,
        mut line_of_walk: F,
    ) -> RouteQuery
    where
        F: FnMut(Vec3, Vec3) -> bool,
    {
        self.distance_with_clearance(from, to, radius, mask, can_jet, false, |a, b, _| {
            line_of_walk(a, b)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn distance_with_clearance<F>(
        &mut self,
        from: Vec3,
        to: Vec3,
        radius: f64,
        mask: u32,
        can_jet: bool,
        use_cache: bool,
        mut line_of_walk: F,
    ) -> RouteQuery
    where
        F: FnMut(Vec3, Vec3, u8) -> bool,
    {
        self.try_distance_with_clearance(from, to, radius, mask, can_jet, use_cache, |a, b, m| {
            Some(line_of_walk(a, b, m))
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_distance_with_clearance<F>(
        &mut self,
        from: Vec3,
        to: Vec3,
        radius: f64,
        mask: u32,
        can_jet: bool,
        _use_cache: bool,
        mut line_of_walk: F,
    ) -> RouteQuery
    where
        F: FnMut(Vec3, Vec3, u8) -> Option<bool>,
    {
        if mask == 0 || !radius.is_finite() || radius < 0.0 {
            return RouteQuery::UNKNOWN;
        }
        if let Some(state) = &mut self.swbf2 {
            if !self.common.barriers.point_clear(from, radius, mask).0 {
                return RouteQuery::UNKNOWN;
            }
            if !self.common.barriers.point_clear(to, radius, mask).0 {
                return if self.common.barriers.point_clear(to, 0.0, mask).0 {
                    RouteQuery::UNKNOWN
                } else {
                    RouteQuery::UNREACHABLE
                };
            }
            if let Some(graph) = state.graph.as_ref().filter(|g| !g.hubs.is_empty()) {
                if graph.table(mask) < 0 {
                    return RouteQuery::UNKNOWN;
                }
                if !graph.has_mask(mask) {
                    return RouteQuery::UNREACHABLE;
                }
                let Some((s_hub, e_hub, q, s_att, _)) =
                    graph.best_hub_route_2d(from, to, mask, can_jet)
                else {
                    return RouteQuery::UNREACHABLE;
                };
                if q.hops == 0 {
                    let dist = v8math::sqrt(h2(from.x, from.z, to.x, to.z));
                    return RouteQuery::found(dist, 0);
                }
                let egress = v8math::sqrt(h2(
                    to.x,
                    to.z,
                    graph.hubs[e_hub].x,
                    graph.hubs[e_hub].z,
                ));
                if s_att.kind == 1 {
                    if let Some((body_d, hops)) =
                        graph.inside_hub_route_distance_2d(from, s_hub, e_hub, mask, can_jet)
                    {
                        return RouteQuery::found(body_d + egress, hops);
                    }
                }
                let approach = v8math::sqrt(h2(
                    from.x,
                    from.z,
                    graph.hubs[s_hub].x,
                    graph.hubs[s_hub].z,
                ));
                return RouteQuery::found(approach + q.distance + egress, q.hops);
            }
        }
        let distance = v8math::sqrt(d2(from, to));
        if (distance < 50.0 || self.graph.is_none())
            && line_of_walk(from, to, 0) == Some(true)
            && self.barriers.point_clear(from, radius, mask).0
            && self.barriers.point_clear(to, radius, mask).0
            && !self.barriers.segment_blocked(from, to, radius, mask, None)
        {
            return RouteQuery::found(distance, 0);
        }
        self.graph
            .as_ref()
            .map_or(RouteQuery::UNKNOWN, |g| route_distance_2004(g, from, to, mask))
    }

    pub fn swbf2_ground_goto(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        point: Vec3,
        mode: GotoMode,
    ) {
        self.ground_approach(h, unit, world, point, mode, false);
    }

    pub(crate) fn ground_approach(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        point: Vec3,
        mode: GotoMode,
        combat: bool,
    ) {
        h.target = None;
        if mode != GotoMode::Route || combat {
            h.guarded_post = false;
        }
        let same = h.combat == combat;
        h.combat = combat;
        let rev = self.swbf2.as_ref().unwrap().revision;
        if same
            && h.cursor.as_ref().is_some_and(|c| c.revision == rev)
            && h.mode == mode
            && d2(h.requested, point) < 0.01
        {
            return;
        }
        // An order waits (deferred) while its soldier is airborne (and, routed, when the tick's route starts are
        // spent: begin_walk).
        if airborne(unit) && self.controls[h.control].executor.is_some() {
            h.mode = mode;
            h.requested = point;
            h.failed = false;
            h.arrived = false;
            h.deferred = true;
            h.walk_waits = false;
            return;
        }
        self.start_order(h, unit, world, point, mode);
    }

    fn start_order(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        point: Vec3,
        mode: GotoMode,
    ) {
        h.deferred = false;
        self.clear_order_path(h.control);
        h.mode = mode;
        h.replans = 0;
        h.progress_origin = unit.position;
        h.stationary = 0.0;
        h.best_to_goal = f64::INFINITY;
        h.no_gain = 0.0;
        h.last_tick_time = Some(world.time());
        self.begin_walk(h, unit, world, point);
    }

    pub fn swbf2_ground_install_path(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        points: &[Vec3],
    ) {
        let Some(&first) = points.first() else {
            return;
        };
        h.target = None;
        self.clear_order_path(h.control);
        let path = self.common.store.make();
        for point in points {
            if !self.common.store.append(
                path,
                PathNode {
                    x: point.x,
                    y: point.y,
                    z: point.z,
                    flag: 0,
                },
            ) {
                self.common.store.release(path);
                self.fail_walk(h, unit);
                return;
            }
        }
        self.swbf2.as_mut().unwrap().orders[h.control] = Some((path, 1));
        h.mode = GotoMode::Route;
        h.combat = false;
        h.replans = 0;
        h.progress_origin = unit.position;
        h.stationary = 0.0;
        h.best_to_goal = f64::INFINITY;
        h.no_gain = 0.0;
        h.last_tick_time = Some(world.time());
        self.begin_walk(h, unit, world, first);
    }

    fn begin_walk(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        point: Vec3,
    ) {
        h.guarded_post = h.guarded_post && h.mode == GotoMode::Route && h.target.is_none()
            && !h.combat && unit.kind == kind::SOLDIER && world.enhanced_post_walk(unit, point);
        self.swbf2.as_mut().unwrap().exits.forget(h.control);
        self.control_attach(h.control, Some(unit));
        h.deferred = false;
        h.failed = false;
        h.arrived = false;
        h.requested = point;
        h.destination = point;
        h.cursor = None;

        if !point.x.is_finite() || !point.y.is_finite() || !point.z.is_finite() {
            self.fail_walk(h, unit);
            return;
        }
        match h.mode {
            GotoMode::Straight => self.start_straight(h, unit, world, point),
            GotoMode::Unclipped => self.start_unclipped(h, unit, world, point),
            GotoMode::Direct => self.start_direct(h, unit, world, point),
            // Every route walk (an order, a follow and its refresh, a replan, a next leg) begins here, under the
            // tick's route starts: past them the walk waits, deferred, and begins on a later tick with its goal.
            GotoMode::Route if self.swbf2.as_mut().is_some_and(|s| !s.take_order_start(h.control)) => {
                // It stands while it waits: the walk it replaces stops, never goes on toward an old goal.
                self.stand_while_waiting(h.control, unit);
                h.deferred = true;
                h.walk_waits = true;
            }
            GotoMode::Route => {
                self.start_route(h, unit, world, point);
                if h.guarded_post && self.common.controls[h.control].executor.is_some()
                    && self.swbf2.as_ref().unwrap().legs[h.control].is_some_and(|leg| leg.exit == Exit::Ordinary)
                {
                    self.begin_exit_check(h, unit, world);
                }
            }
        }
    }

    /// Straight movement (recovery / short pushes): clips against 2D planning
    /// barriers, ejects overlapping starts, and triggers rooftop jet recovery
    /// when a jet-capable soldier has been stranded under open sky.
    fn start_straight(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        target: Vec3,
    ) {
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let origin = unit.position;
        let requested = v8math::hypot(target.x - origin.x, target.z - origin.z);
        if !requested.is_finite() || mask == 0 {
            self.fail_walk(h, unit);
            return;
        }
        let origin_clear = self.common.barriers.point_clear(origin, radius, mask).0;
        let mut end = target;
        if origin_clear {
            if self
                .common
                .barriers
                .obstruct(origin, &mut end, radius, mask, None, None)
            {
                let length = v8math::sqrt(d2(origin, end));
                let back = 0.25 / v8math::max(length, 0.25);
                end.x += (origin.x - end.x) * back;
                end.z += (origin.z - end.z) * back;
            }
        } else {
            let in_margin = self.common.barriers.point_clear(origin, 0.0, mask).0;
            self.common
                .barriers
                .obstruct_solid_body_outside_start(origin, &mut end, mask);
            if h2(origin.x, origin.z, end.x, end.z) < 0.04
                || (in_margin && !self.common.barriers.point_clear(end, radius, mask).0)
            {
                let esc = push_out_of_barriers(&mut self.common.barriers, origin, radius, mask);
                if h2(origin.x, origin.z, esc.x, esc.z) >= 1e-4 {
                    end = esc;
                }
            }
        }
        let end = checked_endpoint(unit, origin, end);
        let min_sq = if origin_clear { 0.04 } else { 1e-4 };
        let progressed = h2(origin.x, origin.z, end.x, end.z) >= min_sq;
        // A recovery walk has no route to follow. If it would take a soldier
        // or droideka over an edge, let the move choose another direction.
        if progressed
            && (unit.kind == kind::SOLDIER || unit.kind == kind::DROIDEKA)
            && world.edge_between(origin, end)
        {
            self.fail_walk(h, unit);
            return;
        }
        if !progressed && (requested > 0.5 || !origin_clear) {
            let above_feet = Vec3::new(origin.x, origin.y + 0.5, origin.z);
            let jet_recover = self.controls[h.control].stranded_for >= STALL_SECONDS
                && has_jetpack(unit)
                && world.clear_above(above_feet, unit);
            self.fail_walk(h, unit);
            if jet_recover {
                self.controls[h.control].jet.pending = true;
                self.controls[h.control].jet.vector = Vec3::default();
                self.controls[h.control].stranded_for = 0.0;
            }
            return;
        }
        self.install_local_direct(h, unit, origin, end, radius, mask);
    }

    /// A recovery walk that has not got its soldier away: the game's own straight walk, which only collision stops.
    /// In a barrier's margin [`Self::start_straight`] makes of most walks the short step out of it, so a body that
    /// collision keeps from that step never left. A floor's edge still turns it back.
    fn start_unclipped(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        target: Vec3,
    ) {
        let origin = unit.position;
        let end = checked_endpoint(unit, origin, target);
        let length_sq = h2(origin.x, origin.z, end.x, end.z);
        if traversal_mask(unit) == 0 || !(0.04..f64::INFINITY).contains(&length_sq) || world.edge_between(origin, end) {
            self.fail_walk(h, unit);
            return;
        }
        // No barrier class on the leg: its lookahead would give the walk up at the first margin.
        self.install_local_direct(h, unit, origin, end, traversal_radius(unit), 0);
    }

    /// Direct approach: for vehicles uses local barrier search (with straight
    /// fallback); for soldiers clips against 2D planning barriers.
    fn start_direct(&mut self, h: &mut Swbf2GroundGoto, unit: &mut NavUnit, world: &mut dyn Swbf2GotoWorld, target: Vec3) {
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let origin = unit.position;
        if mask == 0 {
            self.fail_walk(h, unit);
            return;
        }
        if craft(unit) {
            let dest = push_out_of_barriers(&mut self.common.barriers, target, radius, mask);
            let mut pts = [Vec3::default(); 32];
            let mut flags = [0i32; 32];
            let built = {
                let state = self.swbf2.as_mut().unwrap();
                build_local_leg(
                    &mut self.common.barriers,
                    &mut state.barrier_search,
                    origin,
                    dest,
                    radius,
                    mask,
                    0,
                    &mut pts,
                    &mut flags,
                )
            };
            // With no room left in the node pool the leg is not installed: the straight approach below follows.
            if built.is_some_and(|n| self.install_leg_nodes(h, unit, &pts[..n], &flags[..n], None, 0, true, true)) {
                h.destination = dest;
                h.cursor = Some(Swbf2Cursor::direct(
                    dest,
                    self.swbf2.as_ref().unwrap().revision,
                ));
                return;
            }
        }
        let origin_clear = self.common.barriers.point_clear(origin, radius, mask).0;
        let mut end = target;
        if origin_clear {
            if self
                .common
                .barriers
                .obstruct(origin, &mut end, radius, mask, None, None)
            {
                let length = v8math::sqrt(d2(origin, end));
                let back = 0.25 / v8math::max(length, 0.25);
                end.x += (origin.x - end.x) * back;
                end.z += (origin.z - end.z) * back;
            }
        } else {
            self.common
                .barriers
                .obstruct_solid_body_outside_start(origin, &mut end, mask);
            if h2(origin.x, origin.z, end.x, end.z) < 0.04 {
                end = push_out_of_barriers(&mut self.common.barriers, origin, radius, mask);
            }
        }
        let end = checked_endpoint(unit, origin, end);
        // A rule of ours for soldiers and droidekas: a slide that would take the body off a drop or floor edge
        // is not made (the fight's move that asked for it picks again).
        if (unit.kind == kind::SOLDIER || unit.kind == kind::DROIDEKA)
            && (world.drop_between(origin, end, false) == DropCheck::Drop
                || world.edge_between(origin, end))
        {
            self.fail_walk(h, unit);
            return;
        }
        self.install_local_direct(h, unit, origin, end, radius, mask);
    }

    fn install_local_direct(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        origin: Vec3,
        end: Vec3,
        radius: f64,
        mask: u32,
    ) {
        let rev = self.swbf2.as_ref().unwrap().revision;
        h.destination = end;
        h.cursor = Some(Swbf2Cursor::direct(end, rev));
        self.swbf2.as_mut().unwrap().legs[h.control] = Some(WalkLeg {
            start: origin,
            end,
            radius,
            mask,
            arc: None,
            exit: Exit::Ordinary,
            queued_arc: None,
            queued_end: Vec3::default(),
            queued_movement: 0,
            queued_final: false,
            movement: 0,
            check_body: false,
            local: true,
            final_leg: true,
            checked_crossing: false,
            barrier_blocked: false,
        });
        let path = self.common.store.make();
        if !self.common.store.append(
            path,
            PathNode {
                x: end.x,
                y: end.y,
                z: end.z,
                flag: 0,
            },
        ) {
            self.common.store.release(path);
            self.fail_walk(h, unit);
            return;
        }
        self.common
            .control_install(h.control, path, true, false, unit);
    }

    /// Routed movement: uses 2D `Swbf2Graph` for long-range (>= 50 m), jump
    /// arcs, or wall-detour routes, and local `BarrierSearch` + 2-pass
    /// `smooth_path` for short-range routes (falling back to the planning graph
    /// whenever local barrier search cannot clear the obstacle).
    fn start_route(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        point: Vec3,
    ) {
        if let Some(nav) = self.swbf2.as_mut() {
            nav.route_starts[0] = nav.route_starts[0].saturating_add(1);
            nav.route_starts[2] = nav.route_starts[2].saturating_add(1);
        }
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        if mask == 0 {
            self.fail_walk(h, unit);
            return;
        }
        let can_jet = has_jetpack(unit);
        let start = unit.position;
        let dest = push_out_of_barriers(&mut self.common.barriers, point, radius, mask);
        h.destination = dest;

        let rev = self.swbf2.as_ref().unwrap().revision;
        let has_graph = self
            .swbf2
            .as_ref()
            .and_then(|s| s.graph.as_ref())
            .is_some_and(|g| !g.hubs.is_empty() && (!craft(unit) || g.has_mask(mask)));

        if has_graph {
            // In space battles, refuse floorless off-graph goals outside ship interiors.
            if !world.attaches_floorless_goals() {
                let far_from_graph = self
                    .swbf2
                    .as_ref()
                    .and_then(|s| s.graph.as_ref())
                    .is_some_and(|g| g.min_gap_2d(dest, mask, can_jet) > 15.0);
                if far_from_graph && world.foot(dest).is_none() {
                    self.swbf2
                        .as_mut()
                        .unwrap()
                        .refusals
                        .count(RouteRefusal::NoTargetFloor);
                    self.fail_walk(h, unit);
                    return;
                }
            }
            let route_info = self
                .swbf2
                .as_ref()
                .and_then(|s| s.graph.as_ref())
                .and_then(|g| g.best_hub_route_2d(start, dest, mask, can_jet));
            let Some(plain) = route_info else {
                self.swbf2
                    .as_mut()
                    .unwrap()
                    .refusals
                    .count(RouteRefusal::NoRoute);
                self.fail_walk(h, unit);
                return;
            };
            let (s_hub, e_hub, q, _, _) = plain;
            let dist_sq = h2(start.x, start.z, dest.x, dest.z);
            let straight = v8math::sqrt(dist_sq);
            let jump_single = q.hops == 1
                && self
                    .swbf2
                    .as_ref()
                    .and_then(|s| s.graph.as_ref())
                    .is_some_and(|g| g.has_jump_arc_between(s_hub, e_hub, mask, can_jet));
            let height_diff = q.hops >= 1 && v8math::abs(dest.y - start.y) > 1.5;
            let wall_detour = q.hops >= 2 && q.distance > straight * 1.35 + 4.0;
            let prefer_graph = dist_sq >= GRAPH_RANGE_SQ
                || (!craft(unit) && q.hops >= 1)
                || wall_detour
                || height_diff
                || jump_single;

            // A rule of ours: a soldier's short straight walk that passes over a drop goes by the centre of its
            // start hub first.
            // The check draws on a per-tick ray allowance. When the tick's rays cannot cover it, the walk waits in
            // the line of waiting walks at the place its first request gives it; the oldest waiting walk of a tick
            // casts from rays held for it at the tick's start (`forced`, within the tick's room). While a walk waits
            // for its check, no other walk's check goes ahead of it: they wait behind it, in the order asked. No walk
            // is decided without its check, and none waits for ever.
            let on_foot = unit.kind == kind::SOLDIER || unit.kind == kind::DROIDEKA;
            let soldier_short = !prefer_graph && on_foot;
            let forced = self.swbf2.as_ref().is_some_and(|s| s.drop_holder() == Some(h.control));
            // Only a walk the check can see waits for it (`drop_check_reaches`, the check's own rule).
            let drop = if !soldier_short {
                DropCheck::Clear
            } else if !drop_check_reaches(start, dest) {
                DropCheck::Unseen
            } else if self.swbf2.as_ref().is_some_and(|s| s.drop_check_waits(h.control)) {
                DropCheck::Wait
            } else {
                world.drop_between(start, dest, forced)
            };
            if drop == DropCheck::Wait {
                if let Some(s) = self.swbf2.as_mut() {
                    s.give_back_order_start(h.control);
                }
                self.stand_while_waiting(h.control, unit);
                h.deferred = true;
                h.walk_waits = true;
                return;
            }
            if drop == DropCheck::Drop {
                let hub = self
                    .swbf2
                    .as_ref()
                    .and_then(|s| s.graph.as_ref())
                    .and_then(|g| g.hubs.get(s_hub))
                    .map(|hub| Vec3::new(hub.x, start.y, hub.z));
                // Only a detour that helps and can be walked: neither leg across a planning barrier, the hub's
                // floor at the soldier's own level, and each leg seen to be clear of drops. A leg the tick's rays
                // cannot see makes the walk wait for its forced check, as the direct line does.
                let barriers = &mut self.common.barriers;
                // A leg the drop check cannot see at all makes that detour unusable (rather than waited for).
                let usable = hub.filter(|hub| {
                    h2(start.x, start.z, hub.x, hub.z) > 1.0
                        && drop_check_reaches(start, *hub)
                        && drop_check_reaches(*hub, dest)
                        && !barriers.segment_blocked(start, *hub, radius, mask, None)
                        && !barriers.segment_blocked(*hub, dest, radius, mask, None)
                        && world.foot(*hub).is_some()
                });
                // (hub, what the legs' checks found: the first leg's answer unless it is clear).
                let legs = usable.map(|hub| match world.drop_between(start, hub, forced) {
                    DropCheck::Clear => (hub, world.drop_between(hub, dest, forced)),
                    other => (hub, other),
                });
                if let Some((_, DropCheck::Wait)) = legs {
                    if let Some(s) = self.swbf2.as_mut() {
                        s.give_back_order_start(h.control);
                    }
                    self.stand_while_waiting(h.control, unit);
                    h.deferred = true;
                    h.walk_waits = true;
                    return;
                }
                if let Some((hub, DropCheck::Clear)) = legs {
                    let pts = [hub, dest];
                    let flags = [0i32; 2];
                    h.cursor = Some(Swbf2Cursor::direct(dest, rev));
                    if !self.install_leg_nodes(h, unit, &pts, &flags, None, 0, true, true) {
                        self.fail_walk(h, unit);
                    }
                    return;
                }
                // No detour clear of the drop, and the route graph has no hop to go by (both ends in one hub): the
                // walk is given up rather than taken across the drop.
                if q.hops == 0 {
                    self.fail_walk(h, unit);
                    return;
                }
            }

            let recent_wall = self
                .swbf2
                .as_ref()
                .is_some_and(|s| s.wall_normal(h.control).is_some());
            // A desk or short wall can lie entirely inside one hub or corridor. After contact,
            // check even a close destination, where a straight retry would hit the same face.
            let short_obstacle = soldier_short
                && (h.replans > 0 || recent_wall)
                && straight > 0.5
                && straight <= 25.0
                && world.wall_between(start, dest, straight);
            let walled_short = short_obstacle || (soldier_short && v8math::abs(dest.y - start.y) > 2.5);

            // A straight walk over a drop the check found is never taken: with no usable detour by the hub (or one
            // whose legs could not be seen clear), the walk goes by the route graph.
            if !prefer_graph && !walled_short && drop != DropCheck::Drop {
                let mut pts = [Vec3::default(); 32];
                let mut flags = [0i32; 32];
                let built = {
                    let state = self.swbf2.as_mut().unwrap();
                    build_local_leg(
                        &mut self.common.barriers,
                        &mut state.barrier_search,
                        start,
                        dest,
                        radius,
                        mask,
                        0,
                        &mut pts,
                        &mut flags,
                    )
                };
                if let Some(n) = built.filter(|&n| {
                    !on_foot || !blocked_exit(&mut self.common.barriers, start, &pts[..n], mask)
                }) {
                    h.cursor = Some(Swbf2Cursor::direct(dest, rev));
                    // No room left in the node pool: the walk fails now instead of holding a cursor with no path.
                    if !self.install_leg_nodes(h, unit, &pts[..n], &flags[..n], None, 0, true, true) {
                        self.fail_walk(h, unit);
                    }
                    return;
                }
            }
            let clearance = if unit.kind == kind::DROIDEKA { 4.0 } else { 0.0 };
            // A droideka needs the same check for a first point behind a wall as a soldier.
            // Keep its larger hub clearance when choosing the route.
            let first_reach = if walled_short {
                v8math::min(straight, 25.0)
            } else {
                super::graph::NEAR_WALL
            };
            // Another, for soldiers and droidekas starting off the graph (attached to its nearest arc, no hub disc or
            // corridor holding them): the route does not start at a hub the straight walk to which passes over a
            // drop. The cheaper end of the nearest arc can lie across a gap (the Death Star's CP3 spawn stands on a
            // narrow bridge, the arc's far end beyond the pit beside it): the route then starts at the arc's other
            // end, when the way there is clear. A check the tick's rays cannot cover makes the walk wait for its
            // forced check, as a short walk's does; a way past the check's reach is not checked.
            let mut plain = plain;
            let mut first_dropped = false;
            // The arc's end not taken, when the straight way to the first one passes over a drop.
            let mut spare = None;
            if on_foot && (plain.3.kind == 0 || plain.3.kind == 2) && q.hops > 0 {
                let other = self.swbf2.as_ref().and_then(|s| s.graph.as_ref()).and_then(|g| {
                    let arc = g.arcs.get(plain.3.arc?)?;
                    if arc.jump() || arc.jet_jump() {
                        return None;
                    }
                    Some((
                        g.hubs.get(plain.0)?.pos(),
                        g.route_from_other_end(plain, dest, mask, can_jet)?,
                    ))
                });
                if let Some((first, other)) = other.filter(|(first, _)| drop_check_reaches(start, *first)) {
                    let waits = self.swbf2.as_ref().is_some_and(|s| s.drop_check_waits(h.control));
                    let mut check = |p: Vec3| if waits { DropCheck::Wait } else { world.drop_between(start, p, forced) };
                    let found = match check(first) {
                        DropCheck::Drop => {
                            let second = self.swbf2.as_ref().and_then(|s| s.graph.as_ref()).and_then(|g| g.hubs.get(other.0)).map(|h| h.pos());
                            match second.map(|p| if drop_check_reaches(start, p) { check(p) } else { DropCheck::Unseen }) {
                                Some(DropCheck::Clear | DropCheck::Unseen) => {
                                    spare = Some(std::mem::replace(&mut plain, other));
                                    DropCheck::Clear
                                }
                                Some(found) => found,
                                None => DropCheck::Drop,
                            }
                        }
                        found => found,
                    };
                    if found == DropCheck::Wait {
                        if let Some(s) = self.swbf2.as_mut() {
                            s.give_back_order_start(h.control);
                        }
                        self.stand_while_waiting(h.control, unit);
                        h.deferred = true;
                        h.walk_waits = true;
                        return;
                    }
                    if found == DropCheck::Drop {
                        first_dropped = true;
                        spare = Some(other);
                    }
                }
            }
            let mut first_walled = false;
            let cursor = {
                let mut walled = |p: Vec3, first: bool| {
                    let wall = on_foot
                        && world.wall_between(
                            start,
                            p,
                            if first { first_reach } else { f64::INFINITY },
                        );
                    first_walled |= first && wall;
                    wall || (first_dropped && (first || world.edge_between(start, p)))
                };
                self.swbf2
                    .as_mut()
                    .and_then(|s| s.graph.as_mut())
                    .and_then(|g| Swbf2Cursor::init_graph(g, Some(plain), start, dest, mask, can_jet, clearance, rev, &mut walled))
            };
            // Another for soldiers: when no start hub elsewhere would do (each led back to the walled one, or back
            // past him along the arc he stands by), a way to the plain route's first point that clips a wall's corner
            // within its first metres is walked round the corner and the route kept (`corner_step`).
            let corner = match cursor.as_ref() {
                Some(c) if !c.detour && (first_walled || short_obstacle) => {
                    // Same-corridor routes have no graph entry point to test. Their first
                    // point is the destination itself, checked above on a retry.
                    let first = if short_obstacle {
                        Some(dest)
                    } else {
                        self.swbf2.as_ref().and_then(|s| s.graph.as_ref()).and_then(|g| g.first_point(plain, start, dest))
                    };
                    let waits = self.swbf2.as_ref().is_some_and(|s| s.drop_check_waits(h.control));
                    let barriers = &mut self.common.barriers;
                    let mut blocked = |a: Vec3, b: Vec3| barriers.segment_blocked(a, b, radius, mask, None);
                    first.and_then(|first| corner_step(world, &mut blocked, start, first, waits, forced))
                }
                _ => None,
            };
            let Some(mut cursor) = cursor else {
                self.swbf2
                    .as_mut()
                    .unwrap()
                    .refusals
                    .count(RouteRefusal::NoRoute);
                self.fail_walk(h, unit);
                return;
            };
            if corner.is_some() {
                // The step first, then the route (a direct walk then goes on to the destination).
                cursor.corner = corner;
                cursor.finished = false;
            }
            h.cursor = Some(cursor);
            // With a drop beside him the leg itself is judged once it is built: a barrier can bend it round the drop (a
            // tree house's rail, round to the ramp) or over one. A leg that leaves the floor gives way to the arc's
            // other end, and a route with neither is refused.
            let judged = spare.is_some() && corner.is_none();
            let mut walked = self.install_next_leg(h, unit, world, judged) && (!judged || self.leg_keeps_floor(h.control, start, world));
            if !walked && h.cursor.is_none() {
                // Barriers shut the first arc, and the routes now leave it out.
                self.replan_walk(h, unit, world);
                return;
            }
            if !walked && judged {
                h.cursor = self.swbf2.as_mut().and_then(|s| s.graph.as_mut())
                    .and_then(|g| Swbf2Cursor::init_graph(g, spare, start, dest, mask, can_jet, clearance, rev, &mut |_, _| false));
                walked = h.cursor.is_some() && self.install_next_leg(h, unit, world, true) && self.leg_keeps_floor(h.control, start, world);
            }
            if !walked {
                self.swbf2
                    .as_mut()
                    .unwrap()
                    .refusals
                    .count(RouteRefusal::NoRoute);
                self.fail_walk(h, unit);
                return;
            }
            self.fill_stream(h, unit, world, false);
            return;
        }

        // Graphless arena or vehicle size with no graph arcs: route locally on 2D barriers.
        let mut pts = [Vec3::default(); 32];
        let mut flags = [0i32; 32];
        let built = {
            let state = self.swbf2.as_mut().unwrap();
            build_local_leg(
                &mut self.common.barriers,
                &mut state.barrier_search,
                start,
                dest,
                radius,
                mask,
                0,
                &mut pts,
                &mut flags,
            )
        };
        if let Some(n) = built {
            h.cursor = Some(Swbf2Cursor::direct(dest, rev));
            if !self.install_leg_nodes(h, unit, &pts[..n], &flags[..n], None, 0, true, true) {
                self.fail_walk(h, unit);
            }
        } else if craft(unit) {
            // A large hull on a map without planning arcs for its size still
            // steers as far toward its goal as barriers permit.
            self.start_direct(h, unit, world, dest);
        } else {
            self.swbf2
                .as_mut()
                .unwrap()
                .refusals
                .count(RouteRefusal::NoRoute);
            self.fail_walk(h, unit);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn install_leg_nodes(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        pts: &[Vec3],
        flags: &[i32],
        arc: Option<usize>,
        movement: u8,
        local: bool,
        final_leg: bool,
    ) -> bool {
        let path = self.common.store.make();
        let skip_start = pts.len() >= 2
            && h2(pts[0].x, pts[0].z, unit.position.x, unit.position.z) < 0.01;
        let slice_from = usize::from(skip_start);
        for (&p, &f) in pts[slice_from..].iter().zip(flags[slice_from..].iter()) {
            if !self.common.store.append(
                path,
                PathNode {
                    x: p.x,
                    y: p.y,
                    z: p.z,
                    flag: f,
                },
            ) {
                self.common.store.release(path);
                return false;
            }
        }
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let start = pts[0];
        let end = *pts.last().expect("non-empty leg");
        self.swbf2.as_mut().unwrap().legs[h.control] = Some(WalkLeg {
            start,
            end,
            radius,
            mask,
            arc,
            exit: Exit::Ordinary,
            queued_arc: None,
            queued_end: Vec3::default(),
            queued_movement: 0,
            queued_final: false,
            movement,
            check_body: false,
            local,
            final_leg,
            checked_crossing: false,
            barrier_blocked: false,
        });
        self.common
            .control_install(h.control, path, true, false, unit);
        true
    }

    /// A broad corridor can cover a room behind the wall it passes. When local
    /// search cannot get from the room to the chosen end of the corridor,
    /// enter the graph at a nearby hub on the soldier's side of the wall.
    /// Check its centre and walk to that exact point before following its arcs.
    fn alternate_entry(
        &mut self,
        unit: &NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        destination: Vec3,
        approach: &mut [Vec3; 4],
    ) -> Option<(Swbf2Cursor, usize)> {
        if unit.kind != kind::SOLDIER && unit.kind != kind::DROIDEKA {
            return None;
        }
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let (start, can_jet) = (unit.position, has_jetpack(unit));
        let state = self.swbf2.as_mut()?;
        let graph = state.graph.as_mut()?;
        let arc = graph.arcs.get(graph.attach_2d(start, mask, can_jet).arc?)?;
        if arc.jump() || arc.jet_jump() || arc.one_way() {
            return None;
        }
        // A short approach shares the corner step's tick allowance. Count
        // each wall ray as well as its floor samples, including any bends.
        const MAX_SAMPLES: u32 = 15;
        const REACH: f64 = MAX_SAMPLES as f64 * CORNER_SAMPLE;
        let barriers = &mut self.common.barriers;
        let clear = barriers.point_clear(start, radius, mask).0;
        let nearby = |a: Vec3, b: Vec3| {
            let distance_sq = h2(a.x, a.z, b.x, b.z);
            distance_sq > 1. && distance_sq <= REACH * REACH
        };
        let direct = graph.nearest_hub(start, mask, None, |a, mut b| {
            nearby(a, b) && barriers.point_clear(b, radius, mask).0
                && if clear {
                    !barriers.segment_blocked(a, b, radius, mask, None)
                } else {
                    !barriers.obstruct_solid_body_outside_start(a, &mut b, mask)
                }
        });
        // Between overlapping margins both sides can be blocked. Try one
        // bounded detour to the closest hub before giving up on the route.
        let hub = match direct {
            Some(hub) => hub,
            None if !clear && barriers.point_clear(start, 0., mask).0 => {
                graph.nearest_hub(start, mask, None, |a, b| {
                    nearby(a, b) && barriers.point_clear(b, radius, mask).0
                })?
            }
            None => return None,
        };
        let centre = graph.hubs[hub].pos();
        let clearance = if unit.kind == kind::DROIDEKA { 4.0 } else { 0.0 };
        let cursor = Swbf2Cursor::init_graph(
            graph, None, centre, destination, mask, can_jet, clearance, state.revision, &mut |_, _| false,
        )?;
        if cursor.current != Some(hub) || cursor.need_entry {
            return None;
        }
        // A spawn inside a planning margin can clear a panel's solid body
        // and still clip a corner with the live controller's lookahead.
        // Plan that bend now so a replan won't just pick the same line.
        let look = lookahead_radius(radius);
        let margin = if barriers.point_clear(start, look, mask).0 { look } else { 0. };
        let bends = if direct.is_none() || (!clear && margin > 0.
            && barriers.segment_blocked(start, centre, margin, mask, None)) {
            super::walk::barrier_detour(barriers, start, centre, margin, mask)?
        } else {
            super::walk::Waypoints::NONE
        };
        let mut rays = MAX_SAMPLES + 1 + 4 * bends.points().len() as u32;
        if !world.corner_room(rays) { return None; }
        approach[0] = start;
        let mut n = 1;
        for point in bends.points().iter().copied().chain(std::iter::once(centre)) {
            let prev = approach[n - 1];
            let length = v8math::hypot(point.x - prev.x, point.z - prev.z);
            let samples = v8math::ceil(length / CORNER_SAMPLE) as u32;
            if samples > MAX_SAMPLES { return None; }
            rays = rays.checked_sub(samples + 1)?;
            let next = floor_run(world, prev, point, REACH, false)?;
            if world.corner_wall(prev, next, f64::INFINITY) { return None; }
            *approach.get_mut(n)? = next;
            n += 1;
        }
        Some((cursor, n))
    }

    /// Keep a randomly sampled intermediate hub waypoint on supported floor:
    /// on narrow bridges or ledges whose hub disc overhangs a pit, fall back
    /// to the hub's authored center when the center is barrier-clear and
    /// supported near the soldier's level.
    fn clamp_hub_waypoint(
        &mut self,
        hub_idx: Option<usize>,
        from: Vec3,
        wp: Vec3,
        radius: f64,
        mask: u32,
        world: &mut dyn Swbf2GotoWorld,
    ) -> Vec3 {
        let Some(hub_pos) = hub_idx
            .and_then(|idx| self.swbf2.as_ref()?.graph.as_ref()?.hubs.get(idx))
            .map(|hub| hub.pos())
        else {
            return wp;
        };
        if h2(wp.x, wp.z, hub_pos.x, hub_pos.z) <= 0.01 {
            return wp;
        }
        let probe_y = if v8math::abs(hub_pos.y - from.y) > LANDING_Y_REPROJECT_THRESHOLD {
            from.y
        } else {
            hub_pos.y
        };
        let supported = |world: &mut dyn Swbf2GotoWorld, p: Vec3| {
            world.landing_floor(Vec3::new(p.x, probe_y, p.z)).is_some()
        };
        if !supported(world, wp)
            && self.common.barriers.point_clear(hub_pos, radius, mask).0
            && supported(world, hub_pos)
        {
            hub_pos
        } else {
            wp
        }
    }

    fn post_exit(&self, h: &Swbf2GroundGoto, unit: &NavUnit, world: &dyn Swbf2GotoWorld) -> bool {
        unit.kind == kind::SOLDIER
            && !h.combat
            && h.target.is_none()
            && self.swbf2.as_ref().unwrap().orders[h.control].is_none()
            && h2(unit.position.x, unit.position.z, h.requested.x, h.requested.z) >= GRAPH_RANGE_SQ
            && world.enhanced_post_walk(unit, h.requested)
    }

    /// Advance the graph cursor by one leg and install it into `PathExecutor`.
    /// `judged`: a drop lies beside the way (see `start_route`), so the search for the way round it is finished too.
    fn install_next_leg(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        judged: bool,
    ) -> bool {
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let from = unit.position;
        let Some((entering, was_corner, mut wp, arc, arc_flags, is_final, hub_idx)) = ({
            let Some(cursor) = h.cursor.as_mut() else {
                return false;
            };
            let entering = cursor.need_entry || cursor.finished;
            let was_corner = cursor.corner.is_some();
            if cursor.finished {
                Some((entering, was_corner, h.destination, None, 0, true, None))
            } else {
                let state = self.swbf2.as_mut().unwrap();
                let Some(graph) = state.graph.as_mut() else {
                    return false;
                };
                cursor
                    .next_leg(
                        graph,
                        &mut self.common.barriers,
                        from,
                        radius,
                        world.as_goto_world_mut().random_a(),
                    )
                    .map(|(wp, arc, arc_flags, is_final)| {
                        (entering, was_corner, wp, arc, arc_flags, is_final, cursor.current)
                    })
            }
        }) else {
            return false;
        };
        if !was_corner && !is_final && matches!(unit.kind, kind::SOLDIER | kind::DROIDEKA) {
            wp = self.clamp_hub_waypoint(hub_idx, from, wp, radius, mask, world);
            if let Some(cursor) = h.cursor.as_mut() {
                cursor.waypoint = wp;
            }
        }
        let mut pts = [Vec3::default(); 32];
        let mut flags = [0i32; 32];
        let built = {
            let state = self.swbf2.as_mut().unwrap();
            let leg = build_local_leg(
                &mut self.common.barriers,
                &mut state.barrier_search,
                from,
                wp,
                radius,
                mask,
                arc_flags,
                &mut pts,
                &mut flags,
            );
            if leg.is_none() && arc_flags == 0 && state.flag_battle && world.avoids_shut_arcs(unit)
                && arc.is_some_and(|arc| state.shuts_arc(&mut self.common.barriers, arc, mask))
            {
                h.cursor = None;
                return false;
            }
            // On a replan inside the next hub, the same blocked arc can
            // become the first leg. Give it the same queue and live checks.
            // A stationary anchor keeps the follower parked until fill_stream
            // installs the detour, without drawing another waypoint.
            if (h.guarded_post || state.legs[h.control].is_some_and(|l| l.exit == Exit::Guarded))
                && leg.is_none() && !entering && arc.is_some()
                && !state.barrier_search.finished && state.barrier_search.start == from
                && self.post_exit(h, unit, world)
            {
                if !self.install_leg_nodes(h, unit, &[from], &[0], None, 0, false, false) {
                    return false;
                }
                let active = self.swbf2.as_mut().unwrap().legs[h.control].as_mut().unwrap();
                active.exit = Exit::Waiting;
                active.queued_arc = arc;
                active.queued_end = wp;
                active.queued_movement = arc_flags;
                active.queued_final = is_final;
                return true;
            }
            let state = self.swbf2.as_mut().unwrap();
            // A hub can cover a whole room. Its first arc points across the
            // wall, and finding the door behind the soldier can take more
            // than one local search allowance. Before falling back to the
            // blocked line, finish the pending search if the tick has room.
            let search = &mut state.barrier_search;
            if leg.is_none()
                && unit.kind == kind::SOLDIER
                && arc.is_some()
                && h.cursor.as_ref().is_some_and(|c| c.steps == 1)
                && !search.finished
                && search.start == from
            {
                search.step(&mut self.common.barriers, &mut state.exit_work);
                search.collect_path(&mut pts)
            } else if leg.is_none() && judged && !search.finished
                && h2(from.x, from.z, search.start.x, search.start.z) <= (radius + 0.5) * (radius + 0.5)
            {
                // The same for the way onto the graph: from a tree house, down a ramp behind its trunk. The search may
                // have begun a short step out of a barrier's margin, which the leg then begins with.
                search.step(&mut self.common.barriers, &mut state.exit_work);
                search.collect_path(&mut pts).and_then(|n| {
                    if search.start == from { return Some(n); }
                    if n >= pts.len() { return None; }
                    pts.copy_within(..n, 1);
                    pts[0] = from;
                    Some(n + 1)
                })
            } else {
                leg
            }
        };
        let built = if built.is_none() && arc_flags == 0 {
            self.carrier_way(unit, world, from, &mut pts)
        } else {
            built
        };
        if entering && arc_flags == 0
            && built.is_none_or(|n| blocked_exit(&mut self.common.barriers, from, &pts[..n], mask))
        {
            let mut approach = [from; 4];
            if let Some((cursor, n)) = self.alternate_entry(unit, world, h.destination, &mut approach) {
                h.cursor = Some(cursor);
                return self.install_leg_nodes(h, unit, &approach[..n], &[0; 4][..n], None, 0, false, false);
            }
            // An explicit ejection through a solid panel is never a safe
            // fallback for infantry, even when no nearby hub was reachable.
            if built.is_some() && matches!(unit.kind, kind::SOLDIER | kind::DROIDEKA) {
                return false;
            }
        }
        let n = built.unwrap_or_else(|| {
            // No alternate entry. Keep the authored waypoint as the last resort.
            pts[0] = from;
            pts[1] = wp;
            flags[0] = 0;
            flags[1] = 0;
            2
        });
        self.install_leg_nodes(
            h,
            unit,
            &pts[..n],
            &flags[..n],
            arc,
            arc_flags,
            false,
            is_final,
        )
    }

    /// The way of a flag carrier round barriers that one leg's search allowance did not find: the search goes on with
    /// the carriers' own. Without it he walks at the barrier, turns back to the hub before it and tries again, for as
    /// long as he has the flag. The way has to keep to the floor.
    fn carrier_way(
        &mut self,
        unit: &NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        from: Vec3,
        pts: &mut [Vec3; 32],
    ) -> Option<usize> {
        let state = self.swbf2.as_mut().unwrap();
        let search = &mut state.barrier_search;
        let margin = traversal_radius(unit) + 0.5;
        // The search may have begun a short step out of a barrier's margin, which the leg then begins with.
        let step = h2(from.x, from.z, search.start.x, search.start.z);
        let carries = world.character(unit).is_some_and(|c| state.carriers.contains(&c));
        if search.finished || unit.kind != kind::SOLDIER || step > margin * margin || !carries {
            return None;
        }
        let mut work = Work { count: 0.0, cap: v8math::min(CARRIER_WORK_PER_TICK / 2.0, state.carrier_work.cap - state.carrier_work.count) };
        search.step(&mut self.common.barriers, &mut work);
        state.carrier_work.count += work.count;
        let mut n = search.collect_path(pts)?;
        if search.start != from {
            if n >= pts.len() { return None; }
            pts.copy_within(..n, 1);
            pts[0] = from;
            n += 1;
        }
        let start = world.carrier_floor_below(Vec3::new(from.x, from.y + LEG_SAMPLE, from.z)).unwrap_or(from);
        way_keeps_floor(start, pts[..n].iter().copied(), world, true).then_some(n)
    }

    /// Whether the leg just installed on `control` keeps to the floor from `start` ([`way_keeps_floor`]).
    fn leg_keeps_floor(&self, control: usize, start: Vec3, world: &mut dyn Swbf2GotoWorld) -> bool {
        let Some(executor) = self.common.controls[control].executor.as_ref() else { return false };
        let nodes = &self.common.store.paths[executor.path].nodes;
        way_keeps_floor(start, nodes.iter().map(|n| Vec3::new(n.x, n.y, n.z)), world, false)
    }

    fn begin_exit_check(&mut self, h: &mut Swbf2GroundGoto, unit: &NavUnit, world: &mut dyn Swbf2GotoWorld) {
        let exec = self.common.controls[h.control].executor.as_ref().unwrap();
        let tail = &self.common.store.paths[exec.path].nodes;
        let leg = self.swbf2.as_mut().unwrap().legs[h.control].as_mut().unwrap();
        // The active jump owns its gap. Start the floor check at the
        // landing, and guard steering only after the segment changes.
        let (node, at) = if leg.movement == 0 {
            (exec.index, unit.position)
        } else {
            let Some(end) = tail.iter().skip(exec.index).position(|p| p.flag & 1 != 0) else {
                self.fail_walk(h, unit);
                return;
            };
            let index = exec.index + end;
            let landing = tail[index];
            (index + 1, Vec3::new(landing.x, landing.y, landing.z))
        };
        leg.exit = Exit::Checking { node, at, landing: leg.movement != 0 };
        self.check_exit(h, unit, world);
    }

    /// Check the executor's final nodes, including rounded turns. A short
    /// tick leaves the walk parked at the head of the line, with its next
    /// sample saved. No unchecked step can reach the follower.
    fn check_exit(&mut self, h: &mut Swbf2GroundGoto, unit: &NavUnit, world: &mut dyn Swbf2GotoWorld) {
        let state = self.swbf2.as_mut().unwrap();
        let leg = state.legs[h.control].as_mut().unwrap();
        let Exit::Checking { mut node, mut at, landing } = leg.exit else { return };
        let exec = self.common.controls[h.control].executor.as_ref().unwrap();
        let path = &self.common.store.paths[exec.path].nodes;
        // A queued jump owns the gap *after* the current ground segment.
        let path = if leg.queued_movement == 0 {
            path.as_slice()
        } else {
            let Some(end) = path.iter().skip(exec.index).position(|p| p.flag & 1 != 0) else {
                self.fail_walk(h, unit);
                return;
            };
            &path[..=exec.index + end]
        };
        if !state.exits.turn(h.control, state.query_tick.unwrap_or(0)) {
            self.hold_exit(h.control, unit);
            return;
        }
        if landing {
            // A hub can name the planning level above a lower landing.
            // Project before checking the first step after the jump.
            if !world.corner_room(2 + EXIT_LIVE_RAYS) {
                self.hold_exit(h.control, unit);
                return;
            }
            let takeoff = Vec3::new(at.x, unit.position.y, at.z);
            // A reachable raised deck takes priority over the floor below
            // it. Far above jump reach the hub may just be a planning plane.
            let (first, second) = if at.y > takeoff.y && at.y <= takeoff.y + 2.5 {
                (at, takeoff)
            } else {
                (takeoff, at)
            };
            let Some(floor) = world.leg_floor_below(first).or_else(|| world.leg_floor_below(second)) else {
                self.fail_walk(h, unit);
                return;
            };
            at = floor;
        }
        while let Some(p) = path.get(node) {
            match exit_step(world, at, Vec3::new(p.x, p.y, p.z), true) {
                ExitCheck::Clear(next) => {
                    at = next;
                    if at.x == p.x && at.z == p.z {
                        node += 1;
                    }
                }
                ExitCheck::Wait => {
                    leg.exit = Exit::Checking { node, at, landing: false };
                    self.hold_exit(h.control, unit);
                    return;
                }
                ExitCheck::Blocked => {
                    self.fail_walk(h, unit);
                    return;
                }
            }
        }
        leg.exit = Exit::Guarded;
        state.exits.forget(h.control);
    }

    /// Stream one lookahead leg ahead into `PathExecutor` and smooth the corner
    /// between the previous segment and the newly appended segment.
    fn fill_stream(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        resuming: bool,
    ) {
        if h.mode != GotoMode::Route {
            return;
        }
        if self.common.controls[h.control].segments >= 2 {
            return;
        }
        let Some(exec_path) = self.common.controls[h.control]
            .executor
            .as_ref()
            .map(|e| e.path)
        else {
            return;
        };
        if self.common.store.length(exec_path) >= STREAM_NODE_SOFT_CAP {
            return;
        }
        let active = self.swbf2.as_ref().unwrap().legs[h.control];
        let waiting = active.filter(|leg| leg.exit == Exit::Waiting);
        // A checked detour remains intact until the executor consumes it.
        if active.is_some_and(|leg| matches!(leg.exit, Exit::Guarded | Exit::Checking { .. }))
            || (waiting.is_none() && h.cursor.as_ref().is_none_or(|c| c.finished))
        {
            return;
        }
        let Some(tail_node) = self.common.store.paths[exec_path].nodes.last().copied() else {
            return;
        };
        let from = Vec3::new(tail_node.x, tail_node.y, tail_node.z);
        let (radius, mask) = (traversal_radius(unit), traversal_mask(unit));
        let was_corner = h.cursor.as_ref().is_some_and(|c| c.corner.is_some());
        // The cursor (and its random waypoint) were already consumed on the
        // first attempt. Waiting must never draw the following arc instead.
        let next = if let Some(active) = waiting {
            Some((active.queued_end, active.queued_arc, active.queued_movement, active.queued_final, None))
        } else {
            let state = self.swbf2.as_mut().unwrap();
            let Some(graph) = state.graph.as_mut() else {
                return;
            };
            let cursor = h.cursor.as_mut().unwrap();
            cursor
                .next_leg(
                    graph,
                    &mut self.common.barriers,
                    from,
                    radius,
                    world.as_goto_world_mut().random_a(),
                )
                .map(|(wp, arc, arc_flags, is_final)| {
                    (wp, arc, arc_flags, is_final, cursor.current)
                })
        };
        let Some((mut wp, arc, arc_flags, is_final, hub_idx)) = next else {
            return;
        };
        let waiting = waiting.is_some();
        if !waiting && !was_corner && !is_final && matches!(unit.kind, kind::SOLDIER | kind::DROIDEKA) {
            wp = self.clamp_hub_waypoint(hub_idx, from, wp, radius, mask, world);
            if let Some(cursor) = h.cursor.as_mut() {
                cursor.waypoint = wp;
            }
        }
        let mut pts = [Vec3::default(); 32];
        let mut flags = [0i32; 32];
        let state = self.swbf2.as_mut().unwrap();
        let leg = if waiting {
            None
        } else {
            build_local_leg(
                &mut self.common.barriers, &mut state.barrier_search,
                from, wp, radius, mask, arc_flags, &mut pts, &mut flags,
            )
        };
        if leg.is_none() && !waiting && arc_flags == 0 && state.flag_battle && world.avoids_shut_arcs(unit)
            && arc.is_some_and(|arc| state.shuts_arc(&mut self.common.barriers, arc, mask))
        {
            self.replan_walk(h, unit, world);
            return;
        }
        let leg = if leg.is_none() && !waiting {
            self.carrier_way(unit, world, from, &mut pts)
        } else {
            leg
        };
        let state = self.swbf2.as_mut().unwrap();
        let continued = leg.is_none()
            && (waiting || (!state.barrier_search.finished && state.barrier_search.start == from))
            && arc.is_some()
            && active.is_some()
            && self.post_exit(h, unit, world);
        let state = self.swbf2.as_mut().unwrap();
        let mut crossing = false;
        let n = if continued {
            h.guarded_post = true;
            if !state.exits.finish(
                h.control, state.query_tick.unwrap_or(0), waiting, resuming,
                &mut state.barrier_search, &mut self.common.barriers, &mut state.exit_work,
                from, wp, radius, mask,
            ) {
                let current = state.legs[h.control].as_mut().unwrap();
                current.exit = Exit::Waiting;
                current.queued_arc = arc;
                current.queued_end = wp;
                current.queued_movement = arc_flags;
                current.queued_final = is_final;
                self.hold_exit(h.control, unit);
                return;
            }
            let search = &state.barrier_search;
            if let Some(n) = search.collect_path(&mut pts) {
                n
            } else if !is_final && arc_flags == 0 && !search.success && !search.full()
                && search.start == from && search.goal == wp
            {
                // The map can put a planning barrier across a walkable corridor.
                // With no detour, try the same hub-to-hub leg as the ordinary
                // walk. Keep the floor and wall checks before and during travel.
                crossing = true;
                pts[0] = from;
                pts[1] = wp;
                2
            } else {
                self.fail_walk(h, unit);
                return;
            }
        } else if waiting {
            self.replan_walk(h, unit, world);
            return;
        } else if let Some(n) = leg {
            n
        } else {
            pts[0] = from;
            pts[1] = wp;
            2
        };
        let path = self.common.store.make();
        for (&p, &f) in pts[..n].iter().zip(flags[..n].iter()) {
            if !self.common.store.append(
                path,
                PathNode {
                    x: p.x,
                    y: p.y,
                    z: p.z,
                    flag: f,
                },
            ) {
                self.common.store.release(path);
                if continued { self.fail_walk(h, unit); }
                return;
            }
        }
        // The executor copies the leg into its own path before giving this one back: with no room for the copy
        // the leg would arrive cut short (its end node lost), so it waits for room instead.
        if self.common.store.pools.nodes.free() < n as f64 {
            self.common.store.release(path);
            if continued { self.fail_walk(h, unit); }
            return;
        }
        self.common.control_append(h.control, path, unit);
        if let Some(leg) = self.swbf2.as_mut().unwrap().legs[h.control].as_mut() {
            leg.checked_crossing = crossing;
            leg.queued_arc = arc;
            leg.queued_end = wp;
            leg.queued_movement = arc_flags;
            leg.queued_final = is_final;
        }
        // Smooth the join corner inside the executor's upcoming nodes when neither
        // side carries jump/jet-jump flags.
        self.smooth_executor_tail(h.control, radius, mask, continued);
        if continued {
            let exec = self.common.controls[h.control].executor.as_ref().unwrap();
            let tail = &self.common.store.paths[exec.path].nodes;
            if tail.last().is_none_or(|p| p.x != wp.x || p.z != wp.z) {
                self.fail_walk(h, unit);
                return;
            }
            self.begin_exit_check(h, unit, world);
        }
    }

    /// Apply two-pass corner smoothing across the upcoming (post-current) nodes
    /// of the installed executor without altering segment boundaries or jump flags.
    fn smooth_executor_tail(&mut self, control: usize, radius: f64, mask: u32, continued: bool) {
        if mask == 0 {
            return;
        }
        let Some(exec) = self.common.controls[control].executor.as_ref() else {
            return;
        };
        let path = exec.path;
        let idx = exec.index;
        let anchor = exec.prev;
        let total = self.common.store.paths[path].nodes.len();
        let tail_len = total.saturating_sub(idx);
        if !(2..=27).contains(&tail_len) {
            return;
        }
        let mut pts = [Vec3::default(); 32];
        let mut flags = [0i32; 32];
        pts[0] = anchor;
        flags[0] = 0;
        for (k, node) in self.common.store.paths[path].nodes[idx..total]
            .iter()
            .enumerate()
        {
            pts[k + 1] = Vec3::new(node.x, node.y, node.z);
            flags[k + 1] = node.flag;
        }
        let mut n = tail_len + 1;
        let complete = smooth_path(
            &mut pts,
            &mut flags,
            &mut n,
            &mut self.common.barriers,
            radius,
            mask,
        );
        // Preserve a newly found Enhanced detour if rounding it would
        // lose a turn. The segment flags alone can survive a cut across a wall.
        if continued && !complete {
            return;
        }
        if n <= 1 || idx + (n - 1) > 32 {
            return;
        }
        let new_tail = n - 1;
        if new_tail == tail_len
            && (0..new_tail).all(|k| {
                let node = self.common.store.paths[path].nodes[idx + k];
                node.x == pts[k + 1].x && node.z == pts[k + 1].z
            })
        {
            return;
        }
        // Preserve segment boundary count on the rewritten tail.
        let before_segs = self.common.store.paths[path].nodes[idx..total]
            .iter()
            .filter(|node| node.flag & 1 != 0)
            .count();
        let after_segs = flags[1..n].iter().filter(|&&f| f & 1 != 0).count();
        if before_segs != after_segs {
            return;
        }
        let old_len = self.common.store.paths[path].nodes.len();
        // The rounded tail must fit the node pool once the old tail is given back; else the old tail stays whole.
        if new_tail as f64 > self.common.store.pools.nodes.free() + (old_len - idx) as f64 {
            return;
        }
        self.common.store.paths[path].nodes.truncate(idx);
        self.common.store.pools.nodes.used -= (old_len - idx) as f64;
        for k in 1..n {
            let _ = self.common.store.append(
                path,
                PathNode {
                    x: pts[k].x,
                    y: pts[k].y,
                    z: pts[k].z,
                    flag: flags[k],
                },
            );
        }
        if let Some(exec) = self.common.controls[control].executor.as_mut() {
            if let Some(cur) = self.common.store.paths[path].nodes.get(exec.index) {
                exec.waypoint = Vec3::new(cur.x, cur.y, cur.z);
            }
            if let Some(last) = self.common.store.paths[path].nodes.last() {
                exec.fin = Vec3::new(last.x, last.y, last.z);
            }
            if let Some(next_node) = self.common.store.paths[path].nodes.get(exec.index + 1) {
                exec.next = Vec3::new(next_node.x, next_node.y, next_node.z);
                let mut dir = Vec3::new(
                    exec.next.x - exec.waypoint.x,
                    exec.next.y - exec.waypoint.y,
                    exec.next.z - exec.waypoint.z,
                );
                if d2(exec.next, exec.waypoint) > 1e-8 {
                    normalize(&mut dir);
                    exec.direction = dir;
                }
            } else {
                // The waypoint became the last node: aim along the leg to it, as the executor's setup does.
                exec.next = exec.waypoint;
                if d2(exec.waypoint, exec.prev) > 1e-8 {
                    let mut dir = Vec3::new(
                        exec.waypoint.x - exec.prev.x,
                        exec.waypoint.y - exec.prev.y,
                        exec.waypoint.z - exec.prev.z,
                    );
                    normalize(&mut dir);
                    exec.direction = dir;
                }
            }
        }
    }

    /// At the tick's start: a walk waiting in the line asks again for its start, whether or not its owner gives it
    /// another order this tick, so it keeps its place and begins as soon as its turn comes.
    pub fn swbf2_ground_resume(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
    ) {
        if h.deferred && h.walk_waits {
            let point = h.requested;
            self.begin_walk(h, unit, world, point);
        } else if !h.deferred && !airborne(unit) && h.cursor.is_some() {
            self.resume_exit(h, unit, world, true);
        }
    }

    pub(crate) fn swbf2_ground_abandon(&mut self, h: &mut Swbf2GroundGoto) {
        h.guarded_post = false;
        h.deferred = false;
        h.last_tick_time = None;
        let nav = self.swbf2.as_mut().unwrap();
        nav.forget_walk(h.control);
        if let Some(leg) = nav.legs.get_mut(h.control) {
            *leg = None;
        }
    }

    pub(crate) fn swbf2_ground_cancel(&mut self, h: &mut Swbf2GroundGoto) {
        h.guarded_post = false;
        // A cancelled walk leaves the line of waiting walks: a later walk on this control (another soldier's, or
        // this one's next order) asks afresh, behind the walks already waiting.
        if let Some(nav) = self.swbf2.as_mut() {
            nav.forget_walk(h.control);
        }
        self.drop_order(h.control);
        h.deferred = false;
        h.target = None;
        h.cursor = None;
        h.last_tick_time = None;
        h.failed = false;
        h.arrived = false;
        self.control_stop(h.control, None);
        self.control_strand(h.control, false, None);
        let control = &mut self.common.controls[h.control];
        control.request.valid = false;
        control.jet.pending = false;
        control.jetting = false;
        if let Some(state) = self.swbf2.as_mut() {
            if let Some(leg) = state.legs.get_mut(h.control) {
                *leg = None;
            }
            state.set_jump_pending(h.control, false);
            if let Some(held) = state.held.get_mut(h.control) {
                *held = false;
            }
            if let Some(wp) = state.wall_press.get_mut(h.control) {
                wp.pressed = 0.0;
                wp.detour_left = 0.0;
                wp.rejoin = false;
            }
        }
    }

    /// A walk that waits stands: the walk it replaces stops, and so does a wall detour (its sidestep), a jump or
    /// leap it had pending and a jet its old path asked for, so a waiting soldier neither walks nor steps nor jumps
    /// nor jets until its walk begins.
    fn stand_while_waiting(&mut self, control: usize, unit: &NavUnit) {
        self.control_stop(control, Some(unit));
        let c = &mut self.common.controls[control];
        c.avoid_side = 0.0;
        c.jet = crate::ai::nav::control::JetRequest::default();
        c.jetting = false;
        if let Some(state) = self.swbf2.as_mut() {
            state.set_jump_pending(control, false);
            if let Some(wp) = state.wall_press.get_mut(control) {
                wp.pressed = 0.0;
                wp.detour_left = 0.0;
                wp.rejoin = false;
            }
        }
    }

    /// A walk waiting to begin: an order given in the air, or a walk past the tick's route starts. It goes on by
    /// itself (`swbf2_ground_tick`), so a caller waits rather than gives the walk up.
    pub(crate) fn swbf2_ground_waiting(&self, h: &Swbf2GroundGoto) -> bool {
        h.deferred
    }

    /// The age of a walk waiting in the line of waiting walks (the tick it first asked, its turn in that tick, then
    /// its helper slot), so the tick's start goes on with waiting walks oldest first (`resume_walks`); none for any
    /// other walk. An age, not a place: serving one walk does not move the others.
    pub(crate) fn swbf2_ground_place(
        &self,
        slot: usize,
        h: &Swbf2GroundGoto,
    ) -> Option<((u32, u32, usize), ProbeKind)> {
        let state = self.swbf2.as_ref()?;
        let (since, turn) = if h.deferred && h.walk_waits {
            state.waiting_age(h.control)?
        } else {
            // Decisions can be several ticks apart. Like a deferred start, a
            // pending exit needs a turn every tick or it loses its place.
            let leg = state.legs.get(h.control)?.as_ref()?;
            if !matches!(leg.exit, Exit::Waiting | Exit::Checking { .. }) {
                return None;
            }
            state.exits.age(h.control)?
        };
        Some(((since, turn, slot), ProbeKind::Plan))
    }

    fn stuck_walk(&mut self, h: &mut Swbf2GroundGoto, unit: &NavUnit) {
        self.fail_walk(h, unit);
        let control = &mut self.controls[h.control];
        control.stranded_at = unit.position;
        control.stranded_for = v8math::max(control.stranded_for, STUCK_NOW);
    }

    fn walk_arrived(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
    ) {
        h.guarded_post = false;
        let state = self.swbf2.as_mut().unwrap();
        state.legs[h.control] = None;
        if let Some((path, index)) = state.orders[h.control] {
            if let Some(next) = self.common.store.paths[path].nodes.get(index) {
                let next = Vec3::new(next.x, next.y, next.z);
                state.orders[h.control] = Some((path, index + 1));
                self.begin_walk(h, unit, world, next);
                return;
            }
            self.drop_order(h.control);
        }
        h.cursor = None;
        h.arrived = true;
    }

    fn fail_walk(&mut self, h: &mut Swbf2GroundGoto, unit: &NavUnit) {
        self.drop_order(h.control);
        h.deferred = false;
        h.failed = true;
        h.arrived = false;
        h.cursor = None;
        h.last_tick_time = None;
        self.control_stop(h.control, Some(unit));
        self.control_strand(h.control, true, Some(unit));
        self.controls[h.control].request.valid = false;
    }

    fn replan_walk(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
    ) {
        if h.mode == GotoMode::Route && h.replans < 2 {
            h.replans += 1;
            h.rerouted = true;
            self.begin_walk(h, unit, world, h.requested);
        } else {
            self.fail_walk(h, unit);
        }
    }

    fn resume_exit(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        resuming: bool,
    ) -> bool {
        let state = self.swbf2.as_ref().unwrap();
        let Some(leg) = state.legs[h.control]
            .filter(|l| matches!(l.exit, Exit::Waiting | Exit::Checking { .. }))
        else {
            return false;
        };
        if h.cursor.as_ref().unwrap().revision != state.revision || self.common.controls[h.control].executor.is_none() {
            self.begin_walk(h, unit, world, h.requested);
        } else if leg.exit == Exit::Waiting {
            self.fill_stream(h, unit, world, resuming);
        } else {
            self.check_exit(h, unit, world);
        }
        true
    }

    pub fn swbf2_ground_tick(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        dt: f64,
    ) {
        let now = world.time();
        let elapsed = match h.last_tick_time.replace(now) {
            Some(prev) if now > prev => v8math::max(now - prev, dt),
            _ => dt,
        };
        if airborne(unit) && self.controls[h.control].executor.is_some() {
            return;
        }
        if h.deferred {
            let (point, mode) = (h.requested, h.mode);
            if h.walk_waits {
                // The walk asks again with its order as it was: its replans, its progress and its path's later
                // points stand (starting the order again would clear them).
                self.begin_walk(h, unit, world, point);
            } else {
                self.start_order(h, unit, world, point, mode);
            }
            return;
        }
        if let Some(target) = h.target {
            if now - h.last_refresh >= 0.5 {
                let Some(actor) = world.resolve(target) else {
                    self.swbf2_ground_stop(h, unit, world);
                    return;
                };
                h.last_refresh = now;
                let point = if h.remembered {
                    world.remembered(actor.id).unwrap_or(actor.position)
                } else {
                    actor.position
                };
                let tolerance = v8math::max(h.follow_distance, 1.0);
                if d2(point, h.destination) > tolerance * tolerance {
                    self.begin_walk(h, unit, world, point);
                }
            }
        }
        if h.cursor.is_none() {
            return;
        }
        // A vanished floor or a wall invalidates the walk. Retrying the
        // same arc as a short first leg could bypass its clearance check.
        if self.swbf2.as_ref().unwrap().legs[h.control].is_some_and(|l| l.exit == Exit::Blocked) {
            self.fail_walk(h, unit);
            return;
        }
        if self.resume_exit(h, unit, world, false) {
            return;
        }
        let state_rev = self.swbf2.as_ref().unwrap().revision;
        let cursor_rev = h.cursor.as_ref().unwrap().revision;
        if cursor_rev != state_rev {
            if self.common.controls[h.control].executor.is_none()
                || self.swbf2.as_ref().unwrap().legs[h.control].is_none()
            {
                self.begin_walk(h, unit, world, h.requested);
                return;
            }
            // Active segment survived a dynamic toggle; re-seat the cursor for
            // upcoming legs from the active segment's end.
            let leg_end = self.swbf2.as_ref().unwrap().legs[h.control]
                .map_or(unit.position, |l| l.end);
            let mask = traversal_mask(unit);
            let can_jet = has_jetpack(unit);
            let clearance = if unit.kind == kind::DROIDEKA { 4.0 } else { 0.0 };
            let next_cursor = self
                .swbf2
                .as_mut()
                .and_then(|s| s.graph.as_mut())
                .filter(|g| !g.hubs.is_empty() && g.has_mask(mask))
                .and_then(|g| {
                    Swbf2Cursor::init_graph(
                        g,
                        None,
                        leg_end,
                        h.destination,
                        mask,
                        can_jet,
                        clearance,
                        state_rev,
                        &mut |_, _| false,
                    )
                });
            h.cursor = Some(next_cursor.unwrap_or_else(|| Swbf2Cursor::direct(h.destination, state_rev)));
        }
        let barrier_blocked = self.swbf2.as_mut().unwrap().legs[h.control]
            .as_mut()
            .is_some_and(|l| {
                let was = l.barrier_blocked;
                l.barrier_blocked = false;
                was
            });
        if barrier_blocked {
            self.replan_walk(h, unit, world);
            return;
        }
        if self.swbf2.as_ref().unwrap().held[h.control] {
            return;
        }

        // Stuck detection against the active waypoint while >= NODE_NEAR away.
        let active_wp = self.common.controls[h.control]
            .executor
            .as_ref()
            .map(|e| e.waypoint)
            .or_else(|| self.swbf2.as_ref().unwrap().legs[h.control].map(|l| l.end))
            .unwrap_or(h.destination);
        if h2(unit.position.x, unit.position.z, active_wp.x, active_wp.z) >= NODE_NEAR * NODE_NEAR {
            let droideka = unit.kind == kind::DROIDEKA;
            let stall_limit = if droideka {
                STALL_SECONDS_DROIDEKA
            } else {
                STALL_SECONDS
            };
            let no_gain_limit = if droideka {
                NO_GAIN_SECONDS_DROIDEKA
            } else {
                NO_GAIN_SECONDS
            };
            if d2(h.progress_origin, unit.position) > STALL_RADIUS * STALL_RADIUS {
                h.progress_origin = unit.position;
                h.stationary = 0.0;
                h.replans = 0;
            } else if h.mode == GotoMode::Route {
                h.stationary += elapsed;
                if h.stationary >= stall_limit {
                    self.stuck_walk(h, unit);
                    return;
                }
            } else if h.mode == GotoMode::Direct {
                h.stationary += elapsed;
                if h.stationary >= stall_limit {
                    self.fail_walk(h, unit);
                    return;
                }
            }
            if (h.mode == GotoMode::Route || h.mode == GotoMode::Direct) && h.target.is_none() {
                let to_node = d2(unit.position, active_wp);
                if d2(h.best_for, active_wp) > 0.01 {
                    h.best_for = active_wp;
                    h.best_to_goal = if h.rerouted { to_node } else { f64::INFINITY };
                }
                h.rerouted = false;
                if to_node < h.best_to_goal {
                    h.best_to_goal = to_node;
                    h.no_gain = 0.0;
                } else {
                    h.no_gain += elapsed;
                    if h.no_gain >= no_gain_limit {
                        if h.mode == GotoMode::Direct {
                            self.fail_walk(h, unit);
                        } else {
                            self.stuck_walk(h, unit);
                        }
                        return;
                    }
                }
            }
        }

        // A sidestep round a wall has ended: the walk plans its way again from where the body now stands (the route
        // start's rules, the drop check among them, apply), rather than cutting back to its old line.
        let rejoin = self.swbf2.as_mut().and_then(|s| s.wall_press.get_mut(h.control)).is_some_and(|wp| std::mem::take(&mut wp.rejoin));
        if rejoin && h.mode == GotoMode::Route {
            self.replan_walk(h, unit, world);
            return;
        }

        if self.common.controls[h.control].executor.is_some() {
            self.fill_stream(h, unit, world, false);
            return;
        }

        // Once past the verified exit, subsequent arcs use their own checks.
        h.guarded_post = false;
        // Executor finished its buffered segments: advance cursor or finish.
        let finished = h.cursor.as_ref().is_none_or(|c| c.finished);
        if finished {
            let reach = v8math::max(
                arrival_reach(unit),
                super::super::executor::near_radius(unit) + 0.25,
            );
            let within_circle = h2(
                unit.position.x,
                unit.position.z,
                h.destination.x,
                h.destination.z,
            ) <= reach * reach;
            let passed_final = self.swbf2.as_ref().unwrap().legs[h.control].is_some_and(|l| {
                l.final_leg
                    && ((l.end.x - l.start.x) * (unit.position.x - l.end.x)
                        + (l.end.z - l.start.z) * (unit.position.z - l.end.z)
                        > 0.0)
            });
            if within_circle || passed_final {
                self.walk_arrived(h, unit, world);
            } else {
                self.replan_walk(h, unit, world);
            }
            return;
        }
        if !self.install_next_leg(h, unit, world, false) {
            self.replan_walk(h, unit, world);
            return;
        }
        self.fill_stream(h, unit, world, false);
    }

    pub fn swbf2_ground_stop(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
    ) {
        h.guarded_post = false;
        // A stopped walk leaves the line of waiting walks, as a cancelled one does.
        if let Some(nav) = self.swbf2.as_mut() {
            nav.forget_walk(h.control);
        }
        self.drop_order(h.control);
        h.deferred = false;
        h.target = None;
        h.cursor = None;
        h.last_tick_time = None;
        h.failed = false;
        h.arrived = true;
        self.control_stop(h.control, Some(unit));
        self.control_strand(h.control, false, Some(unit));
    }

    pub fn swbf2_ground_arrived(&self, h: &Swbf2GroundGoto) -> bool {
        h.arrived && !h.failed
    }

    pub fn swbf2_ground_follow(
        &mut self,
        h: &mut Swbf2GroundGoto,
        unit: &mut NavUnit,
        world: &mut dyn Swbf2GotoWorld,
        target: Option<UnitRef>,
        distance: f64,
        remembered: bool,
    ) {
        let Some(actor) = target.and_then(|r| world.resolve(r)) else {
            self.swbf2_ground_stop(h, unit, world);
            return;
        };
        if h.target == target
            && h.remembered == remembered
            && !h.failed
            && !h.arrived
            && (self.controls[h.control].executor.is_some() || h.deferred)
        {
            h.follow_distance = distance;
            return;
        }
        let point = if remembered {
            world.remembered(actor.id).unwrap_or(actor.position)
        } else {
            actor.position
        };
        self.clear_order_path(h.control);
        h.mode = GotoMode::Route;
        h.combat = false;
        h.replans = 0;
        h.progress_origin = unit.position;
        h.stationary = 0.0;
        h.best_to_goal = f64::INFINITY;
        h.no_gain = 0.0;
        h.target = target;
        h.remembered = remembered;
        h.follow_distance = distance;
        h.last_refresh = world.time();
        self.begin_walk(h, unit, world, point);
    }

    pub fn swbf2_ground_hold_path(&mut self, h: &Swbf2GroundGoto, on: bool) {
        self.swbf2.as_mut().unwrap().held[h.control] = on;
        if let Some(e) = &mut self.controls[h.control].executor {
            e.hold = on;
        }
    }

    pub fn swbf2_ground_stance(
        &mut self,
        h: &mut Swbf2GroundGoto,
        _: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
        v: f64,
    ) {
        self.controls[h.control].stance = v;
    }

    pub fn swbf2_ground_jet(
        &mut self,
        h: &mut Swbf2GroundGoto,
        _: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
        v: Vec3,
    ) {
        self.controls[h.control].jet.pending = true;
        self.controls[h.control].jet.vector = v;
    }

    pub fn swbf2_ground_aim_at(
        &mut self,
        h: &mut Swbf2GroundGoto,
        _: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
        p: Vec3,
    ) {
        h.aim_point = p;
        h.aim_target = None;
    }

    pub fn swbf2_ground_aim_at_target(
        &mut self,
        h: &mut Swbf2GroundGoto,
        _: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
        r: Option<UnitRef>,
    ) {
        h.aim_target = r;
    }

    pub fn swbf2_ground_aim_along_path(
        &mut self,
        h: &mut Swbf2GroundGoto,
        _: &mut NavUnit,
        _: &mut dyn Swbf2GotoWorld,
    ) {
        h.aim_target = None;
    }
}

fn route_distance_2004(
    graph: &super::super::graph::NavGraph,
    from: Vec3,
    to: Vec3,
    mask: u32,
) -> RouteQuery {
    let table = graph.table(mask);
    if table < 0 || graph.hubs.is_empty() {
        return RouteQuery::UNREACHABLE;
    }
    let attach_hub = |p: Vec3| -> Option<usize> {
        let att = graph.attach(p, mask);
        if let Some(h) = att.hub {
            return Some(h);
        }
        let arc_idx = att.arc.or_else(|| graph.nearest_arc(p, mask))?;
        let arc = &graph.arcs[arc_idx];
        let da = h2(p.x, p.z, graph.hubs[arc.a].x, graph.hubs[arc.a].z);
        let db = h2(p.x, p.z, graph.hubs[arc.b].x, graph.hubs[arc.b].z);
        Some(if da <= db { arc.a } else { arc.b })
    };
    let (Some(s_hub), Some(d_hub)) = (attach_hub(from), attach_hub(to)) else {
        return RouteQuery::UNREACHABLE;
    };
    let approach = v8math::sqrt(h2(
        from.x,
        from.z,
        graph.hubs[s_hub].x,
        graph.hubs[s_hub].z,
    ));
    let egress = v8math::sqrt(h2(to.x, to.z, graph.hubs[d_hub].x, graph.hubs[d_hub].z));
    if s_hub == d_hub {
        return RouteQuery::found(approach + egress, 0);
    }
    let n = graph.hubs.len();
    let mut queue = [(0usize, 0.0, 0u32); 511];
    let mut seen = [[false; 2]; 255];
    let (mut read, mut end) = (0, 1);
    queue[0] = (s_hub, approach, 0);
    while read < end {
        let (hub, distance, hops) = queue[read];
        read += 1;
        let h = &graph.hubs[hub];
        let word = graph.words[h.base + table as usize * n + d_hub];
        for byte in word.to_le_bytes() {
            if byte == 0 {
                break;
            }
            let slot = usize::from(h.slots[usize::from(byte & 7)]);
            let Some(arc) = graph.arcs.get(slot) else {
                continue;
            };
            let direction = usize::from(arc.b == hub);
            if slot == 255
                || byte >> 3 == 0
                || arc.degenerate
                || arc.mask & mask == 0
                || (arc.a != hub && arc.b != hub)
                || seen[slot][direction]
            {
                continue;
            }
            seen[slot][direction] = true;
            let next = graph.other_end(slot, hub);
            let cost = distance + v8math::sqrt(d2(h.pos(), graph.hubs[next].pos()));
            if next == d_hub {
                return RouteQuery::found(cost + egress, hops + 1);
            }
            queue[end] = (next, cost, hops + 1);
            end += 1;
        }
    }
    RouteQuery::UNREACHABLE
}
