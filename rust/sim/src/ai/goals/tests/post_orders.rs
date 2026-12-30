//! Whose orders and whose mission limits a lost post respects. The battles of
//! [`super::posts`], with the bots' orders or the mission's limits set right
//! before the battle tail in which the post falls.

use super::posts::{add_post, battle, befriend_locals, character, count, fall_at_once, going_to, player, send, soldier};
use crate::ai::control::controller::{goal, CommandQueue, SourceGoal};
use crate::gen::F3UnitKey;

#[test]
fn a_players_boarding_order_outlasts_a_lost_post() {
    for boards in [SourceGoal::board(None), SourceGoal::new(goal::UNBOARD)] {
        let mut bots: Vec<_> = (0..3).map(|i| soldier(1.0, 20.0, f64::from(i) * 3.0 - 3.0)).collect();
        bots.push(player(2.0, 0.0, 0.0));
        let mut arena = battle(false, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
        let next = add_post(&mut arena, 2.0, 40.0, 0.0, 8.0);
        // The first was sent to the post that falls, which draws him another. The others can be called to it.
        for i in 0..3 { send(&mut arena, i, if i == 0 { home } else { next }); }
        arena.activate();
        arena.run(6);
        // Two have the order from a player. The third boards on his own.
        let order = |bot: usize| if bot < 2 { boards.by_player() } else { boards };
        fall_at_once(&mut arena, home, |w| {
            let core = &mut w.ai.battle_mut().unwrap().runtime.core;
            for i in 0..3 {
                let ci = core.controller_of_character(i).unwrap();
                let orders = &mut core.controllers[ci].commands;
                *orders = CommandQueue::new();
                orders.current = order(i);
                assert!(orders.append(SourceGoal::objective(Some(usize::from(i > 0)))));
            }
        });
        for i in 0..2 {
            let orders = &arena.controller(i).commands;
            assert_eq!(orders.current, order(i), "bot {i}");
            assert!(!orders.needs_next_goal(), "bot {i}: {:?} runs on", orders.current);
            assert_eq!(orders.queue.len(), 1, "bot {i}: one post waits behind it");
            assert_eq!(orders.queue[0].kind, goal::OBJECTIVE);
        }
        assert!(going_to(&arena, 1, next), "a bot under orders is not called to the lost post");
        assert!(going_to(&arena, 2, home), "one who boards on his own is");
        assert!(arena.controller(2).commands.needs_next_goal());
    }
}

/// Team 1 loses a post to an enemy in it. Five soldiers of `team` come first in the roster, five of team 1 after
/// them, all within reach of the post. The bots of each five sent to win it back. With `kept`, the mission keeps the
/// first five from it: team 1's by their own lives, the locals (team 3, who take posts for team 1) by their team.
fn won_back_past(team: f64, kept: bool) -> (usize, usize) {
    let mut bots: Vec<_> = (0..5).map(|i| soldier(team, -20.0, f64::from(i) * 3.0 - 6.0)).collect();
    bots.extend((0..5).map(|i| soldier(1.0, 20.0, f64::from(i) * 3.0 - 6.0)));
    bots.push(player(2.0, 0.0, 0.0));
    let mut arena = battle(false, true, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
    let away = add_post(&mut arena, 0.0, 0.0, 70.0, 8.0);
    for i in 0..10 { send(&mut arena, i, away); }
    if team == 3.0 { befriend_locals(&mut arena, 1.0); }
    arena.activate();
    arena.run(6);
    let mut lives: Vec<_> = (0..5).map(|i| {
        let unit = arena.units[i];
        (character(&arena, i).slot, F3UnitKey::of(unit, arena.w.sim.store.unit.get(unit).unwrap()), false)
    }).collect();
    lives.sort_by_key(|life| life.0);
    // This battle has no script. The tail before this one would have copied the limits of a script that set them.
    fall_at_once(&mut arena, home, |w| {
        let limits = &mut w.battle.capture_limits;
        if kept && team == 3.0 {
            limits.posts.push((home, 1 << 3));
        } else if kept {
            limits.lives = lives;
        }
    });
    (count(&arena, 0..5, home), count(&arena, 5..10, home))
}

#[test]
fn soldiers_a_mission_keeps_from_a_post_leave_the_places_to_those_who_can_take_it() {
    for (who, team) in [("soldiers of the side", 1.0), ("locals", 3.0)] {
        let (free, kept) = (won_back_past(team, false), won_back_past(team, true));
        println!("won back past five {who}: {free:?}, kept from the post {kept:?} (first five, others)");
        assert_eq!(free.0 + free.1, 5, "{who}: five who can take it");
        assert_eq!(kept.1, 5, "{who}: five who can take it, past five who cannot");
    }
}
