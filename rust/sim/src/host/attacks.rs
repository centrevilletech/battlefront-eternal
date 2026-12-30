//! What the bots' attacks on command posts came to, read from a running battle and written down for comparing two
//! builds or two AI settings on the same seed. A test samples the world six times a second; nothing in a battle
//! reads this.
//!
//! Only posts with a capture region, and soldiers on foot who count for the post by the capture rule itself, are
//! followed. An attack is one side's try for one post: it opens when such a soldier, sent to it, comes within 90 m, and
//! closes when the post is his side's, or when nobody of his is within 90 m for 10 s. A line per attack gives its first
//! contact (a soldier in a fight), its first entry and from which of eight directions, when the meter first moved, the
//! capture and how long the post was then held, the losses on the way and in the post, and what the Enhanced AI sent
//! round or gathered. One who boards a vehicle is not lost. A soldier counts as come round only while his march lasts:
//! not one whose way failed, or who was called back and then walked in.
//!
//! A side's sums tell what followed a flank from what only had one: `flanked` and `of_them_taken` count attacks that
//! sent a group round. A flank entry counts only if a sample caught a flanker inside before the post changed hands.
//! An entry and a capture between two samples can leave the entry unseen. A capture after an observed entry
//! does not tell us whether the flanker brought it about.
use crate::ai::control::assault::{Tally, Task};
use crate::gen::{PostRef, SpawnPost};
use crate::store::Nullable;
use crate::world::owner::World;
use std::fmt::Write;

const NEAR: f64 = 90.0;
const CLOSES: u32 = 600;

#[derive(Clone, Default)]
struct Attack {
    side: f64,
    post: usize,
    opened: u32,
    last_near: u32,
    most: usize,
    contact: Option<u32>,
    entry: Option<u32>,
    /// Entries from each eighth of the compass.
    doors: [u32; 8],
    meter: Option<u32>,
    taken: Option<u32>,
    held: Option<u32>,
    lost_outside: u32,
    lost_inside: u32,
    /// Most soldiers at once going round, gathering and pushing, and those who went round and came in.
    marches: [usize; 3],
    round_in: u32,
    round_in_at: Option<u32>,
    /// Entries of those who went round, from each eighth.
    round_doors: [u32; 8],
}

#[derive(Clone, Copy, Default)]
struct Soldier {
    /// On his own feet.
    alive: bool,
    team: f64,
    objective: Option<usize>,
    near: bool,
    inside: bool,
    reached: bool,
    /// Going round now.
    round: bool,
}

#[derive(Default)]
pub struct AttackTrace {
    open: Vec<Attack>,
    done: Vec<Attack>,
    soldiers: Vec<Soldier>,
    owners: Vec<f64>,
    /// Bots given another post on the way to one, before they reached it, with nothing changed there.
    switched: u32,
    /// Seconds a held post was being taken with none of its own side's soldiers within 30 m, and being taken at all.
    empty: u32,
    threatened: u32,
    tally: Tally,
}

impl AttackTrace {
    /// Whether the battle's bots are the Enhanced ones.
    pub fn enhanced(w: &World) -> bool {
        w.ai.battle().is_some_and(|battle| battle.runtime.core.objectives.enhanced)
    }

    /// Reads the world after a tick; only every tenth counts.
    pub fn sample(&mut self, w: &World, tick: u32) {
        if !tick.is_multiple_of(10) {
            return;
        }
        let store = &w.sim.store;
        let posts = &store.command_posts.posts;
        let side = |team: f64| crate::battle::f4_tail::capture_team_in(&w.battle, team);
        let core = w.ai.battle().map(|battle| &battle.runtime.core);
        if self.owners.len() < posts.len() {
            self.owners.resize(posts.len(), f64::NAN);
        }
        self.soldiers.resize(store.battle.characters.len(), Soldier::default());
        let changed: Vec<bool> = posts.iter().enumerate().map(|(i, r)| store.post.get(*r).is_some_and(|p| p.team != self.owners[i])).collect();
        let mut home = vec![0u32; posts.len()];
        for (index, r) in store.battle.characters.iter().enumerate() {
            let Some(c) = store.character.get(*r).filter(|c| !c.human) else { continue };
            let was = self.soldiers[index];
            let living = c.unit.and_then(|u| store.unit.get(u).map(|body| (u, body))).filter(|(_, u)| u.alive && !u.removed);
            let body = living.filter(|(_, u)| u.seat.is_none());
            let counts = |unit, post| crate::battle::f4_tail::bot_captures_in(&w.battle, store, unit, Some(SpawnPost::Post(post)));
            let objective = match c.objective {
                PostRef::Post(post) => posts.iter().position(|p| *p == post),
                _ => None,
            };
            let mut now = Soldier { alive: body.is_some(), team: c.team, objective, reached: was.reached && was.objective == objective, ..Soldier::default() };
            if let Some((unit, body)) = body.filter(|(_, u)| !matches!(u.held, Nullable::Value(_))) {
                let p = body.position();
                for (i, r) in posts.iter().enumerate() {
                    let Some(post) = store.post.get(*r) else { continue };
                    if post.team != 0.0 && side(post.team) == side(c.team) && v8math::hypot(post.position[0] - p.x, post.position[2] - p.z) < 30.0 && counts(unit, *r) {
                        home[i] += 1;
                    }
                }
                let at = objective.and_then(|i| store.post.get(posts[i]).map(|post| (i, post)));
                if let Some((i, post)) = at.filter(|(i, post)| post.active && post.capture.is_some() && side(post.team) != side(c.team) && side(c.team) != 0.0 && counts(unit, posts[*i])) {
                    let (dx, dz) = (p.x - post.position[0], p.z - post.position[2]);
                    now.near = v8math::hypot(dx, dz) < NEAR;
                    now.inside = crate::battle::posts::contains(post, &p);
                    now.reached |= now.inside;
                    let task = core.and_then(|core| core.objectives.attacks.marches.iter().find(|m| m.character == index && m.post == i).map(|m| m.task));
                    now.round = task == Some(Task::Flank);
                    if now.near {
                        let own = side(c.team);
                        let at = self.open.iter().position(|a| a.side == own && a.post == i && a.taken.is_none()).unwrap_or_else(|| {
                            self.open.push(Attack { side: own, post: i, opened: tick, ..Attack::default() });
                            self.open.len() - 1
                        });
                        let attack = &mut self.open[at];
                        attack.last_near = tick;
                        let fights = core.and_then(|core| core.controller_of_character(index).map(|ci| core.controllers[ci].fsm.state == 2.0));
                        if fights == Some(true) { attack.contact.get_or_insert(tick); }
                        if post.neutralize > 0.0 || post.progress > 0.0 && post.toward == own { attack.meter.get_or_insert(tick); }
                        if now.inside && !(was.inside && was.objective == objective) {
                            attack.entry.get_or_insert(tick);
                            let eighth = (v8math::round(v8math::atan2(dz, dx) / std::f64::consts::FRAC_PI_4) as i32).rem_euclid(8);
                            attack.doors[eighth as usize] += 1;
                            // The march ends with the entry, up to a second later; or just before this look.
                            if now.round || was.round && was.objective == objective {
                                attack.round_in += 1;
                                attack.round_in_at.get_or_insert(tick);
                                attack.round_doors[eighth as usize] += 1;
                            }
                        }
                    }
                }
            }
            if was.alive && living.is_none() {
                if let Some(attack) = self.open.iter_mut().find(|a| Some(a.post) == was.objective && a.side == side(was.team) && a.taken.is_none()) {
                    if was.inside { attack.lost_inside += 1; } else if was.near { attack.lost_outside += 1; }
                }
            }
            let given_up = was.alive && now.alive && was.team == now.team && was.objective != now.objective && !was.reached;
            self.switched += u32::from(given_up && was.objective.is_some_and(|i| !changed[i] && store.post.get(posts[i]).is_some_and(|p| side(p.team) != side(c.team))));
            self.soldiers[index] = now;
        }
        if tick.is_multiple_of(60) {
            for (i, r) in posts.iter().enumerate() {
                if store.post.get(*r).is_some_and(|p| p.active && p.team != 0.0 && p.neutralize > 0.0) {
                    self.threatened += 1;
                    self.empty += u32::from(home[i] == 0);
                }
            }
        }
        for attack in &mut self.open {
            let owner = store.post.get(posts[attack.post]).map_or(0.0, |p| side(p.team));
            if let Some(taken) = attack.taken {
                if owner != attack.side && attack.held.is_none() {
                    attack.held = Some(tick - taken);
                }
            } else {
                if owner == attack.side { attack.taken = Some(tick); }
                let near = self.soldiers.iter().filter(|s| s.alive && s.near && s.objective == Some(attack.post) && side(s.team) == attack.side).count();
                attack.most = attack.most.max(near);
                if let Some(core) = core {
                    for (i, task) in [Task::Flank, Task::Gather, Task::Push].into_iter().enumerate() {
                        let on = core.objectives.attacks.marches.iter().filter(|m| m.post == attack.post && m.task == task
                            && self.soldiers.get(m.character).is_some_and(|s| side(s.team) == attack.side)).count();
                        attack.marches[i] = attack.marches[i].max(on);
                    }
                }
            }
        }
        let mut at = 0;
        while at < self.open.len() {
            let attack = &self.open[at];
            if attack.held.is_some() || attack.taken.is_none() && tick - attack.last_near > CLOSES {
                self.done.push(self.open.remove(at));
            } else {
                at += 1;
            }
        }
        for (i, r) in posts.iter().enumerate() {
            if let Some(post) = store.post.get(*r) { self.owners[i] = post.team; }
        }
        if let Some(core) = core { self.tally = core.objectives.attacks.tally; }
    }

    /// One line per attack, then the battle's sums.
    pub fn report(&self, w: &World, battle: &str) -> String {
        let store = &w.sim.store;
        let name = |post: usize| store.command_posts.posts.get(post).and_then(|r| store.post.get(*r))
            .map_or_else(String::new, |p| String::from_utf16_lossy(w.sim.strings.units(p.name)));
        let mut out = String::new();
        let mut all: Vec<&Attack> = self.done.iter().chain(&self.open).collect();
        all.sort_by_key(|a| (a.opened, a.post));
        let seconds = |tick: Option<u32>, from: u32| tick.map_or_else(|| "-".into(), |t| format!("{:.0}", f64::from(t - from) / 60.0));
        for a in &all {
            let _ = writeln!(out,
                "attack {battle} side {} post {} at {:.0} most {} contact {} entry {} meter {} taken {} held {} doors {:?} lost {}+{} round {} gather {} push {} round_in {} first {} round_doors {:?}",
                a.side, name(a.post), f64::from(a.opened) / 60.0, a.most, seconds(a.contact, a.opened), seconds(a.entry, a.opened),
                seconds(a.meter, a.opened), seconds(a.taken, a.opened), seconds(a.held, 0), a.doors, a.lost_outside, a.lost_inside,
                a.marches[0], a.marches[1], a.marches[2], a.round_in, seconds(a.round_in_at, a.opened), a.round_doors);
        }
        for side in [1.0, 2.0] {
            let own = all.iter().filter(|a| a.side == side);
            let (mut n, mut held_up, mut entered, mut taken, mut outside, mut inside, mut entry, mut round, mut round_taken) = (0u32, 0u32, 0u32, 0u32, 0, 0, 0, 0u32, 0u32);
            let (mut round_entered, mut taken_after) = (0u32, 0u32);
            for a in own {
                n += 1;
                held_up += u32::from(a.contact.is_some() && a.entry.is_none());
                entered += u32::from(a.entry.is_some());
                taken += u32::from(a.taken.is_some());
                entry += a.entry.map_or(0, |t| t - a.opened);
                (outside, inside) = (outside + a.lost_outside, inside + a.lost_inside);
                round += u32::from(a.marches[0] > 0);
                round_taken += u32::from(a.marches[0] > 0 && a.taken.is_some());
                round_entered += u32::from(a.round_in_at.is_some());
                taken_after += u32::from(a.round_in_at.is_some_and(|entry| a.taken.is_some_and(|taken| entry <= taken)));
            }
            let _ = writeln!(out,
                "attacks {battle} side {side}: {n} entered {entered} stopped {held_up} taken {taken} mean_entry {:.1} lost {outside}+{inside} flanked {round} of_them_taken {round_taken} \
                 flank_entry_observed {round_entered} taken_after_observed_flank_entry {taken_after} taken_without_observed_flank_entry {}",
                f64::from(entry) / f64::from(entered.max(1)) / 60.0, round_taken.saturating_sub(taken_after));
        }
        let _ = writeln!(out, "attacks {battle} switched {} threatened {} empty {} {:?}", self.switched, self.threatened, self.empty, self.tally);
        out
    }
}
