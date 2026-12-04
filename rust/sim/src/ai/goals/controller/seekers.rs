//! Enhanced Conquest only: soldiers that go looking for the players.
//!
//! Every team report each side sends up to [`SEEKERS_PER_PLAYER`] of its free
//! Conquest soldiers toward each living opposing player, never more than a
//! quarter of its free soldiers in all. A seeker walks to where the player is
//! now and fights whom it meets on the way; the next report sends it on to
//! where the player has gone, and a seeker keeps the duty from report to
//! report while it lives. Every other soldier keeps the mission's own choice
//! of posts. Classic never runs this.

use super::{Assignments, Bot, Changes, GoalCore, GoalKind, Mounted, Running, Services, SpawnPost, Vec3, World};
use crate::ai::control::world::AiWorld;

/// Soldiers of a side sent toward each opposing player.
const SEEKERS_PER_PLAYER: usize = 3;
/// A soldier fighting farther than this from a player keeps its own fight,
/// unless it was already seeking at the last report.
const ENGAGED_REACH: f64 = 70.0;
/// A soldier this near a contested post it is taking keeps taking it.
const CAPTURE_REACH: f64 = 15.0;

#[derive(Default)]
pub(super) struct Seekers {
    pub(super) next_check: f64,
    soldiers: Vec<Soldier>,
    players: Vec<Player>,
    contested: Vec<[f64; 3]>,
}

#[derive(Clone, Copy)]
struct Player {
    team: usize,
    position: [f64; 3],
    seekers: usize,
}

#[derive(Clone, Copy)]
struct Soldier {
    character: usize,
    team: usize,
    position: [f64; 3],
    seeking: bool,
    engaged: bool,
    chosen: bool,
}

fn distance_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

impl Seekers {
    pub(super) fn reserve(&mut self, posts: usize, characters: usize) -> Option<()> {
        self.contested.try_reserve_exact(posts.saturating_sub(self.contested.len())).ok()?;
        self.soldiers.try_reserve_exact(characters.saturating_sub(self.soldiers.len())).ok()?;
        self.players.try_reserve_exact(characters.saturating_sub(self.players.len())).ok()?;
        Some(())
    }

    pub(super) fn report<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
        &mut self, assignments: &Assignments, bots: &mut [Bot], core: &mut GoalCore<'_>, world: &mut World<'_, '_, C, M, S>,
    ) {
        let store = &world.rows.w.sim.store;
        self.soldiers.clear();
        self.players.clear();
        self.contested.clear();
        for r in &store.spawning.characters {
            let Some(c) = store.character.get(*r) else { continue };
            if !c.human || !(c.team == 1.0 || c.team == 2.0) { continue; }
            let Some(u) = c.unit.and_then(|unit| store.unit.get(unit)) else { continue };
            if !u.alive || u.combat.dead { continue; }
            // A seated player is where his vehicle is (his body stays where he boarded).
            let seated = u.seat.and_then(|r| store.seat_lease.get(r)).and_then(|l| l.vehicle).and_then(|r| store.vehicle.get(r));
            let position = seated.map_or_else(|| { let p = u.position(); [p.x, p.y, p.z] }, |v| [v.position[0], v.position[1], v.position[2]]);
            self.players.push(Player { team: c.team as usize, position, seekers: 0 });
        }
        if !self.players.is_empty() {
            for index in 0..world.rows.state.population.len() {
                let Some(SpawnPost::Post(key)) = world.rows.state.population.post(index) else { continue };
                let Some(p) = store.post.get(key) else { continue };
                if p.active && p.capture.is_some() && (p.contested || p.neutralize > 0.0
                    || (p.progress > 0.0 && p.counts.iter().any(|(_, &n)| n > 0.0))) {
                    self.contested.push(p.position);
                }
            }
            for character in 0..core.characters() {
                let Some(bot) = core.bot(world, character) else { continue };
                if bot.mounted || !assignments.goal_of(character).is_some_and(|g| g.active && g.kind == GoalKind::Conquest)
                    || !matches!(core.running(bot.ci), Running::Objective | Running::Idle | Running::Wait { .. } | Running::Fight) {
                    continue;
                }
                let soldier = world.unit_scalars(bot.unit);
                if !(soldier.team == 1.0 || soldier.team == 2.0) { continue; }
                let p = soldier.position;
                let position = [p.x, p.y, p.z];
                if self.contested.iter().any(|&post| distance_sq(post, position) < CAPTURE_REACH * CAPTURE_REACH) { continue; }
                let seeking = bots.get(character).is_some_and(|b| b.seeks_player);
                self.soldiers.push(Soldier { character, team: soldier.team as usize, position, seeking,
                    engaged: core.combat_target(bot.ci).is_some(), chosen: false });
            }
        }
        for bot in bots.iter_mut() {
            bot.approach = None;
            bot.seeks_player = false;
        }
        for team in [1, 2] {
            // Never more than a quarter: a team with fewer than four free soldiers keeps them on its posts.
            let quarter = self.soldiers.iter().filter(|s| s.team == team).count() / 4;
            let opponents = self.players.iter().filter(|p| p.team == 3 - team).count();
            for _ in 0..quarter.min(SEEKERS_PER_PLAYER * opponents) {
                if !self.send(team, bots) { break; }
            }
        }
    }

    /// The free soldier nearest an opposing player with the fewest seekers
    /// goes after that player. A soldier that was seeking at the last report
    /// counts as four times nearer, so a squad keeps its members.
    fn send(&mut self, team: usize, bots: &mut [Bot]) -> bool {
        let mut best = (usize::MAX, f64::INFINITY);
        let mut pair = None;
        for (pi, p) in self.players.iter().enumerate().filter(|(_, p)| p.team == 3 - team) {
            for (si, s) in self.soldiers.iter().enumerate().filter(|(_, s)| s.team == team && !s.chosen) {
                let d = distance_sq(s.position, p.position);
                if s.engaged && !s.seeking && d > ENGAGED_REACH * ENGAGED_REACH { continue; }
                let score = if s.seeking { d * 0.25 } else { d };
                if (p.seekers, score) < best {
                    best = (p.seekers, score);
                    pair = Some((pi, si));
                }
            }
        }
        let Some((pi, si)) = pair else { return false };
        let p = &mut self.players[pi];
        let s = &mut self.soldiers[si];
        p.seekers += 1;
        s.chosen = true;
        bots[s.character].seeks_player = true;
        bots[s.character].approach = Some(Vec3::new(p.position[0], p.position[1], p.position[2]));
        true
    }
}
