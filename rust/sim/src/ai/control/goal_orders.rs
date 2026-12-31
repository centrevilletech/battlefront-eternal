//! The operations the goal bots of the 2005 game's modes perform on this
//! controller. A 2004 battle never uses these operations.
//!
//! A goal bot carries a base order in its command queue. The goal bots steer
//! a wait, send him to a command post or give a pilot one station to repair.
//! Everything the released controller queues for a bot (a fight, a squad order,
//! boarding, recovery) keeps its place and its turn:
//!
//! - a changed base order replaces the base order where it sits;
//! - a goal attack on a designated target enters as an interrupt that
//!   returns to the base order, and waits while the queue has no room for it
//!   and its saved base order, so no accepted order is ever pushed out;
//! - an objective publication updates the pending base in the live queue.
//!
//! While the bot's own wait order runs, the goal bots alone send its route
//! destination and its look direction; the released wait agent then looks
//! around that direction as it looks around a spawn direction.

use super::controller::{goal, CommandQueue, SourceGoal, COMMAND_CAPACITY};
use super::agents::AgentKind;
use super::world::{AiWorld, Draws, EntRef, GotoMode, Policy, UKey};
use super::{classes, helpers, Core};
use super::super::nav::math::Vec3;

/// The `mode` of a base order the goal bots wrote. The released controller
/// never gives a wait or objective order this mode and never reads it.
pub const GOAL_ORDER: f64 = -12.0;
/// `ref_b` of a goal attack. The released controller never reads `ref_b` of a
/// combat order.
const GOAL_ATTACK: EntRef = EntRef { unit: UKey::MAX, generation: GOAL_ORDER };

/// A goal bot's base order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// The wait order the goal bots steer.
    Wait,
    /// The objective order for a command post.
    Objective(usize),
}

impl Base {
    fn order(self) -> SourceGoal {
        let mut order = match self {
            Base::Wait => SourceGoal::new(goal::WAIT),
            Base::Objective(post) => SourceGoal::objective(Some(post)),
        };
        order.mode = GOAL_ORDER;
        order
    }
}

/// An order the goal bots wrote as a base order.
pub fn is_goal_base(order: &SourceGoal) -> bool {
    order.mode == GOAL_ORDER && (order.kind == goal::WAIT || order.kind == goal::OBJECTIVE)
}

/// A single repair job in place of a command post. Only the goal bots set
/// ref_a on an objective order. A wreck must keep its own service reference.
pub(super) fn station_target(order: &SourceGoal) -> Option<EntRef> {
    if order.kind == goal::OBJECTIVE && order.mode == GOAL_ORDER { order.ref_a } else { None }
}

/// A goal attack on a designated target.
pub fn is_goal_attack(order: &SourceGoal) -> bool { order.kind == goal::COMBAT && order.ref_b == Some(GOAL_ATTACK) }

/// A base order: the goal bots' own, or an objective order published by the
/// released objective flow.
fn is_base(order: &SourceGoal) -> bool { is_goal_base(order) || order.kind == goal::OBJECTIVE }

/// Whether a mission goal has the bot wait in place of a post, now or once an interrupt ends.
pub(crate) fn goal_waits(orders: &CommandQueue) -> bool {
    let waits = |order: &SourceGoal| is_goal_base(order) && order.kind == goal::WAIT;
    (waits(&orders.current) && !orders.current_done) || orders.queue.iter().any(waits)
}

/// Whether a bot's orders leave him to serve a command post: no player's order runs or waits its turn, and no
/// mission goal has him wait in place of a post.
pub(crate) fn free_for_posts(orders: &CommandQueue) -> bool { !orders.under_order() && !goal_waits(orders) }

/// The post the bot's own orders last sent him to. They outlive his body, and a new post drawn for his next life does
/// not reach them.
pub(crate) fn assigned_post(orders: &CommandQueue) -> Option<usize> {
    std::iter::once(&orders.current).chain(orders.queue.iter()).find(|order| order.kind == goal::OBJECTIVE && order.post.is_some())?.post
}

/// A fight the controller started over an enemy. A step out of danger and a goal attack are none.
fn is_fight(order: &SourceGoal) -> bool {
    order.kind == goal::COMBAT && order.mode != super::controller::combat_mode::EVADE && !is_goal_attack(order)
}

/// Whether a bot can set out for his post at once: he is on his way or in a fight he may leave, and nothing else
/// (a player's order, a goal attack, a repair, a vehicle, a step out of danger) runs or waits its turn.
pub(crate) fn can_set_out(orders: &CommandQueue) -> bool {
    let free = |order: &SourceGoal| (order.kind == goal::OBJECTIVE && station_target(order).is_none()) || is_fight(order);
    (orders.current_done || orders.current.kind == goal::NONE || free(&orders.current)) && orders.queue.iter().all(free)
}

/// End the fight the bot is in, so that the objective published next runs at the next service. Every other order
/// keeps its turn.
pub(crate) fn leave_fight(orders: &mut CommandQueue) {
    orders.queue.retain(|order| !is_fight(order));
    if is_fight(&orders.current) {
        orders.current = SourceGoal::new(goal::NONE);
        orders.current_done = true;
    }
}

/// Base orders that make the controller do the same thing.
fn same_base(a: &SourceGoal, b: &SourceGoal) -> bool {
    a.kind == b.kind && if a.kind == goal::OBJECTIVE { a.post == b.post } else { is_goal_base(a) == is_goal_base(b) }
}

/// What `set_base` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Kept,
    /// A pending base order was replaced where it sat.
    Replaced,
    /// The base order runs next.
    Next,
    /// The base order runs after the pending orders.
    Queued,
    /// No room; tried again on the next pass.
    Full,
}

/// Make `base` the bot's base order without moving any other order.
pub fn set_base(queue: &mut CommandQueue, base: Base) -> Change {
    let base = base.order();
    if let Some(pending) = queue.queue.iter_mut().find(|order| is_base(order)) {
        if same_base(pending, &base) {
            return Change::Kept;
        }
        *pending = base;
        return Change::Replaced;
    }
    let running_base = is_base(&queue.current) && !queue.current_done;
    if running_base && same_base(&queue.current, &base) {
        return Change::Kept;
    }
    let idle = queue.current.kind == goal::NONE || queue.current_done || running_base;
    if idle && queue.queue.is_empty() && queue.prepend_one(base) {
        return Change::Next;
    }
    if queue.append(base) { Change::Queued } else { Change::Full }
}

/// Replace the pending base in place. The queue's spare inline slot can
/// hold the publication behind a full set of accepted interrupts.
pub(crate) fn publish_base(queue: &mut CommandQueue, post: usize) {
    let objective = SourceGoal::objective(Some(post));
    if let Some(base) = queue.queue.iter_mut().find(|order| is_base(order)) {
        *base = objective;
    } else {
        queue.queue.push(objective);
    }
    if is_base(&queue.current) || queue.current.kind == goal::NONE || queue.current_done {
        queue.latch = true;
    }
}

impl Core {
    pub(crate) fn repairing_station(&self, ci: usize) -> bool {
        let orders = &self.controllers[ci].commands;
        !orders.current_done && station_target(&orders.current).is_some()
    }

    /// Check on the wait agent's think tick, after its normal interrupts.
    /// Claim before the next pilot scans, even if both think on this tick.
    pub(super) fn try_station<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize) -> bool {
        let now = self.now(w);
        let c = &mut self.controllers[ci];
        let Some(at) = c.station_scan else { return false };
        if now < at || !is_goal_base(&c.commands.current) || c.target.is_some()
            || c.commands.latch || !c.commands.queue.is_empty() { return false; }
        c.station_scan = Some(now + classes::JOB_INTERVAL);
        let Some(unit) = c.unit else { return false };
        let body = w.unit_scalars(unit);
        // Mission rules use -1 for unlimited reinforcements.
        if w.tickets(body.team) != Some(-1.0) && self.low_tickets(w, body.team) { return false; }
        let candidates = self.classes_query(w, body.position, classes::JOB_RADIUS, classes::JOB_CAP, true, &|core, world, key| {
            let target = world.unit(key);
            target.building_alive.is_some() && classes::service_alive(&target) && classes::needs(&target, false)
                && core.relation(body.team, target.team) >= 0.0
        });
        let mut best = None;
        let mut nearest = f64::INFINITY;
        for key in candidates {
            let target = w.unit_scalars(key);
            let distance = super::vec::distance_sq(body.position, target.position);
            if distance >= nearest { continue; }
            let Some(tool) = self.service_weapon(w, ci, key, false) else { continue };
            if !w.classes_repair_weapon(unit, tool) || !w.repairable_station(unit, tool, key)
                || self.repair_reserved(w, ci, key, false) || self.futile_for(w, ci, key, false)
                || !w.station_reachable(body.position, target.position) { continue; }
            nearest = distance;
            best = Some(EntRef { unit: key, generation: target.generation });
        }
        let Some(target) = best else { return false };
        let mut order = SourceGoal::objective(None);
        order.mode = GOAL_ORDER;
        order.ref_a = Some(target);
        if !self.controllers[ci].commands.prepend_one(order) { return false; }
        // A fresh wait can follow a finished job before its reservation expires.
        self.repair.reservations.retain(|r| r.owner.unit != unit);
        self.reserve_repair(EntRef { unit, generation: body.generation }, target, false, now);
        true
    }

    pub(crate) fn goal_publications(&mut self, enabled: bool) {
        self.objective_publication = if enabled { Self::event_objective } else { Self::released_objective };
    }

    fn event_objective(&mut self, ci: usize, post: usize) {
        let c = &mut self.controllers[ci];
        publish_base(&mut c.commands, post);
        c.published = true;
    }
}

/// Attack a designated target through the released combat order, as an
/// interrupt that returns to the base order. Never pushes out a pending
/// order: with no room for the attack and its saved base order, it waits.
pub fn start_attack(queue: &mut CommandQueue, target: EntRef) -> Attack {
    let underway = |o: &SourceGoal| is_goal_attack(o) && o.ref_a == Some(target);
    if (underway(&queue.current) && !queue.current_done) || queue.queue.iter().any(underway) {
        return Attack::Underway;
    }
    if queue.latch || queue.queue.len() + 2 > COMMAND_CAPACITY {
        return Attack::Deferred;
    }
    let mut order = SourceGoal::combat(super::controller::combat_mode::TARGET, None, Some(target));
    order.ref_b = Some(GOAL_ATTACK);
    let saved = queue.current_copy();
    if queue.prepend_two(saved, order) { Attack::Started } else { Attack::Deferred }
}

/// End the goal attacks: pending ones leave the queue, a running one hands
/// over to the next queued order (the base order when nothing else waits)
/// at the next service.
pub fn cancel_attacks(queue: &mut CommandQueue) {
    cancel(queue, is_goal_attack);
}

/// Retire the active order as well as saved copies. An interrupt between
/// dismissal and the next service must not save the old order again.
pub(super) fn cancel(queue: &mut CommandQueue, matches: fn(&SourceGoal) -> bool) {
    queue.queue.retain(|o| !matches(o));
    if matches(&queue.current) {
        queue.current = SourceGoal::new(goal::NONE);
        queue.current_done = true;
        if queue.queue.is_empty() {
            queue.queue.push(Base::Wait.order());
        }
        queue.latch = true;
    }
}

/// Remove every order the goal bots wrote. True when there was one.
pub fn retire_orders(queue: &mut CommandQueue) -> bool {
    let before = queue.queue.len();
    queue.queue.retain(|order| !is_goal_base(order) && !is_goal_attack(order));
    let mut removed = queue.queue.len() != before;
    if is_goal_base(&queue.current) || is_goal_attack(&queue.current) {
        queue.current = SourceGoal::new(goal::NONE);
        queue.current_done = true;
        removed = true;
    }
    removed
}

/// What the bot is running now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Running {
    /// The goal bots' wait order, with its agent entered at this time.
    Wait { since: f64 },
    /// An objective order (the goal bots' or a published one).
    Objective,
    /// A goal attack.
    GoalAttack,
    /// A fight the released controller started.
    Fight,
    /// The movement helper is trying to free the body.
    Recovery,
    /// Another interrupt, such as a squad order or boarding.
    Other,
    /// Nothing, or a finished order.
    Idle,
}

/// The route the goal bots last sent a bot, per wait agent.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steering {
    pub dest: Option<Vec3>,
    since: Option<f64>,
    /// When the walk to `dest` was seen failed.
    failed_at: Option<f64>,
}

/// Seconds after a failed walk before the same destination is walked to again (the 2005 game's walk retry).
pub const WALK_RETRY: f64 = 2.0;

/// Whether a walk that failed to the same destination is due again now; `failed_at` remembers when it was seen.
fn walk_again(failed_at: &mut Option<f64>, failed: bool, now: f64) -> bool {
    if !failed {
        *failed_at = None;
        return false;
    }
    now - *failed_at.get_or_insert(now) >= WALK_RETRY
}

/// What `steer` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Steer {
    /// The bot is not running its wait order; nothing was sent.
    Inactive,
    Moving { arrived: bool, failed: bool },
    Stopped,
}

/// What `attack` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attack {
    Started,
    /// Already pending or running.
    Underway,
    /// No room in the queue yet.
    Deferred,
}

/// A living bot the goal bots may steer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotView {
    pub ci: usize,
    pub unit: UKey,
    pub generation: f64,
    /// Seated in a vehicle or turret: the released seat policies drive it.
    pub mounted: bool,
    /// Seated at the controls of a ground hull (a hover, a walker): the goal bots steer it as they steer
    /// a soldier, and the released seat policies fire its guns.
    pub driver: bool,
}

/// The goal bots' narrow view of the controller.
pub struct GoalCore<'a> {
    core: &'a mut Core,
}

impl<'a> GoalCore<'a> {
    pub fn new(core: &'a mut Core) -> Self { Self { core } }

    pub fn characters(&self) -> usize { self.core.character_count }
    /// A 2005 battle.
    pub fn swbf2(&self) -> bool { self.core.options.swbf2 }
    /// A 2005 battle in Enhanced mode.
    pub fn swbf2_enhanced(&self) -> bool { self.core.options.swbf2 && self.core.options.bind.enhanced }
    /// The controller's identity while it lives: goal bots that wrote orders
    /// through it retire through it, and through no other.
    pub fn identity(&self) -> usize { std::ptr::from_ref::<Core>(self.core) as usize }
    pub fn now<W: AiWorld + ?Sized>(&self, w: &W) -> f64 { self.core.now(w) }
    pub fn relation(&self, a: f64, b: f64) -> f64 { self.core.relation(a, b) }

    /// The bot bound to `character`, when it has a living body and is no
    /// player.
    pub fn bot<W: AiWorld + ?Sized>(&self, w: &W, character: usize) -> Option<BotView> {
        let ci = self.core.controller_of_character(character)?;
        let c = &self.core.controllers[ci];
        let unit = c.unit?;
        let s = w.unit_scalars(unit);
        if w.character(character).human || !s.alive || c.generation != s.generation {
            return None;
        }
        Some(BotView { ci, unit, generation: s.generation, mounted: c.policy != Policy::None || s.has_lease, driver: c.policy == Policy::Mobile })
    }

    /// The bot's current combat target.
    pub fn combat_target(&self, ci: usize) -> Option<EntRef> { self.core.controllers[ci].target }
    /// Monotonic count of serviced think ticks completed by `ci`.
    pub fn think_count(&self, ci: usize) -> u32 { self.core.controllers[ci].think_count }

    pub fn running(&self, ci: usize) -> Running {
        let c = &self.core.controllers[ci];
        let current = &c.commands.current;
        if c.commands.current_done || current.kind == goal::NONE {
            return Running::Idle;
        }
        if is_goal_attack(current) {
            return Running::GoalAttack;
        }
        if current.kind == goal::COMBAT {
            return Running::Fight;
        }
        if current.kind == goal::RECOVERY { return Running::Recovery; }
        if current.kind == goal::OBJECTIVE {
            return Running::Objective;
        }
        if is_goal_base(current) {
            if let Some(agent) = c.agent.as_ref() {
                if let AgentKind::Wait { since, .. } = agent.kind {
                    if agent.fsm.state == 2.0 && agent.goal.is_some_and(|g| is_goal_base(&g)) {
                        return Running::Wait { since };
                    }
                }
            }
            return Running::Idle;
        }
        Running::Other
    }

    pub fn set_base(&mut self, ci: usize, base: Base) -> Change { set_base(&mut self.core.controllers[ci].commands, base) }

    /// Keep a running service until it finishes or an interrupt takes over.
    /// Only an actual roaming wait may start another one.
    pub fn station_duty(&mut self, ci: usize, eligible: bool) -> bool {
        let eligible = eligible && self.core.options.bind.classes;
        let scan = &mut self.core.controllers[ci].station_scan;
        if eligible { scan.get_or_insert(0.0); } else { *scan = None; }
        eligible && self.core.repairing_station(ci)
    }

    /// Request a command-post objective for a bot that currently has none.
    pub fn request_objective<W: AiWorld + ?Sized>(
        &mut self, w: &mut W, d: &mut dyn Draws, ci: usize, exclude_previous: bool,
    ) -> Option<usize> {
        self.core.request_objective(w, d, ci, exclude_previous)
    }

    /// Request a jet or force-jump on `ci` along `vector`.
    pub fn request_jet<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, vector: Vec3) {
        self.core.request_jet(w, ci, vector);
    }

    /// Whether a jet request is already pending on `ci`.
    pub fn jet_pending(&self, ci: usize) -> bool {
        let c = &self.core.controllers[ci];
        c.jet_pending || c.nav_control.as_ref().is_some_and(|n| n.jet_pending)
    }

    /// Send the bot's wait agent toward `to` (or stop it) and point its look
    /// around `facing`, when the wait order runs.
    pub fn steer<W: AiWorld + helpers::World + ?Sized>(
        &mut self, w: &mut W, ci: usize, state: &mut Steering, to: Option<Vec3>, facing: Option<Vec3>, reroute: f64,
    ) -> Steer {
        let Running::Wait { since } = self.running(ci) else {
            return Steer::Inactive;
        };
        let fresh = state.since.is_none_or(|s| s.to_bits() != since.to_bits());
        let position = self.core.controllers[ci].unit.map(|u| AiWorld::unit_scalars(w, u).position);
        let result = match to {
            Some(point) => {
                let far = state.dest.is_none_or(|d| horizontal(d, point) > reroute);
                // A failed walk reads as arrived; the same destination is walked to again after a while.
                let failed = self.core.controllers[ci].agent.as_ref().is_some_and(|a| a.helper_arrived() && a.helper_failed());
                let again = walk_again(&mut state.failed_at, failed && !fresh && !far, self.core.now(w));
                // The game turns a stuck walk into the random walk at once, whatever the goal: while the helper
                // reports the bot stuck, the goal sends no new walk (one would clear the report before the
                // recovery could start).
                let stuck = self.core.controllers[ci].executor_status() != 0.0;
                if (fresh || far || again) && !stuck {
                    self.core.helper_goto(w, ci, point, GotoMode::Route);
                    state.dest = Some(point);
                    state.failed_at = None;
                    if let Some(AgentKind::Wait { look_point, .. }) = self.core.controllers[ci].agent.as_mut().map(|a| &mut a.kind) {
                        *look_point = point;
                    }
                }
                let agent = self.core.controllers[ci].agent.as_ref();
                Steer::Moving {
                    arrived: agent.is_some_and(|a| a.helper_arrived()),
                    failed: agent.is_some_and(|a| a.helper_failed()),
                }
            }
            None => {
                if state.dest.is_some() && !fresh {
                    self.core.helper_stop(w, ci);
                }
                state.dest = None;
                state.failed_at = None;
                Steer::Stopped
            }
        };
        state.since = Some(since);
        // The released look picks stay within 30 degrees of this direction.
        let toward = to.or(facing).zip(position).map(|(t, p)| Vec3::new(t.x - p.x, 0.0, t.z - p.z));
        if let Some(dir) = toward.filter(|d| d.x * d.x + d.z * d.z > 1e-6) {
            let c = &mut self.core.controllers[ci];
            c.home_direction = super::vec::normalize(dir);
            c.home_facing = true;
        }
        result
    }

    /// See [`start_attack`].
    pub fn attack(&mut self, ci: usize, target: EntRef) -> Attack { start_attack(&mut self.core.controllers[ci].commands, target) }

    /// Whether `ci` aims and fires on the move as the 2005 flag offense does.
    pub fn aims_on_move(&self, ci: usize) -> bool { self.core.aim_on_move.get(ci).copied().unwrap_or(false) }

    /// Let `ci`'s walk aim and fire as the 2005 flag offense does, or not.
    pub fn aim_on_move(&mut self, ci: usize, on: bool) {
        if self.core.aim_on_move.len() <= ci {
            if !on {
                return;
            }
            let n = self.core.controllers.len().max(ci + 1);
            self.core.aim_on_move.resize(n, false);
        }
        self.core.aim_on_move[ci] = on;
    }

    /// Whether `ci` keeps its course (see [`GoalCore::hold_course`]).
    pub fn holds_course(&self, ci: usize) -> bool { self.core.hold_course.get(ci).copied().unwrap_or(false) }

    /// Keep `ci` on its course, or let it fight again: while held no released
    /// fight starts on sight, shot or sound, and one running when the hold
    /// begins hands over to the order it interrupted.
    pub fn hold_course<W: AiWorld + ?Sized>(&mut self, world: &mut W, draws: &mut dyn Draws, ci: usize, on: bool) {
        if self.core.hold_course.len() <= ci {
            if !on {
                return;
            }
            let n = self.core.controllers.len().max(ci + 1);
            self.core.hold_course.resize(n, false);
        }
        self.core.hold_course[ci] = on;
        let fighting = {
            let queue = &self.core.controllers[ci].commands;
            queue.current.kind == goal::COMBAT && !is_goal_attack(&queue.current) && !queue.current_done
        };
        if on && fighting {
            self.core.exit_agent(world, draws, ci);
            self.core.controllers[ci].target = None;
            let queue = &mut self.core.controllers[ci].commands;
            queue.current = SourceGoal::new(goal::NONE);
            queue.current_done = true;
            if queue.queue.is_empty() {
                queue.queue.push(Base::Wait.order());
            }
            queue.latch = true;
        }
    }

    /// See [`cancel_attacks`].
    pub fn cancel_attack<W: AiWorld + ?Sized>(&mut self, world: &mut W, draws: &mut dyn Draws, ci: usize) {
        if is_goal_attack(&self.core.controllers[ci].commands.current) {
            self.core.exit_agent(world, draws, ci);
            self.core.controllers[ci].target = None;
        }
        cancel_attacks(&mut self.core.controllers[ci].commands);
    }

    /// Hand a bot back to the released controller: every order the goal
    /// bots wrote leaves its queue, and a bot they steered or tagged is bound
    /// afresh, as after a respawn, so no route, look or agent of theirs stays.
    pub fn retire<W: AiWorld + helpers::World + ?Sized>(&mut self, w: &mut W, d: &mut dyn Draws, character: usize, steered: bool) {
        let Some(ci) = self.core.controller_of_character(character) else { return };
        self.core.controllers[ci].station_scan = None;
        let tagged = retire_orders(&mut self.core.controllers[ci].commands);
        if !(tagged || steered) || self.core.controllers[ci].unit.is_none() {
            return;
        }
        self.core.helper_stop(w, ci);
        self.core.died(w, d, character);
        self.core.spawned(w, d, character);
    }
}

fn horizontal(a: Vec3, b: Vec3) -> f64 {
    let (x, z) = (a.x - b.x, a.z - b.z);
    v8math::sqrt(x * x + z * z)
}

#[cfg(test)]
mod walk_again_tests {
    use super::walk_again;

    #[test]
    fn a_failed_walk_to_the_same_destination_is_walked_again_after_two_seconds() {
        let mut seen = None;
        assert!(!walk_again(&mut seen, false, 10.0));
        assert!(!walk_again(&mut seen, true, 17.5), "seen failed: wait");
        assert!(!walk_again(&mut seen, true, 19.25));
        assert!(walk_again(&mut seen, true, 19.5), "two seconds on: walk again");
        assert!(!walk_again(&mut seen, false, 19.6), "walking again clears it");
        assert_eq!(seen, None);
    }
}
