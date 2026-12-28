//! Where a battle's bot heroes stand still, for tools (the headless battle
//! test's hero census). Once a second every hero bot on foot is looked at; a
//! hero that stays within a metre and a half of one spot for ten seconds or
//! more is a stand, reported with where he stood, what his controller held in
//! the most of its seconds, whether he swung, and the nearest enemy. Nothing
//! in a battle reads it: a host calls `sample` after every tick and `finish`
//! at the end.
use crate::abi::context::{Context, Error};
use crate::ai::control::{agents::AgentKind, controller::state};
use crate::ai::owned::entities::Entity;
use crate::world::owner::World as Root;
use std::collections::{BTreeMap, HashMap};

/// Metres from where a stand began that still count as standing.
const SPOT: f64 = 1.5;
/// Seconds a hero has to stand before it is reported.
const LEAST: u32 = 10;

/// What held a hero in place in one second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hold {
    /// Holds a live combat target.
    Fighting,
    /// At a post his team holds: the original's guard (a hint or a roam's end).
    Guarding,
    /// Inside the capture region of a post his team does not hold.
    EnemyPost,
    /// Outside that region, his walk to it over.
    Outside,
    /// Asked to move and did not.
    Blocked,
    /// His walk failed or none was planned.
    NoRoute,
    /// Waits for a route or for his next order.
    Waiting,
}

#[derive(Clone, Debug)]
struct Stand {
    generation: f64,
    from: [f64; 3],
    began: u32,
    seconds: u32,
    holds: BTreeMap<Hold, u32>,
    notes: BTreeMap<String, u32>,
    /// Seconds with an enemy soldier within 4 m, 20 m, and the nearest one.
    near: [u32; 2],
    nearest: f64,
}

/// One finished stand.
#[derive(Clone, Debug)]
pub struct Row {
    pub team: f64,
    pub at: [f64; 3],
    pub began: u32,
    pub seconds: u32,
    /// What held him in the most of its seconds.
    pub hold: Hold,
    pub note: String,
    pub near: [u32; 2],
    pub nearest: f64,
}

#[derive(Default)]
pub struct HeroStands {
    open: HashMap<u32, (f64, Stand)>,
    pub rows: Vec<Row>,
    /// Looks at every bot (Hero Assault fields its heroes as ordinary classes).
    everyone: bool,
    /// Seconds hero bots lived, and their lives.
    pub lived: u32,
    pub lives: u32,
    seen: HashMap<u32, f64>,
}

fn flat(a: [f64; 3], b: [f64; 3]) -> f64 {
    v8math::hypot(a[0] - b[0], a[2] - b[2])
}

impl HeroStands {
    /// `everyone`: every bot instead of the hero bots.
    pub fn new(everyone: bool) -> Self { Self { everyone, ..Self::default() } }

    pub fn sample(&mut self, context: &Context, tick: u32) -> Result<(), Error> {
        if !tick.is_multiple_of(60) {
            return Ok(());
        }
        context.owned(|w| self.read(w, tick))
    }

    fn close(&mut self, slot: u32) {
        let Some((team, s)) = self.open.remove(&slot) else { return };
        if s.seconds < LEAST {
            return;
        }
        let hold = s.holds.iter().max_by_key(|(_, n)| **n).map_or(Hold::Waiting, |(h, _)| *h);
        let note = s.notes.iter().max_by_key(|(_, n)| **n).map_or(String::new(), |(k, _)| k.clone());
        self.rows.push(Row { team, at: s.from, began: s.began, seconds: s.seconds, hold, note, near: s.near, nearest: s.nearest });
    }

    pub fn finish(&mut self) {
        let mut open: Vec<u32> = self.open.keys().copied().collect();
        open.sort_unstable();
        for slot in open {
            self.close(slot);
        }
    }

    fn read(&mut self, w: &Root, tick: u32) {
        let store = &w.sim.store;
        let Some(battle) = w.ai.battle() else { return };
        let entities = &battle.state.entities;
        let place = |body: &crate::gen::UnitBody| match body {
            crate::gen::UnitBody::Soldier(s) => s.position,
            crate::gen::UnitBody::Droideka(d) => d.position,
        };
        let mut present = Vec::new();
        for &ci in &battle.runtime.core.live {
            let c = &battle.runtime.core.controllers[ci];
            let Some(Entity::Unit(r)) = c.unit.and_then(|key| entities.get(key)) else { continue };
            let Some(unit) = store.unit.get(r).filter(|u| (u.hero || self.everyone) && u.alive && !u.combat.dead && u.generation == c.generation) else { continue };
            let at = place(&unit.soldier);
            self.lived += 1;
            if self.seen.insert(r.slot, unit.generation) != Some(unit.generation) {
                self.lives += 1;
            }
            if unit.seat.is_some() {
                continue;
            }
            present.push(r.slot);
            let moved = self.open.get(&r.slot).is_none_or(|(_, s)| s.generation != unit.generation || flat(s.from, at) > SPOT);
            if moved {
                self.close(r.slot);
                self.open.insert(r.slot, (unit.team, Stand { generation: unit.generation, from: at, began: tick, seconds: 0,
                    holds: BTreeMap::new(), notes: BTreeMap::new(), near: [0; 2], nearest: f64::INFINITY }));
                continue;
            }
            let mut nearest = f64::INFINITY;
            for (_, other) in store.unit.iter() {
                if !other.alive || other.combat.dead || other.team == unit.team || !(1.0..=2.0).contains(&other.team) { continue; }
                let p = place(&other.soldier);
                nearest = v8math::min(nearest, v8math::hypot(flat(p, at), p[1] - at[1]));
            }
            let target = c.target.and_then(|t| match entities.get(t.unit) {
                Some(Entity::Unit(tr)) => store.unit.get(tr).filter(|u| u.alive && !u.combat.dead && u.generation == t.generation)
                    .map(|u| flat(place(&u.soldier), at)),
                _ => None,
            });
            let agent = c.agent.as_ref();
            let objective = agent.and_then(|a| match &a.kind { AgentKind::Objective(o) => Some(o), _ => None });
            let post = objective.and_then(|o| o.post).and_then(|i| battle.state.population.post(i)).and_then(|p| match p {
                crate::gen::SpawnPost::Post(r) => store.post.get(r),
                crate::gen::SpawnPost::MobilePost(_) => None,
            });
            let own = post.is_some_and(|p| p.team == unit.team);
            let inside = post.is_some_and(|p| crate::battle::posts::contains(p, &three::Vector3::new(at[0], at[1], at[2])));
            let (arrived, failed) = agent.map_or((false, false), |a| (a.helper_arrived(), a.helper_failed()));
            let wants = c.request.valid.then(|| { let s = c.request.steering_target; flat([s.x, s.y, s.z], at) });
            let hold = if c.fsm.state == state::COMBAT && target.is_some() { Hold::Fighting }
                else if c.has_executor() && wants.is_some_and(|d| d > SPOT) { Hold::Blocked }
                else if failed || c.executor_status() != 0.0 { Hold::NoRoute }
                else if own { Hold::Guarding }
                else if inside { Hold::EnemyPost }
                else if post.is_some() && arrived { Hold::Outside }
                else { Hold::Waiting };
            let pattern = battle.state.agents.get_core(ci).and_then(|a| match &a.behavior {
                crate::ai::owned::agents::Behavior::Combat(m) => Some((m.pattern, m.patterns.state)),
                _ => None,
            }).map_or("-".to_string(), |(p, s)| format!("{p}:{s}"));
            let steer = c.request.steering_target;
            let note = format!("fsm{} agent{} patrol{} pattern {pattern} post {} {}{} at {:.0} helper {}{} exec{}:{} want {} target {}",
                c.fsm.state, agent.map_or(-1.0, |a| a.fsm.state), objective.map_or(-1.0, |o| o.patrol.fsm.state),
                post.map_or("-".into(), |p| String::from_utf16_lossy(w.sim.strings.units(p.name))),
                if own { "own" } else { "other" }, if inside { " inside" } else { "" },
                post.map_or(-1.0, |p| flat(p.position, at)), if arrived { "A" } else { "" }, if failed { "F" } else { "" },
                c.executor_status(), u8::from(c.has_executor()),
                wants.map_or("-".into(), |d| format!("{d:.0} [{:.0},{:.1},{:.0}]", steer.x, steer.y, steer.z)),
                target.map_or("-".into(), |d| format!("{d:.0}")));
            let (_, s) = self.open.get_mut(&r.slot).expect("the stand");
            s.seconds += 1;
            *s.holds.entry(hold).or_default() += 1;
            *s.notes.entry(note).or_default() += 1;
            s.near[0] += u32::from(nearest <= 4.0);
            s.near[1] += u32::from(nearest <= 20.0);
            s.nearest = v8math::min(s.nearest, nearest);
        }
        let mut gone: Vec<u32> = self.open.keys().copied().filter(|slot| !present.contains(slot)).collect();
        gone.sort_unstable();
        for slot in gone {
            self.close(slot);
        }
    }
}
