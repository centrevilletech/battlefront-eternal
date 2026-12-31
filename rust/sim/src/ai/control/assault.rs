//! Enhanced attacks on a command post, in both games: what soldiers on their way to it met, who goes round by
//! another way, and when those left with one way gather and push in together.
//!
//! An attack knows what its own soldiers know: where one of them stopped to fight an enemy he sees, and where one
//! fell. Nothing here reads an enemy nobody sees. The ways come from the map's planning graph ([`lanes`]).

use super::super::nav::lanes::{Lane, Step, STEPS};
use super::super::nav::math::Vec3;
use super::controller::{role, role_of};
use super::world::{AiWorld, Draws, PostSnap, UKey};
use super::{goal_orders, goals, patrol, vec as v, Core};
use crate::ai::owned::scratch::Inline;

/// How long (seconds) a report of an enemy on the way counts, and how long a way that failed does.
const FRESH: f64 = 20.0;
const FAILED: f64 = 45.0;
/// A soldier who fought on the spot this long is held up.
const HELD: f64 = 2.0;
/// How far from a post (metres) its approaches reach, and how far off a soldier sees them held.
const APPROACH: f64 = 60.0;
const SIGHT: f64 = 130.0;
/// The soldiers an attack needs in a post nobody is seen to defend.
const ENOUGH: f64 = 4.0;
/// How much farther (metres) a way round may be than the held one: this much for the wait and the push the held one
/// costs, which is what a soldier walks while the others gather, and more for each soldier held up and each one fallen
/// there, up to the most.
const ROUND: f64 = 70.0;
const HELD_WORTH: f64 = 20.0;
const LOST_WORTH: f64 = 40.0;
const MOST_WORTH: f64 = 120.0;
/// The longest walk of a flank (metres). On a longer one the enemy has moved on before he is there.
const FAR: f64 = 220.0;
/// Two floors of a map (metres of height).
const FLOOR: f64 = 6.0;
/// How far before the held place soldiers gather, for how long, and how long they then push on.
const RALLY: f64 = 25.0;
const GATHERING: f64 = 14.0;
/// From how far (metres) a soldier can be at the rally in that time.
const IN_TIME: f64 = 80.0;
const PUSHING: f64 = 22.0;
/// How long a post that threw back two pushes is less wanted.
const SHUNNED: f64 = 30.0;
/// How long the soldiers who took a defended post cover it, and how many of them.
const COVERED: f64 = 25.0;
/// The most attacks and marches at once. Beyond them soldiers attack as they would without.
const ATTACKS: usize = 32;
const MARCHES: usize = 48;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sight {
    /// An enemy is seen on the way.
    #[default]
    Seen,
    /// The soldier stopped to fight him.
    Held,
    /// The soldier fell.
    Lost,
    /// The way could not be walked.
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Report {
    sight: Sight,
    who: usize,
    since: f64,
    at: f64,
    place: Vec3,
}

/// One side's attack on one post.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Attack {
    side: f64,
    post: usize,
    reports: Inline<Report, 16>,
    /// When one of the side's soldiers was last near the post, so that the side knows what is there.
    looked_at: f64,
    /// When an enemy was last seen at the post or on the way to it.
    enemy_at: f64,
    /// No new plan before this.
    next_at: f64,
    /// Soldiers sent round in the running flank.
    sent: usize,
    /// A push runs, and how many were thrown back in a row.
    pushing: bool,
    thrown_back: u8,
    shunned_until: f64,
    covered_until: f64,
}

/// What a soldier on a march of his own does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Task {
    /// Goes round by another way.
    Flank,
    /// Waits short of the held place until enough are there.
    Gather,
    /// Goes in with the others.
    Push,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct March {
    pub(crate) character: usize,
    pub(crate) post: usize,
    side: f64,
    pub(crate) task: Task,
    steps: Inline<Step, STEPS>,
    next: usize,
    until: f64,
    /// Reached the rally.
    there: bool,
    /// How near the next step he came, and when.
    nearest: f64,
    nearer_at: f64,
    tries: u8,
}

/// How often each decision was taken, for the tests and the battle trace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub flanks: u32,
    pub flankers: u32,
    /// Flankers who reached the post they went round to.
    pub flankers_in: u32,
    pub gathers: u32,
    pub pushes: u32,
    pub pushes_in: u32,
    pub failed_ways: u32,
    pub covers: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attacks {
    attacks: Vec<Attack>,
    pub(crate) marches: Vec<March>,
    pub tally: Tally,
}

impl Attacks {
    pub(super) fn reserve(&mut self, posts: usize) {
        self.attacks.reserve(posts.saturating_mul(2).min(ATTACKS));
        self.marches.reserve(MARCHES);
    }
    fn find(&self, side: f64, post: usize) -> Option<usize> {
        self.attacks.iter().position(|a| a.side == side && a.post == post)
    }
    /// The side's attack on the post, begun now if there is room for one.
    fn open(&mut self, side: f64, post: usize) -> Option<usize> {
        if let Some(at) = self.find(side, post) {
            return Some(at);
        }
        if self.attacks.len() == self.attacks.capacity() {
            return None;
        }
        self.attacks.push(Attack {
            side, post, reports: Inline::default(), looked_at: f64::NEG_INFINITY, enemy_at: f64::NEG_INFINITY, next_at: 0.0, sent: 0,
            pushing: false, thrown_back: 0, shunned_until: 0.0, covered_until: 0.0,
        });
        Some(self.attacks.len() - 1)
    }
    /// Drop what the attacks know, but not their storage.
    #[cfg(test)]
    pub(crate) fn forget(&mut self) {
        self.attacks.clear();
        self.marches.clear();
    }
    #[cfg(test)]
    pub(crate) fn lost_at(&self, side: f64, post: usize) -> usize {
        self.find(side, post).map_or(0, |at| self.attacks[at].lost().count())
    }
    /// How many pushes in a row the post threw back, and whether it is less wanted for it.
    #[cfg(test)]
    pub(crate) fn thrown_back_at(&self, side: f64, post: usize) -> (u8, bool) {
        self.find(side, post).map_or((0, false), |at| (self.attacks[at].thrown_back, self.attacks[at].shunned_until > 0.0))
    }
    fn march_of(&self, character: usize) -> Option<usize> {
        self.marches.iter().position(|m| m.character == character)
    }
    fn on_march(&self, side: f64, post: usize) -> impl Iterator<Item = &March> {
        self.marches.iter().filter(move |m| m.side == side && m.post == post)
    }
}

impl Attack {
    fn report(&mut self, report: Report) {
        let mut report = report;
        if report.sight != Sight::Lost {
            if let Some(old) = self.reports.iter_mut().find(|r| r.who == report.who && r.sight != Sight::Lost && r.sight != Sight::Failed) {
                // A fight that went on since the last look is one fight.
                if old.sight == Sight::Held && report.sight == Sight::Held && report.at - old.at < 2.5 {
                    report.since = old.since;
                }
                *old = report;
                return;
            }
        }
        if self.reports.len() == 16 {
            self.reports.remove(0);
        }
        self.reports.push(report);
    }
    fn held(&self) -> impl Iterator<Item = &Report> {
        self.reports.iter().filter(|r| r.sight == Sight::Held && r.at - r.since >= HELD)
    }
    fn lost(&self) -> impl Iterator<Item = &Report> {
        self.reports.iter().filter(|r| r.sight == Sight::Lost)
    }
    /// Whether the way is held: two soldiers met an enemy there, and he stopped or killed one of them.
    fn pressed(&self) -> bool {
        let stopped = self.held().count() + self.lost().count();
        let seen = self.reports.iter().filter(|r| r.sight == Sight::Seen).count();
        stopped >= 1 && stopped + seen >= 2
    }
    /// How much farther a soldier walks rather than go where the others were stopped.
    fn worth(&self) -> f64 {
        v8math::min(ROUND + self.held().count() as f64 * HELD_WORTH + self.lost().count() as f64 * LOST_WORTH, MOST_WORTH)
    }
}

/// How many of `force` attackers outside go round when `round` of them can: a third, two to four. None when that
/// leaves no group, or nobody in front.
fn group(force: usize, round: usize) -> Option<usize> {
    (force >= 3 && round >= 2).then(|| (force / 3).clamp(2, 4).min(round))
}

/// After two failed pushes keep the nearest four on the attack. Of the rest only the farthest
/// soldier outside the approach and out of combat may be sent elsewhere. The force is nearest first.
fn spare_attacker(force: &[(f64, usize)], fights: impl Fn(usize) -> bool) -> Option<usize> {
    force.iter().skip(ENOUGH as usize).rev()
        .find(|&&(away, character)| away > APPROACH && !fights(character))
        .map(|&(_, character)| character)
}

fn flat(a: Vec3, b: Vec3) -> f64 {
    v8math::hypot(a.x - b.x, a.z - b.z)
}

impl Core {
    /// How near an enemy must be for a soldier on a march to stop for him.
    fn stops_within(&self, task: Task) -> f64 {
        match (task, self.options.swbf2) {
            (Task::Flank, _) | (Task::Gather, false) => 15.0,
            (Task::Gather, true) => 25.0,
            (Task::Push, false) => 10.0,
            (Task::Push, true) => 12.0,
        }
    }

    /// Whether soldiers take the post by standing in it. A target to destroy and a craft that spawns troops are
    /// attacked too, but nobody gets into them.
    fn can_be_entered(&self, snap: &PostSnap) -> bool {
        snap.active && snap.region.is_some() && patrol::has_capture_region_pop(snap, self.options.bind.population)
    }

    /// The post's side of the capture rule for a bot sent to it who can take it, his body and where he stands.
    fn attacker<W: AiWorld + ?Sized>(&self, w: &W, character: usize, post: usize, side: f64) -> Option<(UKey, Vec3)> {
        let c = w.character(character);
        if c.human || w.capture_team(c.team) != side || !self.enhanced_serves(w, character, post) {
            return None;
        }
        let unit = c.unit?;
        let body = w.unit_scalars(unit);
        (body.alive && (body.kind == 0.0 || body.kind == 3.0)).then_some((unit, body.position))
    }

    fn fights(&self, character: usize) -> bool {
        self.controller_of_character(character).is_some_and(|ci| self.controllers[ci].fsm.state == 2.0)
    }

    /// Whether the enemy a soldier fights is so near that he would stop for him on that march as well.
    fn is_pinned<W: AiWorld + ?Sized>(&self, w: &mut W, character: usize, position: Vec3, task: Task) -> bool {
        self.controller_of_character(character).filter(|_| self.fights(character))
            .and_then(|ci| self.combat_retained(w, ci, |w| w.combat_memory_point(ci)))
            .is_some_and(|enemy| flat(position, enemy) < self.stops_within(task))
    }

    fn can_set_out(&self, character: usize) -> bool {
        self.controller_of_character(character).is_some_and(|ci| goal_orders::can_set_out(&self.controllers[ci].commands))
    }

    /// Whether the soldier is on a march with a step still ahead of him.
    pub(super) fn marching(&self, ci: usize) -> bool {
        !self.objectives.attacks.marches.is_empty() && self.march_step(ci).is_some()
    }

    fn march_step(&self, ci: usize) -> Option<(usize, Step)> {
        let post = self.objective(ci)?.post?;
        let at = self.objectives.attacks.march_of(self.controllers[ci].character)?;
        let march = &self.objectives.attacks.marches[at];
        (march.post == post).then(|| march.steps.get(march.next).map(|step| (at, *step))).flatten()
    }

    /// Whether the bot is on a march to the post.
    pub(super) fn marches_for(&self, character: usize, post: usize) -> bool {
        self.objectives.attacks.marches.iter().any(|m| m.character == character && m.post == post)
    }

    /// Where a soldier who sets out for his post goes first, when he is on a march. Marks him as one who does not
    /// stop for every enemy he sees.
    pub(super) fn march_from<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize) -> bool {
        if self.objectives.attacks.marches.is_empty() {
            return false;
        }
        let character = self.controllers[ci].character;
        let Some(march) = self.objectives.attacks.march_of(character) else { return false };
        let (post, task) = (self.objectives.attacks.marches[march].post, self.objectives.attacks.marches[march].task);
        if self.objective(ci).and_then(|o| o.post) != Some(post) {
            return false;
        }
        // At the rally he returns fire like any other soldier.
        let stops = if self.objectives.attacks.marches[march].there { 0.0 } else { self.stops_within(task) };
        let now = self.now(w);
        let start = self.agent_unit(ci).map(|u| w.unit_scalars(u).position);
        let center = patrol::cp_center(&w.post(post), self.options.bind.population);
        if let Some(o) = self.objective_mut(ci) {
            o.stops_within = stops;
        }
        let Some((_, step)) = self.march_step(ci) else { return false };
        if let Some(o) = self.objective_mut(ci) {
            o.start_position = start.unwrap_or(o.start_position);
            o.center = center;
            o.support = false;
            o.offset = v::sub(step.at, center);
            o.entry_time = now;
        }
        let march = &mut self.objectives.attacks.marches[march];
        march.nearest = f64::INFINITY;
        march.nearer_at = now;
        // The step has the height its floor has in the planning graph. A 2004 walk is told the soldier's own, or it
        // takes the step for one on another floor and goes there by the route tables.
        let to = start.map_or(step.at, |at| {
            let rise = step.at.y - w.nav_floor(at);
            if self.options.swbf2 || v8math::abs(rise) >= FLOOR + 2.0 { step.at } else { Vec3::new(step.at.x, at.y + rise, step.at.z) }
        });
        self.helper_goto(w, ci, to, super::world::GotoMode::Route);
        true
    }

    /// The approach of a soldier on a march: from step to step, then on to the post.
    pub(super) fn march_on<W: AiWorld + ?Sized>(&mut self, w: &mut W, d: &mut dyn Draws, ci: usize) {
        let (Some((at, step)), Some(unit)) = (self.march_step(ci), self.agent_unit(ci)) else { return };
        let now = self.now(w);
        let position = w.unit_scalars(unit).position;
        let post = self.objectives.attacks.marches[at].post;
        let (arrived, failed) = self.controllers[ci].agent.as_ref().map_or((false, false), |a| (a.helper_arrived(), a.helper_failed()));
        let gap = flat(position, step.at);
        // A walk ends short of a step that stands in a barrier.
        let reached = gap <= if arrived && !failed { step.reach + 4.0 } else { step.reach }
            && (self.options.swbf2 || v8math::abs(position.y - step.at.y) < FLOOR || v8math::abs(w.nav_floor(position) - step.at.y) < FLOOR);
        let march = &mut self.objectives.attacks.marches[at];
        if goals::post_contains(&w.post(post), position) {
            march.next = march.steps.len();
            self.approach(w, d, ci);
            return;
        }
        if reached {
            if march.task != Task::Gather {
                march.next += 1;
                march.tries = 0;
                self.approach(w, d, ci);
                return;
            }
            if !march.there {
                march.there = true;
                self.helper_stop(w, ci);
                if let Some(o) = self.objective_mut(ci) {
                    o.stops_within = 0.0;
                }
            }
        }
        if self.objectives.attacks.marches[at].there {
            // Cover the approach until the others are here.
            let look = goals::objective_center(&w.post(post));
            self.aim(w, ci, 0.0, Some(Vec3::new(look.x, position.y + 1.5, look.z)));
            return;
        }
        let march = &mut self.objectives.attacks.marches[at];
        if gap < march.nearest - 1.0 {
            (march.nearest, march.nearer_at) = (gap, now);
        }
        if arrived || now - march.nearer_at > 8.0 {
            march.tries += 1;
            if march.tries > 2 {
                self.march_failed(at, step.at, now);
                if let Some(o) = self.objective_mut(ci) {
                    o.stops_within = 0.0;
                }
            }
            self.approach(w, d, ci);
            return;
        }
        self.aim(w, ci, 0.0, None);
    }

    /// The way cannot be walked: nobody is sent by it for a while.
    fn march_failed(&mut self, at: usize, place: Vec3, now: f64) {
        let attacks = &mut self.objectives.attacks;
        let march = attacks.marches.swap_remove(at);
        attacks.tally.failed_ways += 1;
        if let Some(attack) = attacks.find(march.side, march.post) {
            attacks.attacks[attack].report(Report { sight: Sight::Failed, who: march.character, since: now, at: now, place });
        }
    }

    /// Ends a march. One who still had steps ahead sets out for the post anew.
    fn march_ends<W: AiWorld + ?Sized>(&mut self, w: &mut W, at: usize) {
        let march = self.objectives.attacks.marches.swap_remove(at);
        let Some(ci) = self.controller_of_character(march.character) else { return };
        if let Some(o) = self.objective_mut(ci) {
            o.stops_within = 0.0;
        }
        let c = w.character(march.character);
        if march.next < march.steps.len() && !self.fights(march.character) && c.unit.is_some() && c.objective == Some(march.post) && self.free_for_posts(march.character) {
            self.objectives_publish(w, march.character, Some(march.post));
        }
    }

    /// A bot leaves the body he had: he fell, boarded a vehicle or left the battle. His march ends in any case.
    pub(super) fn attack_leaves<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize) {
        if !self.objectives.enhanced {
            return;
        }
        let character = self.controllers[ci].character;
        if let Some(at) = self.objectives.attacks.march_of(character) {
            self.objectives.attacks.marches.swap_remove(at);
        }
        let Some(unit) = self.controllers[ci].unit else { return };
        let body = w.unit_scalars(unit);
        if !body.alive && body.generation == self.controllers[ci].generation {
            self.attack_loses(w, ci, body.kind, body.position);
        }
    }

    /// A soldier fell, on his way to the post his own orders name: the battle has drawn the post of his next life by
    /// now, and the character already names that one.
    fn attack_loses<W: AiWorld + ?Sized>(&mut self, w: &mut W, ci: usize, kind: f64, position: Vec3) {
        let character = self.controllers[ci].character;
        let team = w.character(character).team;
        let side = w.capture_team(team);
        let Some(post) = goal_orders::assigned_post(&self.controllers[ci].commands) else { return };
        let snap = w.post(post);
        if side == 0.0 || (kind != 0.0 && kind != 3.0) || !self.can_be_entered(&snap) || self.relation(team, goals::owner_of(&snap)) > 0.0
            || !self.free_for_posts(character) || flat(position, goals::objective_center(&snap)) > SIGHT {
            return;
        }
        let now = self.now(w);
        let Some(at) = self.objectives.attacks.open(side, post) else { return };
        let attack = &mut self.objectives.attacks.attacks[at];
        attack.enemy_at = now;
        if !goals::post_contains(&snap, position) {
            attack.report(Report { sight: Sight::Lost, who: character, since: now, at: now, place: position });
        }
    }

    /// Once a second: what the soldiers on their way see, and what each attack does about it.
    pub(super) fn attacks_tick<W: AiWorld + ?Sized>(&mut self, w: &mut W, d: &mut dyn Draws, now: f64) {
        for character in 0..self.character_count {
            self.attack_sees(w, character, now);
        }
        let mut at = 0;
        while at < self.objectives.attacks.marches.len() {
            let march = self.objectives.attacks.marches[at];
            let there = self.attacker(w, march.character, march.post, march.side);
            let inside = there.is_some_and(|(_, position)| goals::post_contains(&w.post(march.post), position));
            if inside {
                let tally = &mut self.objectives.attacks.tally;
                match march.task {
                    Task::Flank => tally.flankers_in += 1,
                    Task::Push => tally.pushes_in += 1,
                    Task::Gather => {}
                }
                if let Some(attack) = self.objectives.attacks.find(march.side, march.post) {
                    self.objectives.attacks.attacks[attack].thrown_back = 0;
                }
            }
            // A gathering ends together (see `attack_gathers`).
            let late = now >= march.until + if march.task == Task::Gather { 5.0 } else { 0.0 };
            if there.is_none() || inside || late {
                self.march_ends(w, at);
            } else {
                // A fight he stopped for has drawn him away from his enemy, or lost sight of him: on he goes.
                if let Some((_, position)) = there.filter(|_| march.task != Task::Gather && self.fights(march.character)) {
                    if self.can_set_out(march.character) && !self.is_pinned(w, march.character, position, march.task) {
                        self.sets_out(w, march.character, march.post);
                    }
                }
                at += 1;
            }
        }
        let mut at = 0;
        while at < self.objectives.attacks.attacks.len() {
            let attack = &mut self.objectives.attacks.attacks[at];
            attack.reports.retain(|r| now - r.at < if r.sight == Sight::Failed { FAILED } else { FRESH });
            let (side, post) = (attack.side, attack.post);
            let idle = attack.reports.is_empty() && now >= attack.shunned_until && now >= attack.covered_until
                && now - attack.enemy_at > FRESH && now - attack.looked_at > FRESH;
            let running = self.objectives.attacks.on_march(side, post).next().is_some();
            if idle && !running {
                self.objectives.attacks.attacks.swap_remove(at);
                continue;
            }
            let snap = w.post(post);
            if self.can_be_entered(&snap) && w.capture_team(goals::owner_of(&snap)) != side {
                self.attack_plans(w, d, at, &snap, now);
            }
            at += 1;
        }
    }

    /// What one bot on his way to a post adds to the attack: an enemy he sees, and whether he stopped for him.
    fn attack_sees<W: AiWorld + ?Sized>(&mut self, w: &mut W, character: usize, now: f64) {
        let Some(ci) = self.controller_of_character(character) else { return };
        let c = w.character(character);
        let (team, side) = (c.team, w.capture_team(c.team));
        let (Some(unit), Some(post)) = (self.controllers[ci].unit, c.objective) else { return };
        if side == 0.0 || !self.options.bind.combat || self.controllers[ci].agent.is_none() || !self.free_for_posts(character) {
            return;
        }
        let body = w.unit_scalars(unit);
        let snap = w.post(post);
        if !body.alive || (body.kind != 0.0 && body.kind != 3.0) || !self.can_be_entered(&snap) || self.relation(team, goals::owner_of(&snap)) > 0.0 {
            return;
        }
        let center = goals::objective_center(&snap);
        let away = flat(body.position, center);
        if away > SIGHT {
            return;
        }
        if away <= APPROACH {
            if let Some(at) = self.objectives.attacks.open(side, post) {
                self.objectives.attacks.attacks[at].looked_at = now;
            }
        }
        if self.combat_retained(w, ci, |w| w.combat_current_target(ci)).is_none() {
            return;
        }
        let Some(enemy) = self.combat_retained(w, ci, |w| w.combat_memory_point(ci)) else { return };
        let gap = flat(body.position, enemy);
        let ahead = (enemy.x - body.position.x) * (center.x - body.position.x) + (enemy.z - body.position.z) * (center.z - body.position.z);
        if ahead < 0.0 && gap > 15.0 {
            return;
        }
        // The held place lies in front of the enemy, on the way to him, and never in the post itself.
        let before = |metres: f64| {
            let share = if gap > 0.0 { v8math::min(metres, gap) / gap } else { 1.0 };
            v::add(enemy, v::scale(v::sub(body.position, enemy), share))
        };
        let near = v8math::min(15.0, gap * 0.5);
        // With the post between them the enemy holds no part of his way: he only has to walk in.
        let across = goals::post_contains(&snap, before(near)) && !goals::post_contains(&snap, enemy);
        let place = [near, 15.0, 25.0].into_iter().map(before).find(|p| !goals::post_contains(&snap, *p)).unwrap_or(body.position);
        if flat(place, center) > APPROACH {
            return;
        }
        let Some(at) = self.objectives.attacks.open(side, post) else { return };
        let attack = &mut self.objectives.attacks.attacks[at];
        attack.enemy_at = now;
        if across || goals::post_contains(&snap, body.position) {
            return;
        }
        let sight = if self.controllers[ci].fsm.state == 2.0 { Sight::Held } else { Sight::Seen };
        attack.report(Report { sight, who: character, since: now, at: now, place });
    }

    fn attack_plans<W: AiWorld + ?Sized>(&mut self, w: &mut W, d: &mut dyn Draws, at: usize, snap: &PostSnap, now: f64) {
        let attack = self.objectives.attacks.attacks[at];
        let (side, post) = (attack.side, attack.post);
        let mut running = [0usize; 3];
        for march in self.objectives.attacks.on_march(side, post) {
            running[march.task as usize] += 1;
        }
        if running[Task::Gather as usize] > 0 {
            self.attack_gathers(w, at, now);
            return;
        }
        if running[Task::Push as usize] > 0 || running[Task::Flank as usize] * 2 >= attack.sent.max(1) {
            return;
        }
        let mut force = w.recruit_buffer();
        let mut friends = Inline::<Vec3, 32>::default();
        let mut inside = false;
        for character in 0..self.character_count {
            let Some((_, position)) = self.attacker(w, character, post, side) else { continue };
            if goals::post_contains(snap, position) {
                inside = true;
            } else {
                force.push((flat(position, goals::objective_center(snap)), character));
                if friends.len() < 32 {
                    friends.push(position);
                }
            }
        }
        if attack.sent > 0 {
            // The flank is over, or too few are left of it to go on alone.
            self.attack_recalls(w, side, post);
            let attack = &mut self.objectives.attacks.attacks[at];
            (attack.sent, attack.next_at) = (0, now + 5.0);
            return;
        }
        if attack.pushing {
            // The push is over.
            let attack = &mut self.objectives.attacks.attacks[at];
            (attack.pushing, attack.next_at) = (false, now + 6.0);
            if inside {
                attack.thrown_back = 0;
            } else if attack.thrown_back >= 2 {
                attack.thrown_back = 0;
                attack.shunned_until = now + SHUNNED;
                w.sort_recruits(&mut force);
                if let Some(character) = spare_attacker(&force, |c| self.fights(c)) {
                    self.objectives_request(w, d, character, true, Some(post));
                }
            }
            return;
        }
        // The plan is for those about the post. One on the other side of the map comes too late for it.
        force.retain(|&(away, _)| away <= SIGHT);
        if inside || now < attack.next_at || !attack.pressed() || force.len() < 2 {
            return;
        }
        let places: Inline<Vec3, 16> = attack.reports.iter().map(|r| r.place).collect();
        if !w.nav_survey(goals::objective_center(snap), &places, &friends) {
            return;
        }
        let worth = attack.worth();
        let mut round = w.recruit_buffer();
        for &(_, character) in force.iter() {
            let Some((unit, position)) = self.attacker(w, character, post, side) else { continue };
            if w.unit_scalars(unit).kind != 0.0 || self.is_scout(w, unit) || !self.can_set_out(character) {
                continue;
            }
            let Some(lane) = w.nav_lane(position) else { continue };
            // One whose own way is clear comes in by it without being sent.
            if lane.stopped && lane.cost <= v8math::min(lane.usual + worth, FAR) && !self.is_pinned(w, character, position, Task::Flank) {
                // Those behind go first; one in a fight has to break it off.
                round.push((lane.cost + if self.fights(character) { 60.0 } else { 0.0 }, character));
            }
        }
        if let Some(group) = group(force.len(), round.len()) {
            w.sort_recruits(&mut round);
            let mut sent = 0;
            for &(_, character) in round.iter().take(group) {
                let Some((_, position)) = self.attacker(w, character, post, side) else { continue };
                let Some(lane) = w.nav_lane(position) else { continue };
                let until = now + v8math::max(30.0, v8math::min(100.0, lane.cost / 5.0 + 20.0));
                sent += usize::from(self.march_starts(w, character, (side, post), Task::Flank, &lane, now..until));
            }
            self.objectives.attacks.attacks[at].sent = sent;
            self.objectives.attacks.tally.flanks += u32::from(sent > 0);
            self.objectives.attacks.tally.flankers += sent as u32;
        } else {
            // One way in, or too few who could go by the other: they break off and wait for each other out of the fight,
            // but for those with an enemy right on them.
            round.clear();
            for &(_, character) in force.iter() {
                let Some((_, position)) = self.attacker(w, character, post, side).filter(|_| self.can_set_out(character)) else { continue };
                if w.nav_rally(position, RALLY).is_some_and(|rally| flat(position, rally) <= IN_TIME) && !self.is_pinned(w, character, position, Task::Gather) {
                    round.push((0.0, character));
                }
            }
            if round.len() < 2 {
                // Nobody has the room to gather: those at the held place go on from where they are.
                drop((force, round));
                self.attack_pushes(w, at, None, now);
                return;
            }
            let mut gathered = 0;
            for &(_, character) in round.iter() {
                let Some((_, position)) = self.attacker(w, character, post, side) else { continue };
                let Some(rally) = w.nav_rally(position, RALLY) else { continue };
                let mut lane = Lane::default();
                lane.steps.push(Step { at: rally, reach: 5.0 });
                gathered += u32::from(self.march_starts(w, character, (side, post), Task::Gather, &lane, now..now + GATHERING));
            }
            self.objectives.attacks.tally.gathers += u32::from(gathered > 0);
        }
    }

    fn march_starts<W: AiWorld + ?Sized>(
        &mut self, w: &mut W, character: usize, (side, post): (f64, usize), task: Task, lane: &Lane, interval: std::ops::Range<f64>,
    ) -> bool {
        if self.controller_of_character(character).is_none() || !self.can_set_out(character) {
            return false;
        }
        let marches = &mut self.objectives.attacks.marches;
        marches.retain(|m| m.character != character);
        if marches.len() == marches.capacity() {
            return false;
        }
        marches.push(March {
            character, post, side, task, steps: lane.steps, next: 0, until: interval.end,
            there: false, nearest: f64::INFINITY, nearer_at: interval.start, tries: 0,
        });
        self.sets_out(w, character, post);
        true
    }

    /// The order he has, given again: he leaves the fight he is in and sets out. Without the first, a battle whose
    /// rules queue orders (every 2005 one) would keep him in it until it ends.
    fn sets_out<W: AiWorld + ?Sized>(&mut self, w: &mut W, character: usize, post: usize) {
        let Some(ci) = self.controller_of_character(character) else { return };
        goal_orders::leave_fight(&mut self.controllers[ci].commands);
        self.objectives_publish(w, character, Some(post));
    }

    /// Those at the rally push in when enough are there or the wait is over, with the ones who held the way.
    fn attack_gathers<W: AiWorld + ?Sized>(&mut self, w: &mut W, at: usize, now: f64) {
        let (side, post) = (self.objectives.attacks.attacks[at].side, self.objectives.attacks.attacks[at].post);
        let (mut all, mut there, mut late, mut rally) = (0, 0, false, Vec3::default());
        for march in self.objectives.attacks.on_march(side, post).filter(|m| m.task == Task::Gather) {
            all += 1;
            there += usize::from(march.there);
            late |= now >= march.until;
            rally = march.steps[0].at;
        }
        if !late && (there < 2 || there < all.min(4)) {
            return;
        }
        self.attack_pushes(w, at, Some(rally), now);
    }

    /// Sends in the soldiers who gathered and those about the rally, or without one all outside who are about the post,
    /// two at least.
    /// One with an enemy right on him stays in his fight.
    fn attack_pushes<W: AiWorld + ?Sized>(&mut self, w: &mut W, at: usize, rally: Option<Vec3>, now: f64) {
        let (side, post) = (self.objectives.attacks.attacks[at].side, self.objectives.attacks.attacks[at].post);
        let mut pushers = w.recruit_buffer();
        let snap = w.post(post);
        let center = goals::objective_center(&snap);
        for character in 0..self.character_count {
            let Some((_, position)) = self.attacker(w, character, post, side).filter(|_| self.can_set_out(character)) else { continue };
            let gathering = self.objectives.attacks.march_of(character).is_some();
            let with_them = gathering || flat(position, center) <= SIGHT && rally.is_none_or(|rally| flat(position, rally) < RALLY * 1.6);
            if with_them && !goals::post_contains(&snap, position) && !self.is_pinned(w, character, position, Task::Push) {
                pushers.push((0.0, character));
            }
        }
        if rally.is_none() && pushers.len() < 2 {
            return;
        }
        let mut pushed = 0;
        for &(_, character) in pushers.iter() {
            pushed += u32::from(self.march_starts(w, character, (side, post), Task::Push, &Lane::default(), now..now + PUSHING));
        }
        while let Some(left) = self.objectives.attacks.marches.iter().position(|m| m.side == side && m.post == post && m.task == Task::Gather) {
            self.march_ends(w, left);
        }
        let attack = &mut self.objectives.attacks.attacks[at];
        if pushed == 0 {
            // Every one of them has an enemy on him or another order: nobody was thrown back.
            attack.next_at = now + 6.0;
            return;
        }
        attack.thrown_back += 1;
        attack.pushing = true;
        self.objectives.attacks.tally.pushes += 1;
    }

    fn attack_recalls<W: AiWorld + ?Sized>(&mut self, w: &mut W, side: f64, post: usize) {
        while let Some(at) = self.objectives.attacks.marches.iter().position(|m| m.side == side && m.post == post) {
            self.march_ends(w, at);
        }
    }

    fn is_scout<W: AiWorld + ?Sized>(&self, w: &W, unit: UKey) -> bool {
        let body = w.unit(unit);
        let class = body.class_def.as_ref();
        role::SCOUT == class.and_then(|c| c.prepared_role)
            .unwrap_or_else(|| role_of(class.and_then(|c| c.role), class.and_then(|c| c.unit_type.as_deref())))
    }

    /// The post has a new owner. The side that took it past an enemy leaves soldiers to cover it; the attack is over.
    pub(super) fn attack_ends<W: AiWorld + ?Sized>(&mut self, w: &mut W, post: usize, owner: f64) {
        let side = w.capture_team(owner);
        let now = self.now(w);
        let Some(at) = self.objectives.attacks.find(side, post).filter(|_| side != 0.0) else { return };
        let attack = &mut self.objectives.attacks.attacks[at];
        if now - attack.enemy_at < FRESH {
            attack.covered_until = now + COVERED;
            self.objectives.attacks.tally.covers += 1;
        }
        let attack = &mut self.objectives.attacks.attacks[at];
        attack.reports.clear();
        (attack.sent, attack.pushing, attack.thrown_back, attack.next_at, attack.shunned_until) = (0, false, 0, 0.0, 0.0);
        self.attack_recalls(w, side, post);
    }

    /// How many soldiers stay at a post their side just took past an enemy, while it needs them.
    pub(super) fn covers<W: AiWorld + ?Sized>(&self, w: &W, post: usize, team: f64) -> Option<f64> {
        let at = self.objectives.attacks.find(w.capture_team(team), post).filter(|_| w.post(post).active)?;
        (w.time() < self.objectives.attacks.attacks[at].covered_until).then_some(if self.options.swbf2 { 4.0 } else { 3.0 })
    }

    /// How the soldiers already sent to a post change its weight for one more. A post where soldiers of the side found
    /// nobody needs only so many, and one that threw back two pushes waits.
    pub(super) fn attack_weight<W: AiWorld + ?Sized>(&self, w: &W, post: usize, team: f64, crowd: f64) -> f64 {
        let crowded = if crowd > 6.0 { 1.0 / (1.0 + (crowd - 6.0) / 6.0) } else { 1.0 };
        if !self.can_be_entered(&w.post(post)) {
            return crowded;
        }
        let attack = self.objectives.attacks.find(w.capture_team(team), post).map(|at| &self.objectives.attacks.attacks[at]);
        let now = w.time();
        if attack.is_some_and(|a| now - a.looked_at <= FRESH && now - a.enemy_at > FRESH) {
            return if crowd < ENOUGH { 1.0 } else { 1.0 / (2.0 + crowd - ENOUGH) };
        }
        crowded * if attack.is_some_and(|a| now < a.shunned_until) { 0.3 } else { 1.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::super::controller::{combat_mode, goal, CommandQueue, SourceGoal};
    use super::super::goal_orders::{assigned_post, can_set_out, leave_fight, publish_base};
    use super::super::world::EntRef;
    use super::*;

    #[test]
    fn a_group_goes_round_only_when_it_is_one_and_leaves_soldiers_in_front() {
        assert_eq!([(8, 8), (12, 12), (20, 20), (9, 2)].map(|(force, round)| group(force, round)), [Some(2), Some(4), Some(4), Some(2)]);
        // One who could go, or nobody to keep the enemy busy: they gather instead.
        assert_eq!([(8, 0), (8, 1), (2, 2)].map(|(force, round)| group(force, round)), [None; 3]);
    }

    #[test]
    fn a_failed_attack_keeps_the_front_and_releases_only_one_distant_reserve() {
        let force = [(10.0, 8), (20.0, 7), (30.0, 6), (50.0, 5), (60.0, 4), (70.0, 3), (80.0, 2), (90.0, 1)];
        assert_eq!(spare_attacker(&force[4..], |_| false), None, "keep four even if far away");
        assert_eq!(spare_attacker(&force[..5], |_| false), None, "keep everyone on the approach");
        assert_eq!(spare_attacker(&force, |c| c <= 3), None, "leave those fighting alone");
        assert_eq!(spare_attacker(&force, |c| c == 1), Some(2));
        assert_eq!(spare_attacker(&force, |_| false), Some(1));
    }

    #[test]
    fn a_way_round_may_be_longer_the_more_it_cost_to_hold_on_to_the_other() {
        let mut attack = Attacks { attacks: Vec::with_capacity(1), ..Attacks::default() };
        let at = attack.open(1.0, 0).unwrap();
        let attack = &mut attack.attacks[at];
        assert_eq!((attack.pressed(), attack.worth()), (false, ROUND));
        let report = |sight, who, at| Report { sight, who, since: at, at, place: Vec3::default() };
        attack.report(report(Sight::Held, 0, 1.0));
        attack.report(report(Sight::Seen, 1, 1.0));
        assert!(!attack.pressed(), "a fight that just began holds nobody up");
        for second in [2.0, 3.0] { attack.report(report(Sight::Held, 0, second)); }
        assert_eq!((attack.pressed(), attack.worth()), (true, ROUND + HELD_WORTH));
        attack.report(report(Sight::Lost, 1, 4.0));
        assert_eq!(attack.worth(), MOST_WORTH, "never farther than the most");
        attack.reports.clear();
        attack.report(report(Sight::Lost, 1, 4.0));
        assert_eq!(attack.worth(), ROUND + LOST_WORTH);
    }

    fn fighting(mode: f64) -> CommandQueue {
        let mut orders = CommandQueue::new();
        orders.current = SourceGoal::objective(Some(3));
        orders.prepend_two(orders.current_copy(), SourceGoal::combat(mode, None, None));
        orders.pop_front();
        orders.latch = false;
        orders
    }

    #[test]
    fn a_soldier_leaves_a_fight_for_his_march_and_nothing_else() {
        let mut orders = fighting(combat_mode::TARGET);
        assert!(can_set_out(&orders));
        // Published alone, the post waits behind the fight.
        let mut waits = orders.clone();
        publish_base(&mut waits, 3);
        assert!(!waits.needs_next_goal());
        leave_fight(&mut orders);
        publish_base(&mut orders, 3);
        assert!(orders.needs_next_goal());
        assert_eq!((orders.pop_front().kind, orders.current.post, orders.count()), (goal::OBJECTIVE, Some(3), 0));

        for order in [goal::FOLLOW, goal::HOLD, goal::BOARD, goal::RECOVERY] {
            let mut orders = fighting(combat_mode::TARGET);
            orders.queue.insert(0, SourceGoal::new(order));
            assert!(!can_set_out(&orders), "order {order} goes first");
            leave_fight(&mut orders);
            publish_base(&mut orders, 3);
            assert_eq!(orders.pop_front().kind, order, "and keeps its turn");
        }
        let mut dodging = fighting(combat_mode::EVADE);
        assert!(!can_set_out(&dodging));
        leave_fight(&mut dodging);
        assert_eq!((dodging.current.kind, dodging.current_done), (goal::COMBAT, false));
        let mut mission = fighting(combat_mode::TARGET);
        assert_eq!(super::super::goal_orders::start_attack(&mut mission, EntRef { unit: UKey::default(), generation: 1.0 }), super::super::goal_orders::Attack::Started);
        assert!(!can_set_out(&mission), "a mission's target goes first");
    }

    #[test]
    fn a_fallen_soldiers_orders_still_name_the_post_he_went_for() {
        assert_eq!(assigned_post(&fighting(combat_mode::TARGET)), Some(3));
        assert_eq!(assigned_post(&CommandQueue::new()), None);
    }
}
