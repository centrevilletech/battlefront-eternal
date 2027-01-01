//! How a 2005 soldier keeps up with the player he follows: he heads for his own place beside the leader all the
//! time, straight when the way is open and along the leader's own footsteps when it is not, by the map's routes where
//! neither works, and he runs while he is behind.

use super::{agents::{self, AgentKind}, squads, vec as v, world::{EntRef, GotoMode, UnitMotion}, AiWorld, Core, UKey};
use super::super::nav::math::Vec3;

/// The leader's last places, a new one each time he is this far from the newest.
const MARKS: usize = 64;
const MARK_STEP: f64 = 1.;
/// How far off a level he may be and still be at a footstep: the leader leaves some of them in the air.
const LEVEL: f64 = 2.5;
/// How far off a place in the open may be to walk to it straight.
const STRAIGHT: f64 = 30.;
/// How often he looks again where to go, in seconds.
const LOOK: f64 = 0.5;
/// How far he comes between two looks at the least, unless something is in his way.
const PACE: f64 = 0.3;
/// How near a footstep he turns to the next one.
const THROUGH: f64 = 0.8;
/// How near a footstep is his own way without a look. A running leader leaves them three metres apart.
const BESIDE: f64 = 4.5;
/// After how many footsteps out of his reach he takes the map's routes.
const MISSED: u8 = 3;
/// For how long, in seconds.
const ROUTE: f64 = 3.;
/// How far behind he stops looking for enemies on his way.
const FAR: f64 = 12.;
/// How near the leader is near enough where his own place cannot be had.
const NEAR: f64 = 2.5;
/// How far he must get from a spot he stuck at for it to be behind him.
const LOOSE: f64 = 2.;
/// How long the walk that works him loose may take, in seconds. Its last part leaves the map's walls for bots.
const RECOVERY: f64 = 9.;
/// How many walks have him stuck at one spot before his body is worked loose.
const STUCK: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Walk { Stand, Place, Mark(u32), Route }

#[derive(Clone, Debug, PartialEq)]
pub struct Escort {
    marks: [Vec3; MARKS],
    /// The next mark number. The newest is `made - 1`.
    made: u32,
    /// The first footstep he has not reached yet.
    next: u32,
    /// Footsteps in a row he could not get to.
    missed: u8,
    route_until: f64,
    walk: Walk,
    goal: Vec3,
    look_at: f64,
    looked_from: Vec3,
    /// Looks in a row that found him at the same spot.
    still: u8,
    stuck: u8,
    stuck_at: Vec3,
    running: bool,
}

impl Default for Escort {
    fn default() -> Self {
        Self { marks: [Vec3::default(); MARKS], made: 0, next: 0, missed: 0, route_until: 0., walk: Walk::Stand, goal: Vec3::default(), look_at: 0., looked_from: Vec3::default(), still: 0, stuck: 0, stuck_at: Vec3::default(), running: false }
    }
}

impl Escort {
    fn mark(&self, at: u32) -> Option<Vec3> {
        (at < self.made && self.made - at <= MARKS as u32).then(|| self.marks[at as usize % MARKS])
    }

    fn leave_mark(&mut self, leader: Vec3) {
        if self.mark(self.made.wrapping_sub(1)).is_none_or(|last| v::distance_sq(last, leader) >= MARK_STEP * MARK_STEP) {
            // Renumber by whole turns of the ring before the counter can overflow.
            if self.made == u32::MAX {
                let shift = (self.made / MARKS as u32 - 1) * MARKS as u32;
                self.made -= shift;
                self.next = self.next.saturating_sub(shift);
                if let Walk::Mark(number) = &mut self.walk { *number = number.saturating_sub(shift); }
            }
            self.marks[self.made as usize % MARKS] = leader;
            self.made += 1;
        }
    }

    /// The newest footstep he stands at is behind him, and with it all the older ones.
    fn pass_marks(&mut self, at: Vec3) {
        let from = self.next.max(self.made.saturating_sub(MARKS as u32));
        let reached = |spot: Vec3| agents::horizontal_distance_sq(at, spot) < THROUGH * THROUGH && v8math::abs(spot.y - at.y) < LEVEL;
        if let Some(number) = (from..self.made).rev().find(|&number| self.mark(number).is_some_and(reached)) { (self.next, self.missed) = (number + 1, 0); }
    }

    /// His walks have not got him away from one spot.
    pub(super) fn held_fast(&self) -> bool { self.stuck >= STUCK }
}

/// A follower's place, by his number in the squad: to the left and right of the leader in turn, each pair further
/// back, wider while the leader stands or walks slowly.
fn place(leader: Vec3, facing: Vec3, number: usize, speed_sq: f64) -> Vec3 {
    let wide = if speed_sq < 16. { 2.2 } else { 2. };
    let side = if number.is_multiple_of(2) { 0.75 } else { -0.75 };
    let back = (number / 2) as f64 + 0.25;
    let ahead = v::normalize(Vec3::new(facing.x, 0., facing.z));
    Vec3::new(
        leader.x + (ahead.z * side - ahead.x * back) * wide,
        leader.y,
        leader.z - (ahead.x * side + ahead.z * back) * wide,
    )
}

impl Core {
    fn escort(&mut self, ci: usize) -> &mut Escort {
        match self.controllers[ci].agent.as_mut().map(|a| &mut a.kind) {
            Some(AgentKind::Follow { escort: Some(escort), .. }) => escort,
            _ => unreachable!("only a follower keeps up"),
        }
    }

    pub(super) fn keeps_up(&self, ci: usize) -> bool {
        matches!(self.controllers[ci].agent.as_ref().map(|a| &a.kind), Some(AgentKind::Follow { escort: Some(_), .. }))
    }

    /// A 2005 soldier whose order it is to follow a player.
    pub(super) fn follows_player<W: AiWorld + ?Sized>(&self, w: &W, ci: usize) -> bool {
        if !self.options.swbf2 { return false; }
        let controller = &self.controllers[ci];
        let Some(unit) = controller.unit else { return false };
        let Some(leader) = squads::following(&controller.commands) else { return false };
        let player = w.unit(leader.unit);
        if !player.alive || player.generation != leader.generation { return false; }
        player.character.filter(|&index| index < self.character_count).is_some_and(|index| {
            let who = w.character(index);
            who.human && who.unit == Some(leader.unit) && self.relation(player.team, w.unit_scalars(unit).team) > 0.
        })
    }

    /// His order has ended or something else has come up.
    pub(super) fn stop_running<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize) {
        if let (true, Some(unit)) = (self.keeps_up(ci), self.controllers[ci].unit) { w.unit_run(unit, false); }
    }

    /// Something else has come up for a follower: he remembers the player's footsteps.
    pub(super) fn keep_trail(&mut self, ci: usize, mut agent: agents::Agent) -> agents::Agent {
        if let AgentKind::Follow { leader: Some(leader), escort, .. } = &mut agent.kind {
            let controller = &mut self.controllers[ci];
            if controller.commands.queue.iter().any(|g| g.kind == super::goal::FOLLOW && g.ref_a == Some(*leader)) {
                controller.trail = escort.take().map(|escort| (*leader, escort));
            }
        }
        agent
    }

    /// A follower starts, or goes on where he left off.
    pub(super) fn take_up_trail<W: AiWorld + ?Sized>(&mut self, w: &W, ci: usize, leader: Option<EntRef>) -> Box<Escort> {
        let now = self.now(w);
        match self.controllers[ci].trail.take() {
            Some((whose, escort)) if Some(whose) == leader && now < escort.look_at + 2. * RECOVERY => Box::new(Escort {
                made: escort.made, next: escort.next, marks: escort.marks, ..Escort::default()
            }),
            _ => Box::default(),
        }
    }

    /// The walk that works a follower loose has done enough: a few steps will do, and no walk may keep him from the
    /// player for good. Meanwhile he notes where the player goes.
    pub(super) fn back_to_player<W: AiWorld + ?Sized>(&mut self, w: &W, ci: usize, moved_sq: f64) -> bool {
        let Some(&(leader, _)) = self.controllers[ci].trail.as_ref() else { return false };
        let now = self.now(w);
        let place = self.resolve(w, Some(leader)).map(|leader| w.unit_scalars(leader).position);
        let Some((_, escort)) = &mut self.controllers[ci].trail else { return false };
        if let Some(place) = place { escort.leave_mark(place); }
        moved_sq > LOOSE * LOOSE || now > escort.look_at + RECOVERY
    }

    pub(super) fn keep_up<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, leader: UKey, unit: UKey, dt: f64) {
        let now = self.now(w);
        let at = w.unit_scalars(unit).position;
        let motion = w.unit_motion(leader);
        let stuck = self.controllers[ci].executor_status() != 0.;
        let (failed, arrived) = self.controllers[ci].agent.as_ref().map_or((false, false), |a| (a.helper_failed(), a.helper_arrived()));
        let enhanced = self.objectives.enhanced;
        let escort = self.escort(ci);
        escort.leave_mark(motion.position);
        escort.pass_marks(at);
        let walking = escort.walk != Walk::Stand;
        // He goes on to the next footstep without stopping at this one.
        let through = matches!(escort.walk, Walk::Mark(number) if number < escort.next);
        let look = now >= escort.look_at;
        if look || through || (walking && (stuck || failed || arrived)) {
            let mut held = false;
            if look {
                escort.still = if walking && v::distance_sq(at, escort.looked_from) < PACE * PACE { escort.still + 1 } else { 0 };
                // One of the map's routes may have him wait a moment.
                held = escort.still >= if escort.walk == Walk::Route { 3 } else { 1 };
                if held { escort.still = 0; }
                (escort.look_at, escort.looked_from) = (now + LOOK, at);
            }
            // Neither his footsteps nor the routes get him off this spot.
            if walking && (stuck || held && escort.walk == Walk::Route) {
                if v::distance_sq(at, escort.stuck_at) > LOOSE * LOOSE { (escort.stuck, escort.stuck_at) = (0, at); }
                escort.stuck = escort.stuck.saturating_add(1);
                // The recovery walk's turn.
                if escort.held_fast() { return; }
            }
            let goal = self.escort_place(w, ci, leader, unit, &motion);
            let halted = held || (walking && (stuck || failed));
            self.escort_walk(w, ci, unit, at, motion.position, goal, halted, arrived || through || halted, look);
        } else if walking {
            self.helper_tick(w, ci, dt);
        }
        let escort = self.escort(ci);
        let newest = escort.mark(escort.made.wrapping_sub(1)).unwrap_or(at);
        let behind = agents::horizontal_distance_sq(newest, at);
        let started = if escort.running || !enhanced { 1. } else { 4. };
        escort.running = escort.walk != Walk::Stand && behind > started * started;
        let running = escort.running;
        w.unit_run(unit, running);
        // Far behind he looks where he runs; a soldier who aims aside cannot run.
        if running && behind > FAR * FAR {
            self.set_stance(w, ci, 0.);
            self.controllers[ci].look_along_path();
        } else {
            self.aim(w, ci, 0., None);
        }
    }

    fn escort_place<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, leader: UKey, unit: UKey, motion: &UnitMotion) -> Vec3 {
        let number = self.follower_number(w, ci, leader);
        let facing = w.unit_forward(leader).unwrap_or(Vec3::new(0., 0., 1.));
        let goal = place(motion.position, facing, number, motion.velocity.map_or(0., v::length_sq));
        let (radius, mask) = self.traversal(w, unit);
        let goal = w.nav_clip_segment(motion.position, goal, radius, mask).1;
        // A place in a wall or over an edge beside him: his own spot.
        if w.nav_steps_clear(motion.position, goal) { goal } else { motion.position }
    }

    /// The next walk: straight to his place, else along the leader's footsteps, else by the map's routes.
    #[allow(clippy::too_many_arguments)]
    fn escort_walk<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, unit: UKey, at: Vec3, leader: Vec3, goal: Vec3, halted: bool, over: bool, look: bool) {
        let now = self.now(w);
        let escort = self.escort(ci);
        let (walk, moved) = (escort.walk, v::distance_sq(goal, escort.goal) > 1.);
        let last = escort.next >= escort.made;
        let room = agents::horizontal_distance_sq(goal, leader) > 1.;
        let there = |spot: Vec3, reach: f64| agents::horizontal_distance_sq(at, spot) < reach * reach && v8math::abs(spot.y - at.y) < 1.5;
        // With no room beside the leader he stops short of him.
        let close = there(leader, NEAR) && if room { last && walk != Walk::Place } else { last || walk == Walk::Place };
        if there(goal, 1.) && room || close {
            escort.stuck = 0;
            escort.walk = Walk::Stand;
            if walk != Walk::Stand { self.helper_stop(w, ci); }
            return;
        }
        match walk {
            // Out of his reach: the one after it.
            Walk::Mark(number) if halted => {
                (escort.next, escort.missed) = (escort.next.max(number + 1), escort.missed + 1);
                if escort.missed >= MISSED { (escort.missed, escort.route_until) = (0, now + ROUTE); }
            }
            Walk::Route if halted => escort.route_until = 0.,
            _ => {}
        }
        let routed = now < escort.route_until;
        let lost = halted && walk == Walk::Route;
        if !halted && (look || walk != Walk::Place) && self.escort_open(w, unit, at, goal) {
            if walk != Walk::Place || moved || over { self.escort_to(w, ci, Walk::Place, goal, GotoMode::Direct); }
            return;
        }
        if !routed {
            if let Some(number) = self.escort_mark(w, ci, unit, at, look, lost) {
                if walk != Walk::Mark(number) || over {
                    let spot = self.escort(ci).mark(number).unwrap_or(goal);
                    self.escort_to(w, ci, Walk::Mark(number), spot, GotoMode::Unclipped);
                }
                return;
            }
        }
        // A route is walked for a while: a new one every few steps of the leader would get him nowhere.
        let turned = v::distance_sq(goal, self.escort(ci).goal) > v8math::max(9., agents::horizontal_distance_sq(at, goal) / 16.);
        if over || walk != Walk::Route || turned { self.escort_to(w, ci, Walk::Route, goal, GotoMode::Route); }
    }

    /// Whether he can walk straight there, past the map's walls for bots too.
    fn escort_open<W: AiWorld + ?Sized>(&mut self, w: &mut W, unit: UKey, at: Vec3, to: Vec3) -> bool {
        let (radius, mask) = self.traversal(w, unit);
        v::distance_sq(at, to) < STRAIGHT * STRAIGHT && !w.nav_clip_segment(at, to, radius, mask).0 && w.nav_steps_clear(at, to)
    }

    /// The footstep to walk to from `at`, never one behind him: the newest of a few he can walk straight to, else the
    /// next one, else one right beside him, or any near one where the map's routes have failed too.
    fn escort_mark<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, unit: UKey, at: Vec3, look: bool, lost: bool) -> Option<u32> {
        let escort = self.escort(ci);
        let (made, next) = (escort.made, escort.next.max(escort.made.saturating_sub(MARKS as u32)));
        let on = match escort.walk { Walk::Mark(number) => number.max(next), _ => next };
        if look {
            for back in [1, 2, 4, 7, 11, 16, 23, 31, 45, 63] {
                let Some(number) = made.checked_sub(back).filter(|number| *number > on) else { break };
                let Some(spot) = self.escort(ci).mark(number) else { break };
                if self.escort_open(w, unit, at, spot) { return Some(number); }
            }
        }
        let escort = self.escort(ci);
        // The one he is on his way to is still ahead.
        if let Walk::Mark(number) = escort.walk { if number >= next { return Some(number); } }
        let off = |number: u32| escort.mark(number).filter(|spot| v8math::abs(spot.y - at.y) < LEVEL).map(|spot| agents::horizontal_distance_sq(spot, at));
        let nearest = (next..made).filter_map(|number| off(number).map(|off| (off, number))).min_by(|a, b| a.0.total_cmp(&b.0));
        let (off, number) = nearest?;
        if off < BESIDE * BESIDE { return Some(number); }
        // Further off, only over ground he can see to be whole.
        let spot = self.escort(ci).mark(number)?;
        ((lost || look) && off < STRAIGHT * STRAIGHT && w.nav_steps_clear(at, spot)).then_some(number)
    }

    fn escort_to<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, walk: Walk, goal: Vec3, mode: GotoMode) {
        let escort = self.escort(ci);
        (escort.walk, escort.goal) = (walk, goal);
        self.helper_goto(w, ci, goal, mode);
    }

    /// His number among the soldiers who follow `leader`, in the order the battle holds them.
    fn follower_number<W: AiWorld + ?Sized>(&self, w: &W, ci: usize, leader: UKey) -> usize {
        self.live.iter().take_while(|&&other| other != ci)
            .filter(|&&other| squads::following(&self.controllers[other].commands).and_then(|r| self.resolve(w, Some(r))) == Some(leader))
            .count()
    }
}

#[test]
fn a_full_trail_keeps_the_current_footstep_when_its_numbers_start_over() {
    let mut trail = Escort { made: u32::MAX - MARKS as u32, ..Escort::default() };
    for i in 1..=MARKS { trail.leave_mark(Vec3::new(i as f64, 0., 0.)); }
    trail.next = trail.made - 3;
    trail.walk = Walk::Mark(trail.next);
    let before = trail.mark(trail.next);
    trail.leave_mark(Vec3::new(100., 0., 0.));
    assert_eq!(trail.walk, Walk::Mark(trail.next));
    assert_eq!(trail.mark(trail.next), before);
    assert_eq!(trail.mark(trail.made - 1), Some(Vec3::new(100., 0., 0.)));
    assert_eq!(trail.mark(trail.made - MARKS as u32 - 1), None);
    assert_eq!(place(Vec3::default(), Vec3::default(), 0, 0.), Vec3::default());
}
