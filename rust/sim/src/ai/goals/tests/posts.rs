//! Who counts toward a command post, who stays at one under attack and whose
//! orders outlast a change of owner. Whole invented battles on a flat floor;
//! Classic runs the same setups where its answer differs.

use super::arena::{Arena, ArenaRules, BotSpec, Op};
use crate::ai::control::{controller::state, squads::command};
use crate::ai::goals::table::StoredArg;
use crate::ai::owned::{entry::ai_player_squad_command_in, tests::phase::{ALLOCATIONS, COUNTING}};
use crate::battle::{f4_core, f4_tail, native_lifecycle};
use crate::gen::*;
use crate::store::{DefId, Ref};
use crate::units::f3;
use std::cell::Cell;

/// Long enough that no meter finishes during a test.
const NEVER: f64 = 1.0e9;

fn soldier(team: f64, x: f64, z: f64) -> BotSpec {
    BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: false, mixed: false }
}

/// A bot of the class `battle` registers as taking no posts, as a 2004 hero's does not.
fn takes_none(team: f64, x: f64, z: f64) -> BotSpec { BotSpec { mixed: true, ..soldier(team, x, z) } }

fn player(team: f64, x: f64, z: f64) -> BotSpec { BotSpec { human: true, ..soldier(team, x, z) } }

fn battle(swbf2: bool, enhanced: bool, bots: &[BotSpec]) -> Arena {
    let conquest = |team| Op::Add { team, kind: "Conquest", weight: 1.0, target: StoredArg::None, extra: StoredArg::None };
    let mut arena = if swbf2 {
        Arena::build_ai(bots, ArenaRules::Goals(vec![conquest(1), conquest(2)]), enhanced, 3.0)
    } else {
        Arena::build_2004(bots, enhanced)
    };
    arena.w.sim.calls.result(F4UnitClass::WORDS, |row, heap| {
        F4UnitClass { def: DefId(3), captures: false, ..Default::default() }.put(row, heap);
    });
    f4_tail::f4_tail_unit_class_in(&mut arena.w);
    arena
}

fn add_post(arena: &mut Arena, team: f64, x: f64, z: f64, radius: f64) -> Ref<Post> {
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

fn character(arena: &Arena, index: usize) -> Ref<Character> { arena.w.sim.store.battle.characters[index] }

fn send(arena: &mut Arena, index: usize, post: Ref<Post>) {
    let character = character(arena, index);
    arena.w.sim.store.character.get_mut(character).unwrap().objective = PostRef::Post(post);
}

fn going_to(arena: &Arena, index: usize, post: Ref<Post>) -> bool {
    arena.w.sim.store.character.get(character(arena, index)).unwrap().objective == PostRef::Post(post)
}

fn count(arena: &Arena, bots: std::ops::Range<usize>, post: Ref<Post>) -> usize {
    bots.filter(|&i| going_to(arena, i, post)).count()
}

/// One tick with an enemy meter running on the post. The tail clears it, as nobody stands there.
fn step_under_attack(arena: &mut Arena, post: Ref<Post>) {
    arena.w.sim.store.post.get_mut(post).unwrap().neutralize = 0.5;
    arena.step_one();
}

/// The battle tail's own callback for a post that lost its owner.
fn lose(arena: &mut Arena, post: Ref<Post>, from: f64) {
    arena.w.sim.store.post.get_mut(post).unwrap().team = 0.0;
    let event = PostEvent { kind: PostChange::Neutralized, post, from: Some(from), ..Default::default() };
    f3::with_services_in(&mut arena.w, |w, services| {
        native_lifecycle::hook(w, F4AIHook { op: F4AIHookOp::Post, post: Some(event), ..Default::default() }, services.unwrap());
    });
}

fn order(arena: &mut Arena, player: usize, kind: f64) {
    let handle = f4_core::character_handle_in(&mut arena.w.battle, character(arena, player)).unwrap();
    let time = f64::from(arena.tick) / 60.0;
    ai_player_squad_command_in(&mut arena.w, handle, kind, time);
}

/// How often a bot of `0..defenders` gave up the post at home, and the fewest assigned to it at once, over half
/// a minute under attack. Two enemy posts 45 m away offer something else to do.
fn hold(swbf2: bool, enhanced: bool, defenders: usize) -> (usize, usize, Arena, Ref<Post>) {
    let bots: Vec<_> = (0..defenders).map(|i| soldier(1.0, (i % 4) as f64 * 3.0 - 4.5, (i / 4) as f64 * 3.0 - 3.0)).collect();
    let mut arena = battle(swbf2, enhanced, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    for x in [-45.0, 45.0] { add_post(&mut arena, 2.0, x, 0.0, 12.0); }
    for i in 0..defenders { send(&mut arena, i, home); }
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
    }
}

/// Soldiers called back from the way to an enemy post, with four bots of `guard` at the attacked one.
fn called(guard: fn(f64, f64, f64) -> BotSpec) -> usize {
    let mut bots: Vec<_> = (0..4).map(|i| guard(1.0, f64::from(i) * 3.0 - 4.5, 0.0)).collect();
    bots.extend((0..5).map(|i| soldier(1.0, 38.0, f64::from(i) * 3.0 - 6.0)));
    let mut arena = battle(false, true, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
    let enemy = add_post(&mut arena, 2.0, 120.0, 0.0, 12.0);
    for i in 0..9 { send(&mut arena, i, if i < 4 { home } else { enemy }); }
    arena.activate();
    arena.run(30);
    for _ in 0..90 { step_under_attack(&mut arena, home); }
    count(&arena, 4..9, home)
}

#[test]
fn heroes_who_take_no_posts_do_not_stand_in_for_the_soldiers_who_defend_one() {
    let (heroes, soldiers) = (called(takes_none), called(soldier));
    println!("defenders called: {heroes} past four heroes, {soldiers} past four soldiers");
    assert_eq!(soldiers, 0, "four soldiers are the defense");
    assert_eq!(heroes, 4, "four heroes are none of it");
}

/// Of 400 choices between two enemy posts at one distance, those for the post twelve others of `crowd` go to.
fn picks(crowd: fn(f64, f64, f64) -> BotSpec, seated: bool) -> usize {
    let mut bots = vec![soldier(1.0, 0.0, 0.0)];
    bots.extend((0..12).map(|i| crowd(1.0, f64::from(i) * 3.0 - 18.0, 10.0)));
    let mut arena = battle(false, true, &bots);
    let crowded = add_post(&mut arena, 2.0, 0.0, 80.0, 12.0);
    add_post(&mut arena, 2.0, 0.0, -80.0, 12.0);
    for i in 1..13 { send(&mut arena, i, crowded); }
    arena.activate();
    if seated {
        for i in 1..13 {
            let unit = arena.units[i];
            let lease = arena.w.sim.store.seat_lease.insert(SeatLease { unit: Some(unit), generation: 1.0, ..Default::default() });
            arena.w.sim.store.unit.get_mut(unit).unwrap().seat = Some(lease);
        }
    }
    let me = character(&arena, 0);
    (0..400).filter(|_| {
        f3::with_services_in(&mut arena.w, |w, services| native_lifecycle::request(w, me, services.unwrap()));
        going_to(&arena, 0, crowded)
    }).count()
}

#[test]
fn only_soldiers_on_foot_who_take_posts_crowd_one() {
    let (soldiers, heroes, riders) = (picks(soldier, false), picks(takes_none, false), picks(soldier, true));
    println!("picks of a post with twelve on the way: soldiers {soldiers}, heroes {heroes}, riders {riders} of 400");
    assert!((100..=166).contains(&soldiers), "twelve soldiers halve its weight, a third of the picks: {soldiers}");
    assert!((170..=230).contains(&heroes), "twelve heroes leave it as it was: {heroes}");
    assert!((170..=230).contains(&riders), "and so do twelve in vehicles: {riders}");
}

#[test]
fn an_enhanced_squad_keeps_a_players_order_when_a_post_changes_hands() {
    for (kind, ordered) in [(command::FOLLOW, state::FOLLOW), (command::HOLD, state::HOLD)] {
        for enhanced in [false, true] {
            let mut bots = vec![player(1.0, 0.0, 0.0)];
            bots.extend((0..3).map(|i| soldier(1.0, f64::from(i) * 3.0 - 3.0, 4.0)));
            let mut arena = battle(false, enhanced, &bots);
            let taken = add_post(&mut arena, 2.0, 0.0, 0.0, 12.0);
            let next = add_post(&mut arena, 2.0, 100.0, 0.0, 12.0);
            for i in 1..4 { send(&mut arena, i, taken); }
            arena.activate();
            arena.run(60);
            order(&mut arena, 0, kind);
            arena.run(60);
            let under_order = |arena: &Arena| (1..4).filter(|&i| arena.controller(i).fsm.state == ordered).count();
            assert_eq!(under_order(&arena), 3, "enhanced {enhanced}, order {kind}: taken up");
            // The squad and its player take the post they stand in.
            let post = arena.w.sim.store.post.get_mut(taken).unwrap();
            (post.neutralize_time, post.capture_time) = (0.5, 0.5);
            arena.run(120);
            assert_eq!(arena.w.sim.store.post.get(taken).unwrap().team, 1.0);
            let kept = under_order(&arena);
            println!("order {kind} enhanced {enhanced}: {kept} of 3 keep it past the capture");
            if !enhanced {
                assert_eq!(kept, 0, "Classic: the new post replaces order {kind}");
                continue;
            }
            assert_eq!(kept, 3, "Enhanced: order {kind} stands");
            // Released, they go for the next post, not the one already taken.
            order(&mut arena, 0, command::AT_EASE);
            arena.run(60);
            for i in 1..4 {
                assert_eq!(arena.controller(i).fsm.state, state::OBJECTIVE, "order {kind}, bot {i}");
                assert!(going_to(&arena, i, next) && arena.controller(i).commands.current.post == Some(1), "order {kind}, bot {i}");
            }
        }
    }
}

/// A post at the origin is lost. `first` heads the roster around it, five soldiers on the way to an enemy post
/// 40 m off follow. The bots of each group sent to win it back.
fn won_back(enhanced: bool, first: &[BotSpec], first_takes_enemy: bool) -> (usize, usize) {
    let mut bots = first.to_vec();
    bots.extend((0..5).map(|i| soldier(1.0, 20.0, f64::from(i) * 3.0 - 6.0)));
    let (split, all) = (first.len(), bots.len());
    let mut arena = battle(false, enhanced, &bots);
    let home = add_post(&mut arena, 1.0, 0.0, 0.0, 8.0);
    let enemy = add_post(&mut arena, 2.0, 40.0, 0.0, 8.0);
    for i in 0..all { send(&mut arena, i, if i >= split || first_takes_enemy { enemy } else { home }); }
    arena.activate();
    arena.run(6);
    lose(&mut arena, home, 1.0);
    (count(&arena, 0..split, home), count(&arena, split..all, home))
}

#[test]
fn an_enhanced_team_wins_a_lost_post_back_with_soldiers_who_can_take_it() {
    let heroes: Vec<_> = (0..10).map(|i| takes_none(1.0, f64::from(i) - 5.0, 4.0)).collect();
    let (classic, enhanced) = (won_back(false, &heroes, false), won_back(true, &heroes, false));
    println!("won back past ten heroes: Classic {classic:?}, Enhanced {enhanced:?} (heroes, soldiers)");
    assert_eq!(classic.1, 0, "Classic sends its first five of ten, all heroes");
    assert_eq!(enhanced.1, 5, "Enhanced sends five who can take it");
}

#[test]
fn an_enhanced_team_leaves_the_soldiers_taking_another_post_to_it() {
    let taking: Vec<_> = (0..3).map(|i| soldier(1.0, 40.0, f64::from(i) * 3.0 - 3.0)).collect();
    let (classic, enhanced) = (won_back(false, &taking, true), won_back(true, &taking, true));
    println!("won back past three taking a post: Classic {classic:?}, Enhanced {enhanced:?} (taking, others)");
    assert_eq!(classic, (3, 2), "Classic sends the first five");
    assert_eq!(enhanced, (0, 5), "Enhanced sends the five who are free");
}

/// Two sides about three posts, with bots who take none among them, one post under attack and posts changing hands.
fn contest(swbf2: bool) -> (Arena, Ref<Post>, Ref<Post>) {
    let mut bots = Vec::new();
    for team in [1.0, 2.0] {
        for i in 0..12 {
            let (x, z) = (if team == 1.0 { -30.0 } else { 30.0 }, f64::from(i) * 3.0 - 18.0);
            bots.push(if i % 4 == 3 { takes_none(team, x, z) } else { soldier(team, x, z) });
        }
    }
    let mut arena = battle(swbf2, true, &bots);
    let home = add_post(&mut arena, 1.0, -30.0, 0.0, 12.0);
    let middle = add_post(&mut arena, 0.0, 0.0, 0.0, 12.0);
    let away = add_post(&mut arena, 2.0, 30.0, 0.0, 12.0);
    for i in 0..24 { send(&mut arena, i, if i % 2 == 0 { middle } else if i < 12 { home } else { away }); }
    arena.activate();
    (arena, home, middle)
}

/// Every fourth second the middle post falls to the other side, or to nobody.
fn stir(arena: &mut Arena, home: Ref<Post>, middle: Ref<Post>) {
    if arena.tick.is_multiple_of(240) {
        let from = arena.w.sim.store.post.get(middle).unwrap().team;
        if from == 0.0 {
            arena.w.sim.store.post.get_mut(middle).unwrap().team = f64::from(1 + arena.tick / 240 % 2);
        } else {
            lose(arena, middle, from);
        }
    }
    step_under_attack(arena, home);
}

#[test]
fn enhanced_post_decisions_repeat_bit_for_bit() {
    for swbf2 in [false, true] {
        let run = || {
            let (mut arena, home, middle) = contest(swbf2);
            for _ in 0..1800 { stir(&mut arena, home, middle); }
            let goals: Vec<_> = (0..24).map(|i| arena.w.sim.store.character.get(character(&arena, i)).unwrap().objective).collect();
            (arena.snapshot_bits(), goals)
        };
        assert!(run() == run(), "swbf2 {swbf2}");
    }
}

#[test]
fn enhanced_post_decisions_allocate_nothing_in_a_warm_battle() {
    for swbf2 in [false, true] {
        let (mut arena, home, middle) = contest(swbf2);
        for _ in 0..1200 { stir(&mut arena, home, middle); }
        ALLOCATIONS.with(|n| n.set(0));
        for _ in 0..1200 {
            COUNTING.with(|c| c.set(true));
            stir(&mut arena, home, middle);
            COUNTING.with(|c| c.set(false));
        }
        let counted = ALLOCATIONS.with(Cell::get);
        println!("allocations swbf2 {swbf2}: {counted} in 1200 ticks");
        assert_eq!(counted, 0, "swbf2 {swbf2}");
    }
}
