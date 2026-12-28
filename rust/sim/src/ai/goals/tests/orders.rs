//! The goal bots' orders against the released controller's queue: pending
//! interrupts keep their turn through an objective publication, a full queue
//! defers a goal attack, and a withdrawn goal attack ends at once.

use super::arena::{Arena, ArenaRules, BotSpec, BuildingSpec, Op};
use crate::ai::control::controller::{goal, SourceGoal};
use crate::ai::control::goal_orders::is_goal_attack;
use crate::ai::goals::{table::StoredArg, GoalKind};
use crate::ai::nav::math::Vec3;
use crate::battle::f4_tail;

fn rifle(team: f64, x: f64, z: f64) -> BotSpec {
    BotSpec { team, pos: [x, 0.0, z], yaw: 0.0, hero: false, melee: false, health: 1.0e9, human: false, mixed: false }
}

fn numbered(n: f64) -> SourceGoal {
    let mut order = SourceGoal::new(goal::HOLD);
    order.point = Some(Vec3::new(n, 0.0, 0.0));
    order
}

fn numbers(arena: &Arena) -> Vec<f64> {
    arena.controller(0).commands.queue.iter().filter(|o| o.kind == goal::HOLD).filter_map(|o| o.point.map(|p| p.x)).collect()
}

fn deathmatch(team: u8) -> Op { Op::Add { team, kind: "Deathmatch", weight: 1.0, target: StoredArg::None, extra: StoredArg::None } }

#[test]
fn pending_interrupts_keep_their_turn_through_an_objective_publication() {
    let bots = vec![rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)];
    let mut arena = Arena::build(&bots, None, 99, ArenaRules::Goals(vec![deathmatch(1)]));
    arena.activate();
    arena.run(30);
    for n in 0..3 {
        assert!(arena.controller_mut(0).commands.append(numbered(100.0 + f64::from(n))));
    }
    // Publication can follow immediately after an interrupt is accepted.
    assert_eq!(numbers(&arena), vec![100.0, 101.0, 102.0]);
    // The released objective flow publishes a post before the next tail: its
    // overwrite clears the queue before the goal bots see it.
    arena.step_tail_with(|w| {
        let core = &mut w.ai.battle_mut().unwrap().runtime.core;
        let ci = core.controller_of_character(0).unwrap();
        core.publish_objective(ci, 0);
        f4_tail::f4_tail_in(w);
    });
    assert_eq!(numbers(&arena), vec![100.0, 101.0, 102.0], "the cleared interrupts are back, in order");
    let queue = &arena.controller(0).commands.queue;
    assert_eq!(queue.len(), 4);
    assert!(crate::ai::control::goal_orders::is_goal_base(&queue[3]), "the goal's base order replaced the published one in its place");
}

fn destroy_mast() -> Op {
    Op::Add { team: 1, kind: "Destroy", weight: 1.0, target: StoredArg::Name(b"mast"[..].into()), extra: StoredArg::None }
}

fn mast_arena() -> Arena {
    let bots = vec![rifle(1.0, -10.0, 0.0), rifle(0.0, -60.0, 60.0), rifle(2.0, 140.0, 140.0)];
    let mast = BuildingSpec { name: "mast", team: 2.0, pos: [5.0, 0.0, 0.0], health: 1.0e9, targetable: true };
    let mut arena = Arena::build(&bots, Some(mast), 99, ArenaRules::Goals(vec![deathmatch(1)]));
    arena.activate();
    arena.run(30);
    arena
}

#[test]
fn a_full_queue_defers_a_goal_attack_and_drops_no_accepted_order() {
    let mut arena = mast_arena();
    for n in 0..5 {
        assert!(arena.controller_mut(0).commands.append(numbered(100.0 + f64::from(n))));
    }
    // The bot's goal changes to destroying a mast in reach.
    let handle = arena.handles.borrow()[0].unwrap();
    arena.ops.borrow_mut().extend([Op::Delete { handle }, destroy_mast()]);
    for _ in 0..360 {
        arena.step_one();
        assert_eq!(numbers(&arena), vec![100.0, 101.0, 102.0, 103.0, 104.0], "every accepted order keeps its place");
        let c = arena.controller(0);
        assert!(!is_goal_attack(&c.commands.current) && !c.commands.queue.iter().any(is_goal_attack), "no attack pushes one out");
    }
    assert_eq!(arena.bots().unwrap().goal_of(0).map(|g| g.kind), Some(GoalKind::Destroy));
    // Room opens: the attack goes in ahead of the pending orders, which follow it.
    arena.controller_mut(0).commands.queue.truncate(2);
    let mut started = false;
    for _ in 0..60 {
        arena.step_one();
        let c = arena.controller(0);
        if is_goal_attack(&c.commands.current) || c.commands.queue.iter().any(is_goal_attack) {
            started = true;
            break;
        }
    }
    assert!(started, "the deferred attack starts once there is room");
    assert_eq!(numbers(&arena), vec![100.0, 101.0]);
}

#[test]
fn a_withdrawn_goal_attack_leaves_the_queue_at_once() {
    let mut arena = mast_arena();
    let handle = arena.handles.borrow()[0].unwrap();
    arena.ops.borrow_mut().extend([Op::Delete { handle }, destroy_mast()]);
    let mut pending = false;
    for _ in 0..240 {
        arena.step_one();
        if arena.controller(0).commands.queue.iter().any(is_goal_attack) {
            pending = true;
            break;
        }
    }
    assert!(pending, "the bot queued an attack on the mast");
    // The goal becomes following the bystander.
    let destroy = arena.handles.borrow()[1].unwrap();
    let subject = arena.w.sim.store.battle.characters[1];
    arena.ops.borrow_mut().extend([
        Op::Delete { handle: destroy },
        Op::Add { team: 1, kind: "Follow", weight: 1.0, target: StoredArg::Character(subject), extra: StoredArg::None },
    ]);
    arena.step_tail_with(|w| {
        let core = &mut w.ai.battle_mut().unwrap().runtime.core;
        let ci = core.controller_of_character(0).unwrap();
        let q = &mut core.controllers[ci].commands;
        if !is_goal_attack(&q.current) { assert!(is_goal_attack(&q.pop_front())); }
        f4_tail::f4_tail_in(w);
    });
    let c = arena.controller(0);
    assert!(!is_goal_attack(&c.commands.current) && !c.commands.queue.iter().any(is_goal_attack), "no withdrawn attack is left");
    arena.run(30);
    assert_eq!(arena.bots().unwrap().goal_of(0).map(|g| g.kind), Some(GoalKind::Follow));
}

#[test]
#[ignore]
fn mast_trace() {
    let mut arena = mast_arena();
    let handle = arena.handles.borrow()[0].unwrap();
    arena.ops.borrow_mut().extend([Op::Delete { handle }, destroy_mast()]);
    for tick in 0..120 {
        arena.step_tail_with(|w| {
            if tick % 10 == 0 {
                let core = &w.ai.battle().unwrap().runtime.core;
                let c = &core.controllers[core.controller_of_character(0).unwrap()];
                println!("t{tick} before tail: cur {} done {} latch {} fsm {} agent {:?} queue {:?}", c.commands.current.kind, c.commands.current_done, c.commands.latch, c.fsm.state, c.agent.as_ref().map(|a| a.fsm.state), c.commands.queue.iter().map(|o| o.kind).collect::<Vec<_>>());
            }
            f4_tail::f4_tail_in(w);
        });
        if tick % 10 == 0 {
            let bots = arena.bots().unwrap();
            let goal = bots.goal_of(0).map(|g| (g.kind, g.slot, g.active));
            let subject = goal.and_then(|g| bots.subject(g.1));
            let target = goal.and_then(|g| bots.target(g.1).cloned());
            let c = arena.controller(0);
            println!("t{tick} goal {goal:?} target {target:?} subject {subject:?} cur {} ref_b {:?} done {} latch {} queue {:?}", c.commands.current.kind, c.commands.current.ref_b, c.commands.current_done, c.commands.latch, c.commands.queue.iter().map(|o| o.kind).collect::<Vec<_>>());
        }
    }
}

#[test]
fn an_unassigned_table_restores_released_publication_after_a_loaned_reset() {
    let bots = [rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)];
    let mut arena = Arena::build(&bots, None, 99, ArenaRules::Goals(Vec::new()));
    arena.activate();
    assert!(arena.bots().unwrap().steered().is_none());
    let lent = arena.w.ai.take_battle().unwrap();
    arena.reinit_tail();
    assert_eq!(crate::ai::owned::entry::ai_world_phase_in(&mut arena.w), 0);
    arena.w.ai.return_battle(lent);
    arena.step_one();
    assert!(arena.controller_mut(0).commands.append(numbered(77.0)));
    let core = &mut arena.w.ai.battle_mut().unwrap().runtime.core;
    let ci = core.controller_of_character(0).unwrap();
    core.publish_objective(ci, 0);
    assert!(numbers(&arena).is_empty(), "Conquest publication clears a queued interrupt");
}

#[test]
fn a_2005_conquest_bot_with_no_post_requests_one_instead_of_hunting() {
    use crate::gen::{AiPostPolicy, Post, PostRef, SpawnPost};
    let bots = vec![rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)];
    let conquest = Op::Add { team: 1, kind: "Conquest", weight: 100.0, target: StoredArg::None, extra: StoredArg::None };
    let mut arena = Arena::build(&bots, None, 99, ArenaRules::Goals(vec![conquest]));
    // Install one enemy command post and mark the navigation as 2005.
    let post = arena.w.sim.store.post.insert(Post {
        active: true,
        team: 2.0,
        position: [40.0, 0.0, 0.0],
        ..Default::default()
    });
    arena.w.sim.store.command_posts.posts.push(post);
    {
        let battle = arena.w.ai.battle_mut().unwrap();
        let policy = AiPostPolicy {
            post: SpawnPost::Post(post),
            attack: [10.0; 6],
            defend: [10.0; 6],
            bans: 0.0,
            spawn: false,
            ally: false,
            class_spawn_points: 0.0,
        };
        battle.state.population.swbf2 = true;
        battle
            .state
            .posts
            .register(&arena.w.sim.store, &mut battle.state.population, policy, Default::default())
            .unwrap();
        let mut swbf2 = crate::ai::nav::swbf2::Swbf2Nav::new(None, Default::default(), 0);
        swbf2.reserve_controls(battle.state.navigation.nav.controls.len());
        battle.state.navigation.nav.swbf2 = Some(Box::new(swbf2));
        battle.runtime.core.options.swbf2 = true;
    }
    let ch = arena.w.sim.store.character.iter().next().unwrap().0;
    arena.w.sim.store.character.get_mut(ch).unwrap().objective = PostRef::Null;
    arena.activate();
    arena.run(15);
    assert_ne!(
        arena.w.sim.store.character.get(ch).unwrap().objective,
        PostRef::Null,
        "2005 Conquest bot without a post must request one"
    );
    assert_eq!(arena.bots().unwrap().observe(0), ("conquest", "objective"));
}
#[test]
fn a_2005_destroy_bot_walks_around_a_wall_until_it_has_line_of_sight() {
    let run = |wall_at_x0: bool| {
        let bots = vec![rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)];
        let mast = BuildingSpec { name: "mast", team: 2.0, pos: [5.0, 0.0, 0.0], health: 1.0e9, targetable: true };
        let mut arena = Arena::build_with_wall(&bots, Some(mast), 99, ArenaRules::Goals(vec![destroy_mast()]), wall_at_x0);
        {
            let battle = arena.w.ai.battle_mut().unwrap();
            let mut swbf2 = crate::ai::nav::swbf2::Swbf2Nav::new(None, Default::default(), 0);
            swbf2.reserve_controls(battle.state.navigation.nav.controls.len());
            battle.state.navigation.nav.swbf2 = Some(Box::new(swbf2));
            battle.runtime.core.options.swbf2 = true;
        }
        arena.activate();
        let mut attacked = false;
        for _ in 0..60 {
            arena.step_one();
            let c = arena.controller(0);
            if is_goal_attack(&c.commands.current) || c.commands.queue.iter().any(is_goal_attack) {
                attacked = true;
            }
        }
        (attacked, arena.unit_pos(0)[0])
    };
    let (walled_attack, walled_x) = run(true);
    let (clear_attack, clear_x) = run(false);
    assert!(
        !walled_attack && walled_x > -8.0,
        "2005 Destroy bot behind a wall within 30 m must keep advancing instead of stopping to shoot through the wall (attacked={walled_attack}, x={walled_x:.2})"
    );
    assert!(
        clear_attack && clear_x < -9.0,
        "2005 Destroy bot with clear line of sight within 30 m must hold and attack (attacked={clear_attack}, x={clear_x:.2})"
    );
}

#[test]
fn a_2005_classic_bot_patrolling_its_friendly_post_does_not_churn_every_5_seconds() {
    use crate::gen::{AiPostPolicy, Built, Post, PostAi, PostRef, RegionType, SpawnPath, SpawnPost};
    let bots = vec![rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)];
    let conquest = Op::Add { team: 1, kind: "Conquest", weight: 100.0, target: StoredArg::None, extra: StoredArg::None };
    let mut arena = Arena::build(&bots, None, 101, ArenaRules::Goals(vec![conquest]));
    // Friendly defendable post where the bot starts, plus an enemy post with Value_ATK == 0.
    let home = arena.w.sim.store.post.insert(Post {
        active: true,
        team: 1.0,
        position: [-10.0, 0.0, 0.0],
        radius: Some(12.0),
        capture: Some(Built {
            r#type: RegionType::Cylinder,
            center: [-10.0, 0.0, 0.0],
            radius: 12.0,
            half: [12.0, 4.0, 12.0],
            ..Default::default()
        }),
        ai: Some(PostAi {
            spawn_path: Some(SpawnPath { present: true, points: vec![] }),
            ..PostAi::default()
        }),
        ..Default::default()
    });
    let enemy = arena.w.sim.store.post.insert(Post {
        active: true,
        team: 2.0,
        position: [120.0, 0.0, 0.0],
        radius: Some(12.0),
        ..Default::default()
    });
    arena.w.sim.store.command_posts.posts.push(home);
    arena.w.sim.store.command_posts.posts.push(enemy);
    {
        let battle = arena.w.ai.battle_mut().unwrap();
        battle.state.population.swbf2 = true;
        battle
            .state
            .posts
            .register(
                &arena.w.sim.store,
                &mut battle.state.population,
                AiPostPolicy {
                    post: SpawnPost::Post(home),
                    attack: [0.0; 6],
                    defend: [10.0; 6],
                    bans: 0.0,
                    spawn: true,
                    ally: false,
                    class_spawn_points: 1.0,
                },
                Default::default(),
            )
            .unwrap();
        battle
            .state
            .posts
            .register(
                &arena.w.sim.store,
                &mut battle.state.population,
                AiPostPolicy {
                    post: SpawnPost::Post(enemy),
                    attack: [0.0; 6],
                    defend: [10.0; 6],
                    bans: 0.0,
                    spawn: true,
                    ally: false,
                    class_spawn_points: 1.0,
                },
                Default::default(),
            )
            .unwrap();
        let mut swbf2 = crate::ai::nav::swbf2::Swbf2Nav::new(None, Default::default(), 0);
        swbf2.reserve_controls(battle.state.navigation.nav.controls.len());
        battle.state.navigation.nav.swbf2 = Some(Box::new(swbf2));
        battle.runtime.core.options.swbf2 = true;
    }
    let ch = arena.w.sim.store.character.iter().next().unwrap().0;
    arena.w.sim.store.character.get_mut(ch).unwrap().objective = PostRef::Post(home);
    arena.activate();
    // Run past 5 s so patrol_on_tick's 5 s stale check fires while patrolling the friendly post.
    arena.run(400);
    let battle = arena.w.ai.battle().unwrap();
    let ci = battle.runtime.core.controller_of_character(0).unwrap();
    let start_time = battle.runtime.core.objective(ci).expect("objective agent active").patrol.start_time;
    assert_eq!(
        arena.w.sim.store.character.get(ch).unwrap().objective,
        PostRef::Post(home),
        "bot stays assigned to its defendable friendly post"
    );
    assert_eq!(
        start_time,
        crate::ai::control::patrol::REVALIDATE_SENTINEL,
        "re-picking the same friendly post must not tear down and restart patrol every 5 s"
    );
}

/// A 2004 hero takes no command posts. At an enemy post with nobody about, Classic keeps the game's wait and
/// Enhanced walks about the region, looking for enemies.
#[test]
fn a_2004_hero_stands_at_an_enemy_post_in_classic_and_walks_about_it_in_enhanced() {
    use crate::gen::{AiPostPolicy, Built, F4UnitClass, Post, PostRef, RegionType, SpawnPost};
    use crate::store::DefId;
    // The longest stand within 1.5 m, in ticks, over half a minute at the post.
    let longest_stand = |enhanced: bool| {
        let mut arena = Arena::build_2004(&[rifle(1.0, -10.0, 0.0), rifle(2.0, 140.0, 140.0)], enhanced);
        arena.w.sim.calls.result(F4UnitClass::WORDS, |row, heap| {
            F4UnitClass { def: DefId(0), captures: false, ..Default::default() }.put(row, heap);
        });
        f4_tail::f4_tail_unit_class_in(&mut arena.w);
        let post = arena.w.sim.store.post.insert(Post {
            active: true,
            team: 2.0,
            position: [0.0; 3],
            radius: Some(12.0),
            capture: Some(Built { r#type: RegionType::Sphere, radius: 12.0, half: [12.0; 3], ..Default::default() }),
            ..Default::default()
        });
        arena.w.sim.store.command_posts.posts.push(post);
        let policy = AiPostPolicy {
            post: SpawnPost::Post(post),
            attack: [10.0; 6],
            defend: [10.0; 6],
            bans: 0.0,
            spawn: true,
            ally: false,
            class_spawn_points: 1.0,
        };
        let battle = arena.w.ai.battle_mut().unwrap();
        battle.state.posts.register(&arena.w.sim.store, &mut battle.state.population, policy, Default::default()).unwrap();
        let ch = arena.w.sim.store.character.iter().next().unwrap().0;
        arena.w.sim.store.character.get_mut(ch).unwrap().objective = PostRef::Post(post);
        arena.activate();
        let (mut from, mut stood, mut longest) = (arena.unit_pos(0), 0, 0);
        for _ in 0..1800 {
            arena.step_one();
            let at = arena.unit_pos(0);
            stood = if v8math::hypot(at[0] - from[0], at[2] - from[2]) > 1.5 { from = at; 0 } else { stood + 1 };
            longest = longest.max(stood);
        }
        let at = arena.unit_pos(0);
        assert!(v8math::hypot(at[0], at[2]) < 14.0, "he is at the post, at {at:?}");
        longest
    };
    let (classic, enhanced) = (longest_stand(false), longest_stand(true));
    assert!(classic > 1200, "Classic waits at the post, longest stand {classic} ticks");
    assert!(enhanced < 600, "Enhanced walks about it, longest stand {enhanced} ticks");
}
