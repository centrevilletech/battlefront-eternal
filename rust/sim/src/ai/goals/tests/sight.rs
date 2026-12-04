//! Every live Enhanced 2005 bot gets its sight scan within its scheduler cycle: at Hard (a cycle of 3 ticks) with
//! 16 and 32 a side, at Normal (15 ticks) beside 16 and 32 moving players, and a bot that comes back to life at the
//! tail of the live order. No budget may hold a scan back.

use super::arena::{Arena, ArenaRules, BotSpec, Op};
use crate::ai::combat::perception::SIGHT_SCANS;
use crate::ai::combat::world::Obj;
use crate::ai::goals::table::StoredArg;
use crate::gen::UnitBody;
use std::collections::BTreeSet;

fn field(per_team: usize, humans: usize) -> Vec<BotSpec> {
    let mut specs = Vec::new();
    for team in [1.0, 2.0] {
        for i in 0..per_team {
            let x = if team == 1.0 { -30.0 } else { 30.0 };
            let z = (i as f64 - per_team as f64 / 2.0) * 2.5;
            specs.push(BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: false, mixed: false });
        }
    }
    for i in 0..humans {
        let team = if i % 2 == 0 { 1.0 } else { 2.0 };
        let x = if team == 1.0 { -36.0 } else { 36.0 };
        let z = (i as f64 - humans as f64 / 2.0) * 2.5;
        specs.push(BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: true, mixed: false });
    }
    specs
}

fn deathmatch() -> ArenaRules {
    let add = |team| Op::Add { team, kind: "Deathmatch", weight: 1.0, target: StoredArg::None, extra: StoredArg::None };
    ArenaRules::Goals(vec![add(1), add(2)])
}

/// The controller keys of the bots in the live order.
fn live_bots(arena: &Arena) -> Vec<Obj> {
    let battle = arena.w.ai.battle().unwrap();
    battle.runtime.core.live.iter().map(|&ci| battle.state.controllers.read_core(ci).unwrap().obj).collect()
}

fn counter(arena: &Arena) -> f64 {
    arena.w.ai.battle().unwrap().runtime.core.scheduler.counter
}

/// Moves every player's soldier (the steps the bots hear) and steps one tick.
fn step(arena: &mut Arena, humans: &[usize]) {
    let way = if arena.tick % 120 < 60 { 5.0 } else { -5.0 };
    for &h in humans {
        let u = arena.units[h];
        if let UnitBody::Soldier(s) = &mut arena.w.sim.store.unit.get_mut(u).unwrap().soldier {
            s.velocity = [0.0, 0.0, way];
        }
    }
    arena.step_one();
}

/// Steps to the end of a scheduler cycle, then checks that each of `cycles` whole cycles scanned every bot live at
/// its start (and, with `respawn`, that a bot put at the tail of the live order, as a respawn is, sees in the next).
fn every_bot_sees_each_cycle(arena: &mut Arena, humans: &[usize], cycle: f64, cycles: u32, respawn: bool, label: &str) {
    let mut guard = 0;
    while counter(arena) != cycle {
        step(arena, humans);
        guard += 1;
        assert!(guard < 64, "{label}: the scheduler never ended a cycle of {cycle}");
    }
    for round in 0..cycles {
        if respawn && round == cycles / 2 {
            let core = &mut arena.w.ai.battle_mut().unwrap().runtime.core;
            let back = core.live.remove(0);
            core.live.push(back);
            core.controllers[back].processed = false;
        }
        let live = live_bots(arena);
        SIGHT_SCANS.with(|s| s.borrow_mut().clear());
        for _ in 0..cycle as u32 {
            step(arena, humans);
        }
        let seen: BTreeSet<Obj> = SIGHT_SCANS.with(|s| s.borrow().iter().copied().collect());
        let blind: Vec<usize> = live.iter().enumerate().filter(|(_, k)| !seen.contains(k)).map(|(i, _)| i).collect();
        assert!(blind.is_empty(), "{label}, cycle {round}: live bots at {blind:?} of {} saw nothing", live.len());
    }
}

fn arena(per_team: usize, humans: usize, tier: f64) -> (Arena, Vec<usize>) {
    let mut arena = Arena::build_ai(&field(per_team, humans), deathmatch(), true, tier);
    arena.activate();
    let players: Vec<usize> = (2 * per_team..2 * per_team + humans).collect();
    for _ in 0..120 {
        step(&mut arena, &players);
    }
    (arena, players)
}

#[test]
fn every_enhanced_2005_bot_sees_within_its_cycle_at_hard() {
    for per_team in [16, 32] {
        let (mut arena, players) = arena(per_team, 0, 3.0);
        assert!(arena.w.ai.battle().unwrap().combat.shared.enhanced_swbf2);
        every_bot_sees_each_cycle(&mut arena, &players, 3.0, 12, true, &format!("Hard, {per_team} a side"));
    }
}

#[test]
fn every_enhanced_2005_bot_sees_within_its_cycle_beside_moving_players_at_normal() {
    for humans in [16, 32] {
        let (mut arena, players) = arena(16, humans, 2.0);
        every_bot_sees_each_cycle(&mut arena, &players, 15.0, 4, true, &format!("Normal, {humans} players"));
    }
}
