//! Who counts toward a command post, who stays at one under attack, who is
//! called to one and whose orders outlast a change of owner. Whole invented
//! battles on a flat floor. Posts change hands as in play: bodies stand in
//! them, the battle tail runs their meters and tells the bots. Classic runs
//! the same setups where its answer differs.

use super::arena::{Arena, ArenaRules, BotSpec, Op};
use crate::ai::control::{
    controller::{combat_mode, goal, state, SourceGoal},
    goal_orders::{is_goal_base, set_base, Base, Change},
    squads::command,
};
use crate::ai::goals::table::StoredArg;
use crate::ai::owned::{entry::ai_player_squad_command_in, tests::phase::{ALLOCATIONS, COUNTING}};
use crate::battle::{f4_core, f4_tail, native_lifecycle};
use crate::gen::*;
use crate::store::{DefId, Nullable, Ref};
use crate::units::{f3, f3_props};
use crate::world::owner::World;
use std::cell::Cell;

/// Long enough that no meter finishes during a test.
const NEVER: f64 = 1.0e9;

pub(super) fn soldier(team: f64, x: f64, z: f64) -> BotSpec {
    BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: false, mixed: false }
}

/// A bot of the class `battle` registers as taking no posts, as a 2004 hero's does not.
fn takes_none(team: f64, x: f64, z: f64) -> BotSpec { BotSpec { mixed: true, ..soldier(team, x, z) } }

/// A body that stands where it is put and counts toward posts.
pub(super) fn player(team: f64, x: f64, z: f64) -> BotSpec { BotSpec { human: true, ..soldier(team, x, z) } }

fn goal_of(team: u8, kind: &'static str) -> Op {
    Op::Add { team, kind, weight: 1.0, target: StoredArg::None, extra: StoredArg::None }
}

pub(super) fn battle(swbf2: bool, enhanced: bool, bots: &[BotSpec]) -> Arena {
    battle_of(swbf2, enhanced, bots, vec![goal_of(1, "Conquest"), goal_of(2, "Conquest")])
}

/// A 2005 battle runs these goals; a 2004 battle is Conquest.
fn battle_of(swbf2: bool, enhanced: bool, bots: &[BotSpec], goals: Vec<Op>) -> Arena {
    let mut arena = if swbf2 {
        Arena::build_ai(bots, ArenaRules::Goals(goals), enhanced, 3.0)
    } else {
        Arena::build_2004(bots, enhanced)
    };
    arena.w.ai.battle_mut().unwrap().state.population.swbf2 = swbf2;
    arena.w.sim.calls.result(F4UnitClass::WORDS, |row, heap| {
        F4UnitClass { def: DefId(3), captures: false, ..Default::default() }.put(row, heap);
    });
    f4_tail::f4_tail_unit_class_in(&mut arena.w);
    arena
}

pub(super) fn add_post(arena: &mut Arena, team: f64, x: f64, z: f64, radius: f64) -> Ref<Post> {
    let post = arena.w.sim.store.post.insert(Post {
        active: true,
        team,
        position: [x, 0.0, z],
        radius: Some(radius),
        neutralize_time: NEVER,
        capture_time: NEVER,
        capture: Some(Built { r#type: RegionType::Sphere, center: [x, 0.0, z], radius, half: [radius; 3], ..Default::default() }),
        ai: Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![] }), ..PostAi::default() }),
        ..Default::default()
    });
    arena.w.sim.store.command_posts.posts.push(post);
    let policy = AiPostPolicy {
        post: SpawnPost::Post(post), attack: [10.0; 6], defend: [10.0; 6], bans: 0.0, spawn: true, ally: false, class_spawn_points: 1.0,
    };
    let battle = arena.w.ai.battle_mut().unwrap();
    battle.state.posts.register(&arena.w.sim.store, &mut battle.state.population, policy, Default::default()).unwrap();
    post
}

fn owner(arena: &Arena, post: Ref<Post>) -> f64 { arena.w.sim.store.post.get(post).unwrap().team }

fn set_meter(arena: &mut Arena, post: Ref<Post>, seconds: f64) {
    let post = arena.w.sim.store.post.get_mut(post).unwrap();
    (post.neutralize_time, post.capture_time) = (seconds, seconds);
}

pub(super) fn character(arena: &Arena, index: usize) -> Ref<Character> { arena.w.sim.store.battle.characters[index] }

pub(super) fn send(arena: &mut Arena, index: usize, post: Ref<Post>) {
    let character = character(arena, index);
    arena.w.sim.store.character.get_mut(character).unwrap().objective = PostRef::Post(post);
}

pub(super) fn going_to(arena: &Arena, index: usize, post: Ref<Post>) -> bool {
    arena.w.sim.store.character.get(character(arena, index)).unwrap().objective == PostRef::Post(post)
}

pub(super) fn count(arena: &Arena, bots: std::ops::Range<usize>, post: Ref<Post>) -> usize {
    bots.filter(|&i| going_to(arena, i, post)).count()
}

/// One tick with an enemy meter running on the post and no enemy there to fight. The tail clears it again.
fn step_under_attack(arena: &mut Arena, post: Ref<Post>) {
    arena.w.sim.store.post.get_mut(post).unwrap().neutralize = 0.5;
    arena.step_one();
}

/// The enemy who stands in a post finishes its meter before the bots look for threats again, a second in: they
/// hear of the attack from the loss alone.
fn fall(arena: &mut Arena, post: Ref<Post>) {
    arena.w.sim.store.post.get_mut(post).unwrap().neutralize_time = 0.2;
    for _ in 0..40 {
        if owner(arena, post) == 0.0 { break; }
        arena.step_one();
    }
    assert_eq!(owner(arena, post), 0.0, "the enemy in the post takes it from its owner");
    assert!(arena.tick < 60);
}

/// One tick in which the enemy who stands in a post takes it from its owner. `before` runs once the bots have
/// thought and before the battle tail, which moves the meter and tells them.
pub(super) fn fall_at_once(arena: &mut Arena, post: Ref<Post>, before: impl FnOnce(&mut World)) {
    arena.w.sim.store.post.get_mut(post).unwrap().neutralize_time = 1.0e-3;
    arena.step_tail_with(|w| {
        before(w);
        f4_tail::f4_tail_in(w);
    });
    assert_eq!(owner(arena, post), 0.0, "the enemy in the post takes it from its owner");
}

/// Makes the locals (team 3) friends of team 1 who take posts for the side of `takes_for`. Those who take them for
/// nobody (0) are team 2's friends as well.
pub(super) fn befriend_locals(arena: &mut Arena, takes_for: f64) {
    let of_second = if takes_for == 0.0 { 1.0 } else { -1.0 };
    let relation = |a: usize, b: usize| match (a.min(b), a.max(b)) {
        (0, _) => 0.0,
        (a, b) if a == b => 1.0,
        (1, 3) => 1.0,
        (2, 3) => of_second,
        _ => -1.0,
    };
    let mut rows = vec![0.0; 16 * F3RelationFact::WORDS];
    for (i, row) in rows.as_chunks_mut::<{ F3RelationFact::WORDS }>().0.iter_mut().enumerate() {
        F3RelationFact { a: (i / 4) as f64, b: (i % 4) as f64, value: relation(i / 4, i % 4) }.put(row, &mut Vec::new());
    }
    arena.w.sim.calls.result(rows.len(), |row, _| row.copy_from_slice(&rows));
    assert_eq!(f3::f3_relations_in(&mut arena.w, 16), 1);
    arena.w.ai.battle_mut().unwrap().runtime.core.teams.alliances.extend([((1.0, 3.0), 1.0), ((2.0, 3.0), of_second)]);
    arena.w.sim.calls.result(F4CaptureTeam::WORDS, |row, heap| F4CaptureTeam { team: 3, value: takes_for }.put(row, heap));
    f4_tail::f4_tail_capture_team_in(&mut arena.w);
}

/// Whether a mission goal has the bot wait in place of a post.
fn waits_for_goal(arena: &Arena, bot: usize) -> bool {
    let orders = &arena.controller(bot).commands;
    std::iter::once(&orders.current).chain(orders.queue.iter()).any(|o| is_goal_base(o) && o.kind == goal::WAIT)
}

fn order(arena: &mut Arena, player: usize, kind: f64) {
    let who = character(arena, player);
    let handle = f4_core::character_handle_in(&mut arena.w.battle, who).unwrap();
    let time = f64::from(arena.tick) / 60.0;
    ai_player_squad_command_in(&mut arena.w, handle, kind, time);
}

fn in_state(arena: &Arena, bots: std::ops::Range<usize>, state: f64) -> usize {
    bots.filter(|&i| arena.controller(i).fsm.state == state).count()
}

/// How often a bot of `0..defenders` gave up the post at home, and the fewest assigned to it at once, over half
/// a minute under attack. Two enemy posts 45 m away offer something else to do.
fn hold(swbf2: bool, enhanced: bool, defenders: usize) -> (usize, usize, Arena, Ref<Post>) {
    hold_beside(swbf2, enhanced, defenders, 0)
}

/// The same with the last `locals` of the defenders on another team, who take posts for the owner's.
fn hold_beside(swbf2: bool, enhanced: bool, defenders: usize, locals: usize) -> (usize, usize, Arena, Ref<Post>) {
    let bots: Vec<_> = (0..defenders).map(|i| {
        let team = if i < defenders - locals { 1.0 } else { 3.0 };
        soldier(team, (i % 4) as f64 * 3.0 - 4.5, (i / 4) as f64 * 3.0 - 3.0)
    }).collect();
    let mut arena = battle(swbf2, enhanced, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    for x in [-45.0, 45.0] { add_post(&mut arena, 2.0, x, 0.0, 12.0); }
    for i in 0..defenders { send(&mut arena, i, home); }
    if locals > 0 { befriend_locals(&mut arena, 1.0); }
    arena.activate();
    let (mut left, mut fewest) = (0, defenders);
    for _ in 0..1800 {
        let before: Vec<bool> = (0..defenders).map(|i| going_to(&arena, i, home)).collect();
        step_under_attack(&mut arena, home);
        left += (0..defenders).filter(|&i| before[i] && !going_to(&arena, i, home)).count();
        fewest = fewest.min(count(&arena, 0..defenders, home));
    }
    (left, fewest, arena, home)
}

#[test]
fn enhanced_soldiers_stay_at_a_friendly_post_while_it_is_under_attack_and_then_move_on() {
    for swbf2 in [false, true] {
        let (left, fewest, mut arena, home) = hold(swbf2, true, 4);
        println!("hold swbf2 {swbf2}: 4 defenders, left {left} times, fewest {fewest}");
        assert_eq!((left, fewest), (0, 4), "swbf2 {swbf2}: nobody leaves four defenders short");
        // The attack ends: a safe post holds nobody.
        arena.run(1500);
        assert_eq!(count(&arena, 0..4, home), 0, "swbf2 {swbf2}: they go on to the next post");
    }
    // The 2004 game's own rule, in Classic: a friendly post is never kept.
    let (left, ..) = hold(false, false, 4);
    assert!(left >= 4, "Classic still leaves after its 5 s check, left {left}");
}

#[test]
fn enhanced_soldiers_beyond_the_defense_a_post_needs_are_free_to_leave_it() {
    for (swbf2, needed) in [(false, 4), (true, 6)] {
        let (left, fewest, ..) = hold(swbf2, true, 12);
        println!("surplus swbf2 {swbf2}: 12 defenders, left {left} times, fewest {fewest}");
        assert!(left > 0, "swbf2 {swbf2}: some of the twelve go for another post");
        assert!(fewest >= needed, "swbf2 {swbf2}: never fewer than {needed}, had {fewest}");
        // Each asks after five seconds. Those beyond the defense draw another post, never this one again.
        let bots: Vec<_> = (0..12).map(|i| soldier(1.0, f64::from(i % 4) * 3.0 - 4.5, f64::from(i / 4) * 3.0 - 3.0)).collect();
        let mut arena = battle(swbf2, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
        for x in [-45.0, 45.0] { add_post(&mut arena, 2.0, x, 0.0, 12.0); }
        for i in 0..12 { send(&mut arena, i, home); }
        arena.activate();
        for _ in 0..420 { step_under_attack(&mut arena, home); }
        assert_eq!(count(&arena, 0..12, home), needed, "swbf2 {swbf2}: the defense alone stays");
    }
}

#[test]
fn soldiers_beyond_the_defense_stay_when_there_is_no_other_post_to_go_for() {
    for swbf2 in [false, true] {
        let bots: Vec<_> = (0..9).map(|i| soldier(1.0, f64::from(i % 3) * 3.0 - 3.0, f64::from(i / 3) * 3.0 - 3.0)).collect();
        let mut arena = battle(swbf2, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
        add_post(&mut arena, 1.0, 45.0, 0.0, 12.0);
        for i in 0..9 { send(&mut arena, i, home); }
        arena.activate();
        for _ in 0..900 { step_under_attack(&mut arena, home); }
        assert_eq!(count(&arena, 0..9, home), 9, "swbf2 {swbf2}: nobody is left without a post");
    }
}

#[test]
fn a_soldier_in_a_post_under_attack_does_not_leave_it_to_those_still_on_their_way() {
    for (swbf2, called, x) in [(false, 4, 75.0), (true, 6, 110.0)] {
        let mut bots = vec![soldier(1.0, 0.0, 0.0)];
        bots.extend((0..called).map(|i| soldier(1.0, x, f64::from(i) * 3.0 - 7.5)));
        let mut arena = battle(swbf2, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
        add_post(&mut arena, 2.0, -45.0, 0.0, 12.0);
        for i in 0..bots.len() { send(&mut arena, i, home); }
        arena.activate();
        // He asks after five seconds, when none of the others can have come.
        for _ in 0..420 { step_under_attack(&mut arena, home); }
        assert!((1..bots.len()).all(|i| arena.w.sim.store.unit.get(arena.units[i]).unwrap().position().x > 12.0));
        assert!(going_to(&arena, 0, home), "swbf2 {swbf2}: he holds the post until they come");
    }
}

#[test]
fn soldiers_of_two_friendly_teams_share_one_defense() {
    // Four of the owner's team and four locals who hold posts for it, all at the post.
    let (left, fewest, ..) = hold_beside(false, true, 8, 4);
    println!("a defense of two teams: 8 defenders, left {left} times, fewest {fewest}");
    assert!(left > 0, "four of the eight are the defense, the others are free to leave");
    assert!(fewest >= 4, "never fewer than four, had {fewest}");
    // The same eight on their way elsewhere, first the locals nearer and then the owner's.
    for (locals_x, own_x, nearest) in [(34.0, 42.0, (4, 0)), (42.0, 34.0, (0, 4))] {
        let mut bots: Vec<_> = (0..4).map(|i| soldier(3.0, locals_x, f64::from(i) * 3.0 - 4.5)).collect();
        bots.extend((0..4).map(|i| soldier(1.0, own_x, f64::from(i) * 3.0 - 4.5)));
        let mut arena = battle(false, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
        let enemy = add_post(&mut arena, 2.0, 130.0, 0.0, 12.0);
        for i in 0..8 { send(&mut arena, i, enemy); }
        befriend_locals(&mut arena, 1.0);
        arena.activate();
        // A call reaches only bots who have thought, and the post makes no other for ten seconds.
        arena.run(5);
        let ready = (in_state(&arena, 0..8, state::OBJECTIVE), count(&arena, 0..8, enemy));
        assert_eq!(ready, (8, 8), "both teams are free to come before the attack");
        for _ in 0..70 { step_under_attack(&mut arena, home); }
        let (locals, own) = (count(&arena, 0..4, home), count(&arena, 4..8, home));
        println!("called from two teams: {locals} locals and {own} of the owner's");
        assert_eq!((locals, own), nearest, "one call for both teams takes the nearest four");
    }
}

/// Of five free soldiers on the way to an enemy post, those called back to one under attack. Four bots of `guard`
/// were sent to it before; `held`, a player has them hold short of it.
fn called(guard: fn(f64, f64, f64) -> BotSpec, held: bool) -> usize {
    let mut bots = vec![player(1.0, -36.0, 0.0)];
    bots.extend((0..4).map(|i| guard(1.0, -30.0, f64::from(i) * 3.0 - 4.5)));
    bots.extend((0..5).map(|i| soldier(1.0, 38.0, f64::from(i) * 3.0 - 6.0)));
    let mut arena = battle(false, true, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    let enemy = add_post(&mut arena, 2.0, 130.0, 0.0, 12.0);
    for i in 1..10 { send(&mut arena, i, if i < 5 { home } else { enemy }); }
    arena.activate();
    // The second look for threats is past, the third a second off.
    for _ in 0..65 { step_under_attack(&mut arena, home); }
    if held { order(&mut arena, 0, command::HOLD); }
    for _ in 0..45 { step_under_attack(&mut arena, home); }
    assert_eq!(in_state(&arena, 1..5, state::HOLD), if held { 4 } else { 0 });
    for _ in 0..90 { step_under_attack(&mut arena, home); }
    count(&arena, 5..10, home)
}

#[test]
fn only_soldiers_free_to_take_a_post_fill_its_defense() {
    let (soldiers, heroes, held) = (called(soldier, false), called(takes_none, false), called(soldier, true));
    println!("called past four: soldiers {soldiers}, heroes {heroes}, soldiers told to hold elsewhere {held}");
    assert_eq!(soldiers, 0, "four soldiers are the defense");
    assert_eq!(heroes, 4, "four heroes are none of it");
    assert_eq!(held, 4, "nor are four soldiers a player keeps elsewhere");
}

#[test]
fn a_2005_bot_with_another_mission_goal_is_not_called_to_a_post() {
    let mut bots: Vec<_> = (0..12).map(|i| soldier(1.0, 38.0, f64::from(i) * 2.0 - 11.0)).collect();
    bots.push(soldier(2.0, 140.0, 140.0));
    let goals = vec![goal_of(1, "Conquest"), goal_of(1, "Deathmatch"), goal_of(2, "Conquest")];
    let mut arena = battle_of(true, true, &bots, goals);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    let enemy = add_post(&mut arena, 2.0, 130.0, 0.0, 12.0);
    for i in 0..12 { send(&mut arena, i, enemy); }
    arena.activate();
    arena.run(30);
    let waits: Vec<bool> = (0..12).map(|i| waits_for_goal(&arena, i)).collect();
    let free = waits.iter().filter(|waits| !**waits).count();
    assert!((1..12).contains(&free), "both goals have bots: {free} of 12 on Conquest");
    for _ in 0..100 { step_under_attack(&mut arena, home); }
    let (all, waiting) = (count(&arena, 0..12, home), (0..12).filter(|&i| waits[i] && going_to(&arena, i, home)).count());
    println!("called in a mixed mission: {all}, of {free} free; {waiting} with another goal");
    assert_eq!((all, waiting), (free.min(6), 0));
}

#[test]
fn bots_in_a_fight_for_another_mission_goal_take_no_place_in_the_call_to_a_lost_post() {
    let mut bots: Vec<_> = (0..12).map(|i| soldier(1.0, 20.0, f64::from(i) * 2.0 - 11.0)).collect();
    // As in `won_back`, a third side takes the post.
    bots.push(player(3.0, 0.0, 0.0));
    let goals = vec![goal_of(1, "Conquest"), goal_of(1, "Deathmatch"), goal_of(2, "Conquest")];
    let mut arena = battle_of(true, true, &bots, goals);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
    let enemy = add_post(&mut arena, 2.0, 40.0, 0.0, 8.0);
    for i in 0..12 { send(&mut arena, i, enemy); }
    arena.activate();
    arena.run(6);
    let (fighters, free): (Vec<usize>, Vec<usize>) = (0..12).partition(|&i| waits_for_goal(&arena, i));
    assert!(!fighters.is_empty() && !free.is_empty(), "both goals have bots: {fighters:?} and {free:?}");
    // The post they last had is the one lost, so its loss draws them another. Their goal's wait is due after the fight.
    for &i in &fighters { send(&mut arena, i, home); }
    fall_at_once(&mut arena, home, |w| {
        let core = &mut w.ai.battle_mut().unwrap().runtime.core;
        for &i in &fighters {
            let ci = core.controller_of_character(i).unwrap();
            let orders = &mut core.controllers[ci].commands;
            orders.queue.clear();
            orders.current = SourceGoal::combat(combat_mode::LOCATION, None, None);
            (orders.current_done, orders.latch) = (false, false);
            assert_eq!(set_base(orders, Base::Wait), Change::Queued);
        }
    });
    let sent = free.iter().filter(|&&i| going_to(&arena, i, home)).count();
    println!("sent to a lost post past {} fighters: {sent} of {} free", fighters.len(), free.len());
    assert_eq!(sent, free.len().min(5));
    assert!(fighters.iter().all(|&i| waits_for_goal(&arena, i)), "and their goal still has the fighters wait");
}

/// Eight heroes nearer a post under attack than four soldiers, all on the way to an enemy post.
fn heroes_first() -> (Arena, Ref<Post>) {
    let mut bots: Vec<_> = (0..8).map(|i| takes_none(1.0, 20.0, f64::from(i) * 3.0 - 10.5)).collect();
    bots.extend((0..4).map(|i| soldier(1.0, 40.0, f64::from(i) * 3.0 - 4.5)));
    let mut arena = battle(false, true, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    let enemy = add_post(&mut arena, 2.0, 130.0, 0.0, 12.0);
    for i in 0..12 { send(&mut arena, i, enemy); }
    arena.activate();
    (arena, home)
}

#[test]
fn heroes_called_to_a_post_leave_the_soldiers_places_open() {
    let (mut arena, home) = heroes_first();
    for _ in 0..70 { step_under_attack(&mut arena, home); }
    let (heroes, soldiers) = (count(&arena, 0..8, home), count(&arena, 8..12, home));
    println!("called of eight heroes and four soldiers: {heroes} and {soldiers}");
    assert_eq!((heroes, soldiers), (4, 4));
}

#[test]
fn a_post_calls_heroes_once_in_ten_seconds_and_soldiers_as_they_come_free() {
    let (mut arena, home) = heroes_first();
    arena.run(5);
    // A player's order keeps the soldiers away at first.
    for i in 8..12 { assert!(arena.controller_mut(i).commands.append(SourceGoal::new(goal::HOLD))); }
    let mut came = [false; 8];
    for tick in 0..540 {
        if tick == 120 {
            assert_eq!((count(&arena, 0..8, home), count(&arena, 8..12, home)), (4, 0), "heroes alone are free");
            for i in 8..12 { arena.controller_mut(i).commands.remove_kind(goal::HOLD); }
        }
        step_under_attack(&mut arena, home);
        for (i, came) in came.iter_mut().enumerate() { *came |= going_to(&arena, i, home); }
        if tick == 240 { assert_eq!(count(&arena, 8..12, home), 4, "the heroes' call does not delay them"); }
    }
    let came = came.iter().filter(|came| **came).count();
    println!("heroes called in nine seconds: {came} of 8");
    assert_eq!(came, 4);
}

#[derive(Clone, Copy, PartialEq)]
enum Crowd { Soldiers, Heroes, Riders, Held }

/// Of 400 choices between two enemy posts at one distance, those for the post twelve others go to.
fn picks(crowd: Crowd) -> usize {
    let mut bots = vec![soldier(1.0, 0.0, 0.0)];
    let body = if crowd == Crowd::Heroes { takes_none } else { soldier };
    bots.extend((0..12).map(|i| body(1.0, f64::from(i) * 3.0 - 18.0, 10.0)));
    let mut arena = battle(false, true, &bots);
    let crowded = add_post(&mut arena, 2.0, 0.0, 80.0, 12.0);
    add_post(&mut arena, 2.0, 0.0, -80.0, 12.0);
    for i in 0..13 { send(&mut arena, i, crowded); }
    arena.activate();
    arena.run(2);
    for i in 1..13 {
        assert!(going_to(&arena, i, crowded));
        let unit = arena.units[i];
        let store = &mut arena.w.sim.store;
        match crowd {
            Crowd::Riders => {
                let lease = store.seat_lease.insert(SeatLease { unit: Some(unit), generation: 1.0, ..Default::default() });
                store.unit.get_mut(unit).unwrap().seat = Some(lease);
            }
            Crowd::Held => store.unit.get_mut(unit).unwrap().held = Nullable::Value(Held::default()),
            Crowd::Soldiers | Crowd::Heroes => {}
        }
    }
    let me = character(&arena, 0);
    (0..400).filter(|_| {
        f3::with_services_in(&mut arena.w, |w, services| native_lifecycle::request(w, me, services.unwrap()));
        going_to(&arena, 0, crowded)
    }).count()
}

#[test]
fn only_soldiers_who_count_in_a_post_crowd_it() {
    let soldiers = picks(Crowd::Soldiers);
    println!("picks of a post with twelve soldiers on the way: {soldiers} of 400");
    assert!((100..=166).contains(&soldiers), "twelve soldiers halve its weight, a third of the picks: {soldiers}");
    for (name, crowd) in [("heroes", Crowd::Heroes), ("riders", Crowd::Riders), ("grabbed soldiers", Crowd::Held)] {
        let picked = picks(crowd);
        println!("picks with twelve {name}: {picked} of 400");
        assert!((165..=235).contains(&picked), "twelve {name} leave its weight as it was: {picked}");
    }
}

fn squad_press(arena: &mut Arena, sender: usize, target: usize) -> Option<u32> {
    squad_action(arena, sender, target, "squadFollow").0
}

/// Aim at a body and deliver the shared local/network action as that player's connection:
/// the line it showed and how many soldiers answered.
fn squad_action(arena: &mut Arena, sender: usize, target: usize, action: &str) -> (Option<u32>, usize) {
    use crate::players::{commands, owner::{Player, Players, Swbf2Names}};
    let [x, _, z] = arena.unit_pos(target);
    let unit = arena.units[sender];
    let who = character(arena, sender);
    let w = &mut arena.w;
    let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(unit).unwrap().soldier else { unreachable!() };
    body.aim_yaw = v8math::atan2(x - body.position[0], z - body.position[2]);
    let mut players = Players::new();
    players.activate(&mut w.sim.strings, arena.units.len());
    players.names.as_mut().unwrap().swbf2 = Some(Swbf2Names::new(&mut w.sim.strings));
    let character = f4_core::character_handle_in(&mut w.battle, who);
    let key = players.admit(Player { character, ..Player::new(0, 0., 4) }).unwrap();
    let code = w.sim.strings.intern_str(action);
    let at = f64::from(arena.tick);
    assert!(players.pool.get_mut(key).unwrap().controls.accept(at, at, at, &[], &[code]));
    w.sim.events.clear();
    commands::apply(w, &mut players, key, unit, &commands::Command::default(), &[], at, 1., at / 60.);
    assert!(!players.pool.get_mut(key).unwrap().controls.take(code));
    let words = w.sim.events.words();
    let mut label = None;
    let mut voices = Vec::new();
    let mut pos = 1;
    while pos + 1 < words.len() {
        let len = words[pos + 1] as usize;
        if words[pos] as u32 == EVENT_PLAYER_SQUAD {
            let row = &words[pos + 2..pos + 2 + len];
            let notice = PlayerSquad::take(row, &row[PlayerSquad::WORDS..]);
            assert_eq!(notice.unit, unit.slot);
            assert!(label.replace(notice.label).is_none());
        } else if words[pos] as u32 == EVENT_AI_VOICE {
            let row = &words[pos + 2..pos + 2 + len];
            let notice = AiVoiceNotice::take(row, &row[AiVoiceNotice::WORDS..]);
            voices.push(String::from_utf16_lossy(w.sim.strings.units(notice.property)));
        }
        pos += 2 + len;
    }
    match label {
        Some(2) => assert_eq!(voices, ["SC_Follow", "SC_FollowResponse"]),
        Some(0) => {
            assert_eq!(voices[0], "SC_StopFollow");
            assert!(voices.len() > 1 && voices[1..].iter().all(|voice| voice == "SC_StopFollowResponse"));
        }
        _ => assert!(voices.is_empty()),
    }
    (label, voices.len().saturating_sub(1))
}

/// Puts a player somewhere else at once.
fn put(arena: &mut Arena, index: usize, [x, z]: [f64; 2]) {
    let UnitBody::Soldier(body) = &mut arena.w.sim.store.unit.get_mut(arena.units[index]).unwrap().soldier else { unreachable!() };
    (body.position[0], body.position[2]) = (x, z);
    body.previous = body.position;
    body.settled = body.position;
}

#[test]
fn swbf2_squad_command_calls_one_defender_then_releases_him() {
    for enhanced in [false, true] {
        let bots = [player(1., -4., 0.), soldier(1., 4., 0.), player(1., 0., 0.), soldier(1., 0., 5.)];
        let mut arena = battle(true, enhanced, &bots);
        let home = add_post(&mut arena, 1., 0., 0., 10.);
        add_post(&mut arena, 2., 50., 0., 10.);
        for i in [1, 3] { send(&mut arena, i, home); }
        arena.activate();
        for _ in 0..12 { step_under_attack(&mut arena, home); }
        assert_eq!(squad_press(&mut arena, 2, 3), Some(2));
        for _ in 0..30 { step_under_attack(&mut arena, home); }
        assert_eq!(arena.controller(3).fsm.state, state::FOLLOW);
        assert!(!arena.controller(1).commands.under_order());
        assert_eq!(squad_press(&mut arena, 0, 3), None, "another player cannot take the follower");
        let UnitBody::Soldier(body) = &mut arena.w.sim.store.unit.get_mut(arena.units[2]).unwrap().soldier else { unreachable!() };
        body.position[2] -= 12.;
        body.previous = body.position;
        body.settled = body.position;
        let before = arena.distance(2, 3);
        for _ in 0..240 { step_under_attack(&mut arena, home); }
        let after = arena.distance(2, 3);
        println!("Enhanced {enhanced}: follower closed from {before} to {after} m");
        assert!(after < before - 4.);
        assert_eq!(squad_press(&mut arena, 2, 3), Some(0));
        assert!(!arena.controller(3).commands.under_order(), "dismiss the current order before the next interrupt");
        arena.run(30);
        assert_ne!(arena.controller(3).fsm.state, state::FOLLOW);
        assert!(!arena.controller(3).commands.under_order());
    }
}

/// The player walks `route` at `speed` metres a second and then stands for three seconds. How far his follower (body 1)
/// ever was from him, how far he is in the end, and the furthest he moved in one tick.
fn lead(arena: &mut Arena, route: &[[f64; 2]], speed: f64) -> (f64, f64, f64) {
    let ([mut x, _, mut z], mut old) = (arena.unit_pos(0), arena.unit_pos(1));
    let (mut most, mut step) = (0f64, 0f64);
    let mut tick = |arena: &mut Arena, at: [f64; 2]| {
        put(arena, 0, at);
        arena.run(1);
        let now = arena.unit_pos(1);
        (most, step) = (v8math::max(most, arena.distance(0, 1)), v8math::max(step, v8math::hypot(now[0] - old[0], now[2] - old[2])));
        old = now;
    };
    for &[to_x, to_z] in route {
        let (dx, dz) = (to_x - x, to_z - z);
        let steps = v8math::ceil(v8math::hypot(dx, dz) / speed * 60.) as usize;
        for i in 1..=steps {
            let part = i as f64 / steps as f64;
            tick(arena, [x + dx * part, z + dz * part]);
        }
        (x, z) = (to_x, to_z);
    }
    for _ in 0..180 { tick(arena, [x, z]); }
    (most, arena.distance(0, 1), step)
}

#[test]
fn a_2005_follower_stays_by_the_player_in_the_open_and_round_a_wall() {
    for enhanced in [false, true] {
        for wall in [false, true] {
            // A long wall across the way back, which the player goes round.
            if wall { Arena::next_walls(&[[-30., 14., 12., 15.]]); }
            Arena::next_sequel_plan(&[[0., 0., 0.], [18., 0., 0.], [18., 0., 30.], [0., 0., 30.]], &[(0, 1), (1, 2), (2, 3)], 6.);
            let mut arena = battle(true, enhanced, &[player(1., 0., 0.), soldier(1., 0., 5.)]);
            add_post(&mut arena, 1., -60., 0., 10.);
            arena.activate();
            arena.run(12);
            assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
            arena.run(30);
            let (most, end, step) = lead(&mut arena, &[[18., 0.], [18., 30.], [0., 30.]], 5.);
            println!("Enhanced {enhanced}, wall {wall}: at most {most:.1} m behind, {end:.1} m in the end, {step:.2} m in a tick");
            assert!(arena.controller(1).commands.under_order());
            assert!(most < 10., "he falls {most:.1} m behind");
            assert!(end < 4., "he stops {end:.1} m off");
            assert!(step < 0.5, "he moved {step:.2} m in one tick");
        }
    }
}

#[test]
fn a_2005_follower_forgets_a_dismissed_order_and_a_leader_who_changes_sides() {
    for (dismiss, recovering) in [(true, false), (false, false), (false, true)] {
        let mut arena = battle(true, false, &[player(1., 0., 0.), soldier(1., 0., 20.)]);
        add_post(&mut arena, 1., -60., 0., 10.);
        arena.activate();
        arena.run(12);
        assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
        arena.run(30);
        assert_eq!(arena.controller(1).fsm.state, state::FOLLOW);
        if recovering {
            let orders = &mut arena.controller_mut(1).commands;
            assert!(orders.prepend_two(orders.current_copy(), SourceGoal::new(goal::RECOVERY)));
            arena.run(4);
            assert!(arena.controller(1).trail.is_some());
        }
        if dismiss {
            assert_eq!(squad_press(&mut arena, 0, 1), Some(0));
        } else {
            let leader = character(&arena, 0);
            arena.w.sim.store.character.get_mut(leader).unwrap().team = 2.;
            arena.w.sim.store.unit.get_mut(arena.units[0]).unwrap().team = 2.;
        }
        arena.run(30);
        assert!(!arena.controller(1).commands.under_order());
        assert!(arena.controller(1).trail.is_none());
    }
}

#[test]
fn swbf2_squad_command_replaces_the_followers_of_a_full_squad_one_at_a_time() {
    use crate::battle::rules::awards::{MedalCareer, MEDALS};
    let mut arena = battle(true, false, &[player(1., 0., 0.), soldier(1., 0., 5.), soldier(1., 5., 0.)]);
    add_post(&mut arena, 2., 50., 0., 10.);
    arena.w.event_rules_mut().unwrap().set_medal_career(MedalCareer::Career([0; MEDALS]));
    arena.activate();
    arena.run(12);
    assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
    assert_eq!(squad_press(&mut arena, 0, 2), Some(2));
    arena.run(30);
    assert!(!arena.controller(1).commands.under_order());
    assert_eq!(arena.controller(2).fsm.state, state::FOLLOW);
}

#[test]
fn a_network_player_leads_two_swbf2_soldiers_and_a_held_button_releases_both() {
    use crate::battle::rules::awards::MedalCareer;
    let bots = [player(1., 0., 0.), soldier(1., 0., 5.), soldier(1., 5., 0.), soldier(1., 0., -5.), player(1., -4., 0.), soldier(1., -4., 5.)];
    let mut arena = battle(true, false, &bots);
    add_post(&mut arena, 2., 50., 0., 10.);
    arena.w.event_rules_mut().unwrap().set_medal_career(MedalCareer::Network);
    arena.activate();
    arena.run(12);
    assert_eq!(squad_action(&mut arena, 0, 1, "squadAtEase"), (None, 0), "nobody to release");
    assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
    assert_eq!(squad_press(&mut arena, 0, 2), Some(2));
    assert_eq!(squad_press(&mut arena, 4, 5), Some(2));
    arena.run(30);
    assert_eq!([1, 2, 5].map(|i| arena.controller(i).fsm.state), [state::FOLLOW; 3]);
    // A third takes the place of the first.
    assert_eq!(squad_press(&mut arena, 0, 3), Some(2));
    assert_eq!([1, 2, 3].map(|i| arena.controller(i).commands.under_order()), [false, true, true]);
    assert_eq!(squad_action(&mut arena, 0, 1, "squadAtEase"), (Some(0), 2));
    assert_eq!([1, 2, 3, 5].map(|i| arena.controller(i).commands.under_order()), [false, false, false, true], "another player's soldier stays with him");
}

#[test]
fn a_swbf2_follower_keeps_after_a_leader_who_gets_away() {
    for enhanced in [false, true] {
        let mut arena = battle(true, enhanced, &[player(1., 0., 0.), soldier(1., 0., 5.)]);
        add_post(&mut arena, 2., 200., 0., 10.);
        arena.activate();
        arena.run(12);
        assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
        arena.run(30);
        put(&mut arena, 0, [0., -60.]);
        arena.run(240);
        assert_eq!(arena.controller(1).fsm.state, state::FOLLOW, "Enhanced {enhanced}");
        assert!(arena.distance(0, 1) < 50., "Enhanced {enhanced}: {}", arena.distance(0, 1));
    }
}

#[test]
fn a_swbf2_soldier_is_called_from_afar_and_after_his_leader_died() {
    let mut arena = battle(true, false, &[player(1., 0., 0.), soldier(1., 0., 80.), soldier(1., 12., 60.), player(1., 0., 70.)]);
    add_post(&mut arena, 2., 200., 0., 10.);
    arena.activate();
    arena.run(12);
    // The nearer soldier stands well off the line of aim.
    assert_eq!(squad_press(&mut arena, 0, 1), Some(2));
    assert_eq!([1, 2].map(|i| arena.controller(i).commands.under_order()), [true, false]);
    assert_eq!(squad_press(&mut arena, 3, 1), None);
    arena.w.sim.store.unit.get_mut(arena.units[0]).unwrap().alive = false;
    assert_eq!(squad_press(&mut arena, 3, 1), Some(2), "a dead leader's order does not hold him");
}

#[test]
fn swbf2_squad_command_without_a_recipient_stays_silent() {
    let hero = BotSpec { hero: true, ..soldier(1., 0., 4.) };
    let mut arena = battle(true, false, &[player(1., 0., 0.), player(1., 0., 2.), hero, soldier(1., 0., -3.)]);
    arena.activate();
    arena.run(6);
    assert_eq!(squad_press(&mut arena, 0, 1), None);
    assert!(!arena.controller(3).commands.under_order());
}

#[test]
fn an_enhanced_squad_keeps_a_players_order_when_a_post_changes_hands() {
    // A leader takes two followers. Any number hold.
    for (kind, ordered, squad) in [(command::FOLLOW, state::FOLLOW, 2), (command::HOLD, state::HOLD, 3)] {
        for enhanced in [false, true] {
            let mut bots = vec![player(1.0, 0.0, 0.0)];
            bots.extend((0..squad).map(|i| soldier(1.0, i as f64 * 3.0 - 3.0, 4.0)));
            let mut arena = battle(false, enhanced, &bots);
            let taken = add_post(&mut arena, 2.0, 0.0, 0.0, 12.0);
            let next = add_post(&mut arena, 2.0, 100.0, 0.0, 12.0);
            for i in 1..=squad { send(&mut arena, i, taken); }
            arena.activate();
            arena.run(60);
            order(&mut arena, 0, kind);
            arena.run(60);
            assert_eq!(in_state(&arena, 1..squad + 1, ordered), squad, "enhanced {enhanced}, order {kind}: taken up");
            // The squad and its player take the post they stand in.
            set_meter(&mut arena, taken, 0.5);
            arena.run(120);
            assert_eq!(owner(&arena, taken), 1.0);
            let kept = in_state(&arena, 1..squad + 1, ordered);
            println!("order {kind} enhanced {enhanced}: {kept} of {squad} keep it past the capture");
            if !enhanced {
                assert_eq!(kept, 0, "Classic: the new post replaces order {kind}");
                continue;
            }
            assert_eq!(kept, squad, "Enhanced: order {kind} stands");
            for i in 1..=squad {
                assert!(going_to(&arena, i, next), "order {kind}, bot {i}");
                let queue = &arena.controller(i).commands.queue;
                let waiting: Vec<_> = queue.iter().filter(|o| o.kind == goal::OBJECTIVE).map(|o| o.post).collect();
                assert_eq!(waiting, [Some(1)], "order {kind}, bot {i}: the next post alone waits its turn");
            }
            // Released, they go for the next post, not the one already taken.
            order(&mut arena, 0, command::AT_EASE);
            arena.run(60);
            for i in 1..=squad {
                let bot = arena.controller(i);
                assert_eq!((bot.fsm.state, bot.commands.current.post), (state::OBJECTIVE, Some(1)), "order {kind}, bot {i}");
            }
        }
    }
}

/// An enemy who stands in a post at the origin takes it from its owner. `first` heads the roster around it, five
/// soldiers on the way to an enemy post 40 m off follow. The bots of each group sent to win it back.
fn won_back(swbf2: bool, enhanced: bool, first: &[BotSpec], first_takes_enemy: bool) -> (usize, usize) {
    let mut bots = first.to_vec();
    bots.extend((0..5).map(|i| soldier(1.0, 20.0, f64::from(i) * 3.0 - 6.0)));
    let (split, all) = (first.len(), bots.len());
    // A player of a third side: 2005 bots go looking for one of the opposing army, and take no post meanwhile.
    bots.push(player(3.0, 0.0, 0.0));
    let mut arena = battle(swbf2, enhanced, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
    let enemy = add_post(&mut arena, 2.0, 40.0, 0.0, 8.0);
    for i in 0..all { send(&mut arena, i, if i >= split || first_takes_enemy { enemy } else { home }); }
    arena.activate();
    arena.run(6);
    fall(&mut arena, home);
    (count(&arena, 0..split, home), count(&arena, split..all, home))
}

#[test]
fn an_enhanced_team_wins_a_lost_post_back_with_soldiers_who_can_take_it() {
    let heroes: Vec<_> = (0..10).map(|i| takes_none(1.0, f64::from(i) - 5.0, 4.0)).collect();
    let classic = won_back(false, false, &heroes, false);
    println!("won back past ten heroes: Classic {classic:?} (heroes, soldiers)");
    assert_eq!(classic.1, 0, "Classic sends its first five of ten, all heroes");
    for swbf2 in [false, true] {
        let enhanced = won_back(swbf2, true, &heroes, false);
        println!("won back past ten heroes: Enhanced swbf2 {swbf2} {enhanced:?} (heroes, soldiers)");
        assert_eq!(enhanced.1, 5, "Enhanced swbf2 {swbf2} sends five who can take it");
    }
}

#[test]
fn an_enhanced_team_leaves_the_soldiers_taking_another_post_to_it() {
    let taking: Vec<_> = (0..3).map(|i| soldier(1.0, 40.0, f64::from(i) * 3.0 - 3.0)).collect();
    let classic = won_back(false, false, &taking, true);
    println!("won back past three taking a post: Classic {classic:?} (taking, others)");
    assert_eq!(classic, (3, 2), "Classic sends the first five");
    for swbf2 in [false, true] {
        let enhanced = won_back(swbf2, true, &taking, true);
        println!("won back past three taking a post: Enhanced swbf2 {swbf2} {enhanced:?} (taking, others)");
        assert_eq!(enhanced, (0, 5), "Enhanced swbf2 {swbf2} sends the five who are free");
    }
}

/// Team 1 loses a post to team 2 beside locals (team 3) who are its friends, and team 2's as well when they take
/// posts for nobody. The bots of team 2, of the locals and of team 1 sent to it.
fn won_back_beside_locals(takes_for: f64) -> (usize, usize, usize) {
    let mut bots: Vec<_> = (0..5).map(|i| soldier(2.0, 20.0, f64::from(i) * 3.0 - 6.0)).collect();
    bots.extend((0..3).map(|i| soldier(3.0, -20.0, f64::from(i) * 3.0 - 3.0)));
    bots.extend((0..4).map(|i| soldier(1.0, 0.0, f64::from(i) * 3.0 + 20.0)));
    bots.push(player(2.0, 0.0, 0.0));
    let mut arena = battle(false, true, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
    let away = add_post(&mut arena, 0.0, 0.0, 70.0, 8.0);
    for i in 0..12 { send(&mut arena, i, away); }
    befriend_locals(&mut arena, takes_for);
    arena.activate();
    arena.run(6);
    fall(&mut arena, home);
    (count(&arena, 0..5, home), count(&arena, 5..8, home), count(&arena, 8..12, home))
}

#[test]
fn a_lost_post_is_won_back_by_the_side_that_lost_it() {
    let (both, one) = (won_back_beside_locals(0.0), won_back_beside_locals(1.0));
    println!("won back beside friends of both armies {both:?}, of its own {one:?} (enemy, locals, soldiers)");
    assert_eq!(both, (0, 0, 4), "friends of both take it for nobody, and their other friends are the enemy");
    assert_eq!(one, (0, 3, 2), "its own friends take it for the side that lost it, five in all");
}

/// Six soldiers in the enemy post they were sent to, once the bots have noticed the attack on it, and another enemy
/// post 100 m off.
fn attacked() -> (Arena, Ref<Post>, Ref<Post>) {
    let bots: Vec<_> = (0..6).map(|i| soldier(1.0, f64::from(i) * 3.0 - 7.5, 0.0)).collect();
    let mut arena = battle(false, true, &bots);
    let taken = add_post(&mut arena, 2.0, 0.0, 0.0, 12.0);
    let next = add_post(&mut arena, 2.0, 100.0, 0.0, 12.0);
    for i in 0..6 { send(&mut arena, i, taken); }
    arena.activate();
    arena.run(70);
    let noticed = arena.w.ai.battle().unwrap().runtime.core.objectives.threat_at.iter().any(|threat| threat.0 == 0);
    assert!(noticed, "the attack was noticed");
    (arena, taken, next)
}

#[test]
fn an_attack_on_a_posts_last_owner_is_no_threat_to_the_side_that_took_it() {
    let (mut arena, taken, next) = attacked();
    set_meter(&mut arena, taken, 0.5);
    for _ in 0..90 {
        if owner(&arena, taken) == 1.0 { break; }
        arena.step_one();
    }
    assert_eq!(owner(&arena, taken), 1.0);
    assert_eq!(count(&arena, 0..6, next), 6, "nobody stays to defend a post just taken");
    // The enemy comes back, and that is a threat. (Bots call nobody out of a fight, so none is there to be seen.)
    set_meter(&mut arena, taken, NEVER);
    for _ in 0..70 { step_under_attack(&mut arena, taken); }
    assert_eq!(count(&arena, 0..6, taken), 4, "four are called back");
}

#[test]
fn an_attack_is_no_threat_to_a_side_a_script_gives_the_post() {
    let (mut arena, given, next) = attacked();
    // A script's hand-over changes the team alone. No bot is told.
    assert!(f3_props::rule_post_team(&mut arena.w, given, 1.0).is_ok());
    // Each asks after his post five seconds into his patrol. An attack is remembered for eight, so the one on the
    // enemy, a second in, is still known nine seconds in.
    arena.run(470);
    let gone = count(&arena, 0..6, next);
    println!("left a post a script gave them: {gone} of 6");
    assert_eq!(gone, 6, "nobody stays to defend it from themselves");
}

/// Two sides about three posts, with bots who take none among them and a player of each. One post is under attack
/// and `stir` moves the other between the players.
fn contest(swbf2: bool, enhanced: bool) -> (Arena, Ref<Post>, Ref<Post>) {
    let mut bots = Vec::new();
    for team in [1.0, 2.0] {
        for i in 0..12 {
            let (x, z) = (if team == 1.0 { -30.0 } else { 30.0 }, f64::from(i) * 3.0 - 18.0);
            bots.push(if i % 4 == 3 { takes_none(team, x, z) } else { soldier(team, x, z) });
        }
    }
    bots.extend([player(1.0, 0.0, 70.0), player(2.0, 0.0, -70.0)]);
    let mut arena = battle(swbf2, enhanced, &bots);
    let home = add_post(&mut arena, 1.0, -30.0, 0.0, 12.0);
    let middle = add_post(&mut arena, 0.0, 0.0, 0.0, 6.0);
    let away = add_post(&mut arena, 2.0, 30.0, 0.0, 12.0);
    for i in 0..24 { send(&mut arena, i, if i % 2 == 0 { middle } else if i < 12 { home } else { away }); }
    set_meter(&mut arena, middle, 0.5);
    arena.activate();
    (arena, home, middle)
}

/// Every fourth second the middle post's region moves to the other player, who takes it.
fn stir(arena: &mut Arena, home: Ref<Post>, middle: Ref<Post>) {
    let z = if (arena.tick / 240).is_multiple_of(2) { 70.0 } else { -70.0 };
    arena.w.sim.store.post.get_mut(middle).unwrap().capture.as_mut().unwrap().center = [0.0, 0.0, z];
    step_under_attack(arena, home);
}

fn check_enhanced_post_decisions_repeat(swbf2: bool) {
    let run = || {
        let (mut arena, home, middle) = contest(swbf2, true);
        let mut held = [false; 3];
        for _ in 0..1800 {
            stir(&mut arena, home, middle);
            held[owner(&arena, middle) as usize] = true;
        }
        assert_eq!(held, [true; 3], "swbf2 {swbf2}: nobody and each side in turn hold the middle post");
        let goals: Vec<_> = (0..24).map(|i| arena.w.sim.store.character.get(character(&arena, i)).unwrap().objective).collect();
        (arena.snapshot_bits(), goals)
    };
    assert!(run() == run(), "swbf2 {swbf2}");
}

#[test]
fn enhanced_post_decisions_repeat_bit_for_bit_2004() { check_enhanced_post_decisions_repeat(false); }

#[test]
fn enhanced_post_decisions_repeat_bit_for_bit_2005() { check_enhanced_post_decisions_repeat(true); }

/// The most allocations in one tick of a warm battle: on ticks in which the Enhanced bots look for threats or a post
/// changes hands, and on the others.
fn allocations(swbf2: bool, enhanced: bool) -> (usize, usize) {
    let (mut arena, home, middle) = contest(swbf2, enhanced);
    for _ in 0..1200 { stir(&mut arena, home, middle); }
    let decided = |arena: &Arena| (arena.w.ai.battle().unwrap().runtime.core.objectives.poll_at, owner(arena, middle));
    let (mut deciding, mut quiet) = (0, 0);
    for _ in 0..1200 {
        let before = decided(&arena);
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|c| c.set(true));
        stir(&mut arena, home, middle);
        COUNTING.with(|c| c.set(false));
        let most = if decided(&arena) == before { &mut quiet } else { &mut deciding };
        *most = ALLOCATIONS.with(Cell::get).max(*most);
    }
    (deciding, quiet)
}

fn check_enhanced_post_decisions_allocations(swbf2: bool) {
    let (classic, enhanced) = (allocations(swbf2, false), allocations(swbf2, true));
    println!("most allocations in a tick, swbf2 {swbf2}: Classic {classic:?}, Enhanced {enhanced:?} (deciding, quiet)");
    assert!(enhanced.0 <= enhanced.1.max(classic.0), "swbf2 {swbf2}: a decision costs no more than the tick around it");
}

#[test]
fn enhanced_post_decisions_allocate_nothing_in_a_warm_battle_2004() { check_enhanced_post_decisions_allocations(false); }

#[test]
fn enhanced_post_decisions_allocate_nothing_in_a_warm_battle_2005() { check_enhanced_post_decisions_allocations(true); }
