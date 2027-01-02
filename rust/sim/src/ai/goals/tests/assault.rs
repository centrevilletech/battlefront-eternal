//! Attacks on a defended post in whole invented battles of both games: bodies walk, see, shoot and are stopped by
//! walls, and the bots decide from that alone. The post stands in a walled room with a front door on the usual way
//! and, in most setups, a side door on a longer one.

use super::arena::{Arena, BotSpec};
use super::posts::{add_post, battle, befriend_locals, count, going_to, player, send, soldier};
use crate::ai::control::assault::{Tally, Task};
use crate::ai::control::controller::state;
use crate::ai::control::goal_orders::{can_set_out, start_attack};
use crate::ai::owned::tests::phase::{ALLOCATIONS, COUNTING};
use crate::battle::{f4_core, native_lifecycle};
use crate::gen::*;
use crate::host::attacks::AttackTrace;
use crate::store::Ref;
use crate::units::f3;
use std::cell::Cell;

/// The room round the post, 40 m wide. The front door is 6 m wide in its near wall, the side door in the wall at z = 20.
const POST: [f64; 2] = [60.0, 0.0];
const REGION: f64 = 8.0;
const ROOM: [[f32; 4]; 5] =
    [[40.0, -20.0, 40.0, -3.0], [40.0, 3.0, 40.0, 20.0], [40.0, -20.0, 80.0, -20.0], [80.0, -20.0, 80.0, 20.0], [40.0, 20.0, 57.0, 20.0]];
const SIDE_OPEN: [f32; 4] = [63.0, 20.0, 80.0, 20.0];
const SIDE_SHUT: [f32; 4] = [57.0, 20.0, 80.0, 20.0];
const HUBS: [[f64; 3]; 9] = [
    [-20.0, 0.0, 0.0], [10.0, 0.0, 0.0], [32.0, 0.0, 0.0], [46.0, 0.0, 0.0], [60.0, 0.0, 0.0],
    [20.0, 0.0, 30.0], [60.0, 0.0, 30.0], [60.0, 0.0, 13.0], [-50.0, 0.0, 0.0],
];
const FRONT: [(usize, usize); 5] = [(0, 1), (1, 2), (2, 3), (3, 4), (8, 0)];
const SIDE: [(usize, usize); 4] = [(1, 5), (5, 6), (6, 7), (7, 4)];

#[derive(Clone, Copy)]
struct Setup {
    swbf2: bool,
    enhanced: bool,
    /// The attackers are team 2 and come from the other end of the map.
    mirrored: bool,
    side_door: bool,
    /// The height the planning graph gives the floor, which is at 0.
    drawn: f64,
}

const PLAIN: Setup = Setup { swbf2: false, enhanced: true, mirrored: false, side_door: true, drawn: 0.0 };

impl Setup {
    fn sign(self) -> f64 { if self.mirrored { -1.0 } else { 1.0 } }
    fn attackers(self) -> f64 { if self.mirrored { 2.0 } else { 1.0 } }
    fn place(self, spec: BotSpec) -> BotSpec {
        let s = self.sign();
        BotSpec {
            team: if self.mirrored && spec.team != 0.0 { 3.0 - spec.team } else { spec.team },
            pos: [spec.pos[0] * s, 0.0, spec.pos[2] * s], yaw: spec.yaw + if self.mirrored { std::f64::consts::PI } else { 0.0 }, ..spec
        }
    }
    /// The room, its ways and the enemy's post in it. The bots stand as given for the plain side.
    fn arena(self, bots: &[BotSpec]) -> (Arena, Ref<Post>) {
        let s = self.sign();
        let walls: Vec<_> = ROOM.into_iter().chain([if self.side_door { SIDE_OPEN } else { SIDE_SHUT }])
            .map(|wall| wall.map(|v| v * s as f32)).collect();
        Arena::next_walls(&walls);
        let bots: Vec<_> = bots.iter().map(|&bot| self.place(bot)).collect();
        let hubs = HUBS.map(|[x, y, z]| [x * s, y + self.drawn, z * s]);
        let links: Vec<_> = FRONT.into_iter().chain(SIDE.into_iter().filter(|_| self.side_door)).collect();
        if self.swbf2 { Arena::next_sequel_plan(&hubs, &links, 4.0); }
        let mut arena = battle(self.swbf2, self.enhanced, &bots);
        // Bots pass over a body all their ammunition could not halve: one that is not to fall has an ordinary most.
        for (i, _) in bots.iter().enumerate().filter(|(_, bot)| bot.human) {
            arena.w.sim.store.unit.get_mut(arena.units[i]).unwrap().combat.max_health = 250.0;
        }
        if !self.swbf2 { arena.plan(&hubs, &links, 4.0); }
        let post = add_post(&mut arena, 3.0 - self.attackers(), POST[0] * s, POST[1], REGION);
        (arena, post)
    }
    /// Where a bot stands on the plain side's map.
    fn at(self, arena: &Arena, bot: usize) -> [f64; 2] {
        let p = arena.unit_pos(bot);
        [p[0] * self.sign(), p[2] * self.sign()]
    }
}

fn each_game_and_side(check: impl Fn(Setup)) {
    for swbf2 in [false, true] {
        for mirrored in [false, true] { check(Setup { swbf2, mirrored, ..PLAIN }); }
    }
}

/// `n` soldiers in a column on the usual way, 60 to 80 m from the post.
fn column(n: usize) -> Vec<BotSpec> {
    (0..n).map(|i| soldier(1.0, 2.0 - (i / 2) as f64 * 5.0, (i % 2) as f64 * 3.0 - 1.5)).collect()
}

/// A body that never falls or shoots, in the front door.
fn guard() -> BotSpec { player(2.0, 44.0, 0.0) }

/// Puts a body somewhere else.
fn put(arena: &mut Arena, unit: usize, x: f64, z: f64) {
    let unit = arena.w.sim.store.unit.get_mut(arena.units[unit]).unwrap();
    let UnitBody::Soldier(body) = &mut unit.soldier else { unreachable!() };
    body.position = [x, body.position[1], z];
    (body.previous, body.settled) = (body.position, body.position);
}

/// The battle tells the bots of one character.
fn hook(arena: &mut Arena, bot: usize, op: F4AIHookOp) {
    let character = arena.w.sim.store.battle.characters[bot];
    let character_handle = f4_core::character_handle_in(&mut arena.w.battle, character);
    f3::with_services_in(&mut arena.w, |w, services| {
        native_lifecycle::hook(w, F4AIHook { op, character_handle, ..Default::default() }, services.unwrap());
    });
}

fn tally(arena: &Arena) -> Tally { arena.w.ai.battle().unwrap().runtime.core.objectives.attacks.tally }

fn marching(arena: &Arena, bot: usize) -> Option<Task> {
    arena.w.ai.battle().unwrap().runtime.core.objectives.attacks.marches.iter().find(|m| m.character == bot).map(|m| m.task)
}

/// The bots walk by their own game's route helper.
fn walks_as(setup: Setup, arena: &Arena) {
    let navigation = &arena.w.ai.battle().unwrap().state.navigation;
    assert_eq!(navigation.nav.swbf2.is_some(), setup.swbf2);
    assert_eq!(navigation.sequel_walkers() > 0, setup.swbf2, "swbf2 {}", setup.swbf2);
}

fn in_post(at: [f64; 2]) -> bool { v8math::hypot(at[0] - POST[0], at[1] - POST[1]) < REGION }

/// What a column of attackers did in so many seconds.
#[derive(Debug, Default, PartialEq)]
struct Seen {
    /// Who came into the post by the side door, and when the first did.
    by_side: Vec<usize>,
    first: Option<u32>,
    /// Those of them who crossed the side door on a flank and were still on it when they came in, and how often.
    flankers: Vec<usize>,
    flanks_in: u32,
    /// The fewest left to the held way while others went round.
    fewest_in_front: Option<usize>,
    /// While the first group went round and before one of it was in: ticks, the sum over them of the soldiers who stood
    /// before the front door and fought, and the most ticks in a row that nobody did.
    under_way: u32,
    fighting_at_door: usize,
    longest_lull: u32,
    /// How often a bot was given another post before he reached one.
    switched: usize,
}

/// Whether a step led in through the side door.
fn by_side_door(from: [f64; 2], to: [f64; 2]) -> bool {
    from[1] > 20.0 && to[1] <= 20.0 && (57.0..63.0).contains(&to[0])
}

fn watch(setup: Setup, arena: &mut Arena, post: Ref<Post>, bots: usize, seconds: u32) -> Seen {
    let mut seen = Seen::default();
    let mut side = vec![false; bots];
    let mut sent = vec![true; bots];
    let mut crossed = vec![false; bots];
    let mut lull = 0;
    for tick in 0..seconds * 60 {
        let before: Vec<_> = (0..bots).map(|bot| setup.at(arena, bot)).collect();
        arena.step_one();
        if tick == 60 { walks_as(setup, arena); }
        for bot in 0..bots {
            let at = setup.at(arena, bot);
            side[bot] |= at[1] > 20.0 && at[0] > 50.0;
            if in_post(at) && side[bot] && !seen.by_side.contains(&bot) {
                seen.by_side.push(bot);
                seen.first.get_or_insert(tick / 60);
            }
            let on_flank = marching(arena, bot) == Some(Task::Flank);
            crossed[bot] |= on_flank && by_side_door(before[bot], at);
            if crossed[bot] && in_post(at) {
                // The march ends at the look that finds him inside.
                crossed[bot] = false;
                seen.flanks_in += 1;
                if !seen.flankers.contains(&bot) { seen.flankers.push(bot); }
            }
            crossed[bot] &= on_flank;
            let to = going_to(arena, bot, post);
            seen.switched += usize::from(sent[bot] && !to && !in_post(at));
            sent[bot] = to;
        }
        let round = (0..bots).filter(|&bot| marching(arena, bot) == Some(Task::Flank)).count();
        if round > 0 {
            let front = bots - round;
            seen.fewest_in_front = Some(seen.fewest_in_front.map_or(front, |least| least.min(front)));
            if seen.flanks_in == 0 {
                let fighting = (0..bots).filter(|&bot| {
                    let [x, z] = setup.at(arena, bot);
                    marching(arena, bot) != Some(Task::Flank) && z.abs() < 20.0 && (0.0..44.0).contains(&x)
                        && arena.controller(bot).fsm.state == state::COMBAT
                }).count();
                seen.under_way += 1;
                seen.fighting_at_door += fighting;
                lull = if fighting == 0 { lull + 1 } else { 0 };
                seen.longest_lull = seen.longest_lull.max(lull);
            }
        }
    }
    seen
}

fn check_a_held_door_sends_a_small_group_in_by_the_other_one(setup: Setup) {
    let mut bots = column(8);
    bots.push(guard());
    let (mut arena, post) = setup.arena(&bots);
    for i in 0..8 { send(&mut arena, i, post); }
    arena.activate();
    let seen = watch(setup, &mut arena, post, 8, 70);
    let done = tally(&arena);
    println!("flank swbf2 {} mirrored {}: {seen:?} {done:?}", setup.swbf2, setup.mirrored);
    assert!(done.flanks >= 1 && done.flankers >= 2, "a group was sent round");
    assert!(seen.by_side.len() >= 2 && done.flankers_in >= 2, "and came in by the side door");
    assert!(seen.flankers.len() >= 2, "those sent round crossed it themselves, on their march");
    assert!(done.flankers_in <= seen.flanks_in, "and nobody else is counted as one");
    assert!(seen.fewest_in_front.unwrap() >= 4, "most stay on the held way");
    assert!(seen.fighting_at_door >= 4 * seen.under_way as usize, "and four at a time fight before the front door on average");
    assert!(seen.longest_lull <= 60, "with no pause longer than a second");
    assert_eq!(seen.switched, 0, "nobody turns back for another post on the way");
}

#[test]
fn a_held_door_sends_a_small_group_in_by_the_other_one_and_leaves_the_rest_in_front_2004() {
    for mirrored in [false, true] { check_a_held_door_sends_a_small_group_in_by_the_other_one(Setup { swbf2: false, mirrored, ..PLAIN }); }
}

#[test]
fn a_held_door_sends_a_small_group_in_by_the_other_one_and_leaves_the_rest_in_front_2005() {
    for mirrored in [false, true] { check_a_held_door_sends_a_small_group_in_by_the_other_one(Setup { swbf2: true, mirrored, ..PLAIN }); }
}

#[test]
fn soldiers_flank_and_gather_on_a_deck_the_2004_graph_draws_too_low() {
    // Cloud City's upper deck stands 17 m above its hubs.
    for side_door in [true, false] {
        let setup = Setup { side_door, drawn: -17.0, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let seen = watch(setup, &mut arena, post, 8, 70);
        let done = tally(&arena);
        println!("drawn low, side door {side_door}: {seen:?} {done:?}");
        assert_eq!(done.failed_ways, 0, "they reach each point of the way");
        if side_door {
            assert!(seen.by_side.len() >= 2 && done.flankers_in >= 2);
            assert!(seen.flankers.len() >= 2 && done.flankers_in <= seen.flanks_in);
        } else {
            assert!(done.gathers >= 1 && done.pushes >= 1);
        }
    }
}

fn check_without_lane_search_stays_at_door(swbf2: bool) {
    // The setup itself brings nobody in by the side door: only the decision does.
    for enhanced in [false, true] {
        let setup = Setup { swbf2, enhanced, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        let nav = &mut arena.w.ai.battle_mut().unwrap().state.navigation.nav;
        nav.forget_lanes();
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let seen = watch(setup, &mut arena, post, 8, 70);
        println!("no lanes swbf2 {swbf2} enhanced {enhanced}: {seen:?}");
        assert!(seen.by_side.is_empty());
        assert_eq!(tally(&arena), Tally::default());
    }
}

#[test]
fn the_same_battle_without_the_lane_search_stays_at_the_door_2004() { check_without_lane_search_stays_at_door(false); }

#[test]
fn the_same_battle_without_the_lane_search_stays_at_the_door_2005() { check_without_lane_search_stays_at_door(true); }

#[test]
fn an_unheld_way_is_walked_at_once_and_nobody_goes_round() {
    each_game_and_side(|setup| {
        let (mut arena, post) = setup.arena(&column(6));
        for i in 0..6 { send(&mut arena, i, post); }
        arena.activate();
        let mut first = None;
        for tick in 0..1200 {
            arena.step_one();
            if first.is_none() && (0..6).any(|i| in_post(setup.at(&arena, i))) { first = Some(tick / 60); }
        }
        println!("open swbf2 {} mirrored {}: first in after {first:?} s", setup.swbf2, setup.mirrored);
        assert!(first.is_some_and(|s| s <= 15));
        assert_eq!(tally(&arena), Tally::default());
        // They stay while the meter moves.
        assert!((0..6).filter(|&i| in_post(setup.at(&arena, i))).count() >= 4);
        assert_eq!(count(&arena, 0..6, post), 6);
    });
}

fn check_one_way_in_gather_and_push(setup: Setup) {
    let setup = Setup { side_door: false, ..setup };
    let mut bots = column(3);
    // Three more come up behind them.
    bots.extend((0..3).map(|i| soldier(1.0, -38.0 - f64::from(i) * 4.0, f64::from(i) * 3.0 - 3.0)));
    bots.push(guard());
    let (mut arena, post) = setup.arena(&bots);
    for i in 0..6 { send(&mut arena, i, post); }
    arena.activate();
    let (mut gathered, mut together) = (0, 0);
    for _ in 0..70 * 60 {
        arena.step_one();
        gathered = gathered.max((0..6).filter(|&i| marching(&arena, i) == Some(Task::Gather)).count());
        let pushing: Vec<_> = (0..6).filter(|&i| marching(&arena, i) == Some(Task::Push)).collect();
        let near = pushing.iter().filter(|&&i| setup.at(&arena, i)[0] > 26.0).count();
        together = together.max(near);
    }
    let done = tally(&arena);
    println!("one way swbf2 {} mirrored {}: gathered {gathered}, together at the door {together}, {done:?}", setup.swbf2, setup.mirrored);
    assert_eq!(done.flanks, 0, "there is no other way");
    assert!(done.gathers >= 1 && done.pushes >= 1 && gathered >= 2);
    assert!(together >= 3, "they reach the door together");
}

#[test]
fn with_one_way_in_they_gather_short_of_the_door_and_push_together_2004() {
    for mirrored in [false, true] { check_one_way_in_gather_and_push(Setup { swbf2: false, mirrored, ..PLAIN }); }
}

#[test]
fn with_one_way_in_they_gather_short_of_the_door_and_push_together_2005() {
    for mirrored in [false, true] { check_one_way_in_gather_and_push(Setup { swbf2: true, mirrored, ..PLAIN }); }
}

fn check_flank_that_meets_enemy(swbf2: bool) {
    let setup = Setup { swbf2, ..PLAIN };
    let mut bots = column(8);
    bots.push(guard());
    // The side door is held as well.
    bots.push(player(2.0, 60.0, 17.0));
    let (mut arena, post) = setup.arena(&bots);
    for i in 0..8 { send(&mut arena, i, post); }
    arena.activate();
    let seen = watch(setup, &mut arena, post, 8, 90);
    let done = tally(&arena);
    println!("both held swbf2 {swbf2}: {seen:?} {done:?}");
    assert!(done.gathers >= 1, "with both ways held they gather and push");
    assert!(done.flanks <= 2, "and do not run to and fro between the doors");
}

#[test]
fn a_flank_that_meets_an_enemy_too_does_not_go_that_way_again_at_once_2004() { check_flank_that_meets_enemy(false); }

#[test]
fn a_flank_that_meets_an_enemy_too_does_not_go_that_way_again_at_once_2005() { check_flank_that_meets_enemy(true); }

#[test]
fn those_who_come_by_the_other_way_already_are_not_sent_round_it() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        // Six at the held front door; two whose own way leads by the side door.
        let mut bots = column(6);
        bots.extend([soldier(1.0, 46.0, 36.0), soldier(1.0, 46.0, 39.0)]);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let mut came = [false; 8];
        for _ in 0..40 * 60 {
            arena.step_one();
            assert!((6..8).all(|i| marching(&arena, i) != Some(Task::Flank)), "swbf2 {swbf2}: they are on that way");
            for (i, came) in came.iter_mut().enumerate() { let at = setup.at(&arena, i); *came |= at[0] > 50.0 && at[1] < 19.0; }
        }
        assert!(came[6] && came[7], "swbf2 {swbf2}: and come in by it");
    }
}

#[test]
fn an_enemy_across_the_post_holds_no_way_to_it() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        // They stand 2 m from the post inside the room, and see the enemy in the front door across it.
        let mut bots: Vec<_> = (0..4).map(|i| BotSpec {
            yaw: -std::f64::consts::FRAC_PI_2, ..soldier(1.0, 70.0, f64::from(i) * 1.5 - 2.25)
        }).collect();
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..4 { send(&mut arena, i, post); }
        arena.activate();
        let mut fought = false;
        for _ in 0..30 * 60 {
            arena.step_one();
            fought |= (0..4).any(|i| arena.controller(i).fsm.state == state::COMBAT);
            assert!((0..4).all(|i| marching(&arena, i).is_none()), "swbf2 {swbf2}: nobody is sent out to come in again");
        }
        // A 2004 bot keeps to the capture unless an enemy is nearer than this one.
        assert!(fought || !swbf2, "they fight him");
    }
}

#[test]
fn a_soldier_in_a_fight_leaves_it_to_go_round() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let mut since = [None; 8];
        let (mut checked, mut fighters) = (0, 0);
        for tick in 0..60 * 60u32 {
            let fought: Vec<_> = (0..8).map(|i| arena.controller(i).fsm.state == state::COMBAT).collect();
            arena.step_one();
            for bot in 0..8 {
                if marching(&arena, bot) != Some(Task::Flank) { since[bot] = None; continue; }
                let at: u32 = *since[bot].get_or_insert_with(|| { fighters += usize::from(fought[bot]); tick });
                if tick - at == 30 {
                    checked += 1;
                    assert_eq!(arena.controller(bot).fsm.state, state::OBJECTIVE, "swbf2 {swbf2}: bot {bot} walks half a second on");
                }
            }
        }
        println!("left a fight swbf2 {swbf2}: {fighters} of {checked}");
        assert!(checked >= 2);
    }
}

#[test]
fn a_loss_counts_against_the_post_he_went_for_and_boarding_is_no_loss() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        let (mut arena, post) = setup.arena(&column(4));
        let other = add_post(&mut arena, 2.0, -60.0, 60.0, 8.0);
        for i in 0..4 { send(&mut arena, i, post); }
        arena.activate();
        arena.run(90);
        let lost = |arena: &Arena, post: usize| arena.w.ai.battle().unwrap().runtime.core.objectives.attacks.lost_at(1.0, post);
        // One boards: his soldier lives on in the seat.
        let rider = arena.units[1];
        let store = &mut arena.w.sim.store;
        let lease = store.seat_lease.insert(SeatLease { unit: Some(rider), generation: 1.0, ..Default::default() });
        store.unit.get_mut(rider).unwrap().seat = Some(lease);
        hook(&mut arena, 1, F4AIHookOp::Died);
        assert_eq!(lost(&arena, 0), 0, "swbf2 {swbf2}: he lives");
        // One falls. The post of his next life is drawn before the bots hear of it.
        arena.w.sim.store.unit.get_mut(arena.units[0]).unwrap().alive = false;
        send(&mut arena, 0, other);
        hook(&mut arena, 0, F4AIHookOp::Died);
        assert_eq!((lost(&arena, 0), lost(&arena, 1)), (1, 0), "swbf2 {swbf2}: he fell on his way to the first");
    }
}

fn check_column_all_in_fight_pushes_together(swbf2: bool, nearest: f64) {
    for mirrored in [false, true] {
        let setup = Setup { swbf2, mirrored, side_door: false, ..PLAIN };
        // Side by side and facing the door, so that each sees the guard from the start.
        let mut bots: Vec<_> = (0..6).map(|i| BotSpec {
            yaw: std::f64::consts::FRAC_PI_2, ..soldier(1.0, nearest, f64::from(i) * 1.2 - 3.0)
        }).collect();
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..6 { send(&mut arena, i, post); }
        arena.activate();
        // Nothing is decided before each of them is in the fight.
        let fighting = |arena: &Arena| (0..6).filter(|&i| arena.controller(i).fsm.state == state::COMBAT).count();
        let mut waited = 0;
        while fighting(&arena) < 6 {
            arena.w.ai.battle_mut().unwrap().runtime.core.objectives.attacks.forget();
            arena.step_one();
            waited += 1;
            assert!(waited < 15 * 60, "swbf2 {swbf2}: the whole column gets into the fight, {} did", fighting(&arena));
        }
        assert!((0..6).all(|i| marching(&arena, i).is_none()));
        let (mut began, mut together) = (None, 0);
        let from_post = |arena: &Arena, bot: usize| { let at = setup.at(arena, bot); v8math::hypot(at[0] - POST[0], at[1] - POST[1]) };
        // Each one's running push, where it began, and who of each push came 3 m nearer to the post on it.
        let mut push: [Option<(u32, f64)>; 6] = [None; 6];
        let mut advanced: Vec<(u32, usize)> = Vec::new();
        for tick in 0..60 * 60u32 {
            arena.step_one();
            for (bot, current) in push.iter_mut().enumerate() {
                if marching(&arena, bot) != Some(Task::Push) { *current = None; continue; }
                let away = from_post(&arena, bot);
                let (wave, start) = *current.get_or_insert((tally(&arena).pushes, away));
                if start - away >= 3.0 && !advanced.contains(&(wave, bot)) { advanced.push((wave, bot)); }
            }
            if began.is_none() && (0..6).any(|i| marching(&arena, i).is_some()) { began = Some(tick / 60); }
            together = together.max((0..6).filter(|&i| marching(&arena, i) == Some(Task::Push)).count());
        }
        let done = tally(&arena);
        println!("all engaged swbf2 {swbf2} mirrored {mirrored} from {nearest}: all fought after {waited} ticks, began {began:?} s, {together} pushed, {done:?}");
        assert!(began.is_some_and(|s| s <= 15), "it does not stay there");
        assert_eq!(done.flanks, 0);
        assert!(done.pushes >= 1 && together >= 3, "it pushes together");
        let most = (1..=done.pushes).map(|wave| advanced.iter().filter(|row| row.0 == wave).count()).max();
        println!("came nearer in one push: {most:?} of {advanced:?}");
        assert!(most.unwrap() >= 3, "and gets nearer to the post doing it");
    }
}

#[test]
fn a_column_that_is_all_in_the_fight_breaks_off_and_pushes_together_2004_door() {
    check_column_all_in_fight_pushes_together(false, 28.5);
}

#[test]
fn a_column_that_is_all_in_the_fight_breaks_off_and_pushes_together_2005_door() {
    check_column_all_in_fight_pushes_together(true, 28.5);
}

#[test]
fn a_column_that_is_all_in_the_fight_breaks_off_and_pushes_together_2005_open() {
    check_column_all_in_fight_pushes_together(true, 6.0);
}

#[test]
fn a_push_without_room_to_gather_takes_only_those_about_the_post() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, side_door: false, ..PLAIN };
        // An enemy near enough that nobody falls back to gather, but not so near that he pins them.
        let gap = if swbf2 { 18.0 } else { 12.5 };
        let mut bots: Vec<_> = (0..3).map(|i| BotSpec {
            yaw: std::f64::consts::FRAC_PI_2, ..soldier(1.0, 25.0, f64::from(i) * 2.0 - 2.0)
        }).collect();
        // Two more are on their way to the post from the other end of the map.
        bots.extend([soldier(1.0, -130.0, 0.0), soldier(1.0, -130.0, 3.0)]);
        bots.push(player(2.0, 25.0 + gap, 0.0));
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..5 { send(&mut arena, i, post); }
        arena.activate();
        let away = |arena: &Arena, bot: usize| { let at = setup.at(arena, bot); v8math::hypot(at[0] - POST[0], at[1] - POST[1]) };
        for _ in 0..10 * 60 {
            // He keeps his distance as they move about in the fight.
            let (x, z) = (0..3).map(|i| arena.unit_pos(i)).fold((0.0, 0.0), |sum, p| (sum.0 + p[0] / 3.0, sum.1 + p[2] / 3.0));
            put(&mut arena, 5, x + gap, z);
            arena.step_one();
            if tally(&arena).pushes > 0 { break; }
        }
        let done = tally(&arena);
        println!("no room swbf2 {swbf2}: {done:?}, away {:?}", [0, 1, 2, 3, 4].map(|i| (away(&arena, i), marching(&arena, i))));
        assert_eq!((done.gathers, done.pushes), (0, 1), "swbf2 {swbf2}: they go in from where they are");
        assert!((0..3).filter(|&i| marching(&arena, i) == Some(Task::Push)).count() >= 2);
        for i in 3..5 {
            assert!(away(&arena, i) > 130.0, "swbf2 {swbf2}: he is still far off");
            assert_eq!(marching(&arena, i), None, "swbf2 {swbf2}: and no part of it");
        }
    }
}

#[test]
fn a_gathering_that_nobody_can_leave_is_no_push_thrown_back() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, side_door: false, ..PLAIN };
        let mut bots = column(3);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..3 { send(&mut arena, i, post); }
        arena.activate();
        let (mut unpushed, mut target) = (0, None);
        for _ in 0..60 * 60 {
            target = target.or_else(|| (0..3).find_map(|i| arena.controller(i).target));
            let (gathering, before) = ((0..3).any(|i| marching(&arena, i) == Some(Task::Gather)), tally(&arena));
            for bot in (0..3).filter(|_| gathering) {
                // While some gather, a mission gives each of the three the enemy as a target of his own.
                let orders = &mut arena.controller_mut(bot).commands;
                if can_set_out(orders) { start_attack(orders, target.unwrap()); }
            }
            let thrown = arena.w.ai.battle().unwrap().runtime.core.objectives.attacks.thrown_back_at(1.0, 0);
            arena.step_one();
            let done = tally(&arena);
            let now = arena.w.ai.battle().unwrap().runtime.core.objectives.attacks.thrown_back_at(1.0, 0);
            assert!(now.0 <= thrown.0 || done.pushes > before.pushes, "swbf2 {swbf2}: only a push is thrown back");
            assert!(!now.1 || done.pushes >= 2, "swbf2 {swbf2}: the post is no less wanted without two");
            let gathers = (0..3).any(|i| marching(&arena, i) == Some(Task::Gather));
            unpushed += usize::from(gathering && !gathers && done.pushes == before.pushes);
        }
        println!("gathering for nothing swbf2 {swbf2}: {unpushed} without a push, {:?}", tally(&arena));
        assert!(unpushed >= 1, "swbf2 {swbf2}: a gathering ends with nobody free to go in");
    }
}

#[test]
fn the_trace_tells_a_capture_after_a_flank_came_in_from_one_that_only_had_a_flank() {
    for swbf2 in [false, true] {
        for comes_in in [true, false] {
            let setup = Setup { swbf2, ..PLAIN };
            let mut bots = column(8);
            bots.push(guard());
            let (mut arena, post) = setup.arena(&bots);
            for i in 0..8 { send(&mut arena, i, post); }
            arena.activate();
            let mut trace = AttackTrace::default();
            let mut tick = 0;
            let mut step = |arena: &mut Arena| {
                arena.step_one();
                tick += 1;
                trace.sample(&arena.w, tick);
                assert!(tick < 70 * 60, "swbf2 {swbf2}: a group goes round");
            };
            let on_flank = |arena: &Arena, bot: usize| marching(arena, bot) == Some(Task::Flank);
            while !(0..8).any(|i| on_flank(&arena, i)) { step(&mut arena); }
            if comes_in {
                while !(0..8).any(|i| on_flank(&arena, i) && in_post(setup.at(&arena, i))) { step(&mut arena); }
                let meter = arena.w.sim.store.post.get_mut(post).unwrap();
                (meter.neutralize_time, meter.capture_time) = (1.0, 1.0);
                while arena.w.sim.store.post.get(post).unwrap().team != 1.0 { step(&mut arena); }
            } else {
                // The post falls to their side while the group is still on its way.
                for _ in 0..30 { step(&mut arena); }
                arena.w.sim.store.post.get_mut(post).unwrap().team = 1.0;
            }
            for _ in 0..20 { step(&mut arena); }
            let report = trace.report(&arena.w, "arena");
            println!("{report}");
            let sums = report.lines().find(|line| line.starts_with("attacks arena side 1:")).unwrap();
            let after = u32::from(comes_in);
            let tail = format!(" flanked 1 of_them_taken 1 flank_entry_observed {after} taken_after_observed_flank_entry {after} taken_without_observed_flank_entry {}", 1 - after);
            assert!(sums.ends_with(&tail), "swbf2 {swbf2}: {sums}");
        }
    }
}

#[test]
fn the_trace_follows_attacks_on_posts_that_can_be_taken_only() {
    for swbf2 in [false, true] {
        for region in [true, false] {
            let setup = Setup { swbf2, ..PLAIN };
            let mut bots = column(6);
            bots.push(guard());
            let (mut arena, post) = setup.arena(&bots);
            if !region { close(&mut arena, post); }
            for i in 0..6 { send(&mut arena, i, post); }
            arena.activate();
            let mut trace = AttackTrace::default();
            for tick in 1..=600 {
                arena.step_one();
                trace.sample(&arena.w, tick);
            }
            let report = trace.report(&arena.w, "arena");
            let attacks = report.lines().filter(|line| line.starts_with("attack ")).count();
            assert_eq!(attacks, usize::from(region), "swbf2 {swbf2}, capture region {region}: {report}");
        }
    }
}

/// Take the first post's capture region away: a target to destroy, or a post the mission has shut.
fn close(arena: &mut Arena, post: Ref<Post>) {
    arena.w.sim.store.post.get_mut(post).unwrap().capture = None;
    arena.w.ai.battle_mut().unwrap().state.posts.set_capture(0, None);
}

#[test]
fn a_target_to_destroy_gets_no_attack_plan() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        close(&mut arena, post);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        for _ in 0..30 * 60 {
            arena.step_one();
            assert!((0..8).all(|i| marching(&arena, i).is_none()));
        }
        assert_eq!(arena.w.ai.battle().unwrap().runtime.core.objectives.attacks, Default::default(), "swbf2 {swbf2}");
    }
}

#[test]
fn an_open_post_does_not_draw_the_whole_team() {
    for swbf2 in [false, true] {
        let bots: Vec<_> = (0..12).map(|i| soldier(1.0, f64::from(i % 4) * 3.0 - 4.5, f64::from(i / 4) * 3.0 - 3.0)).collect();
        let mut arena = battle(swbf2, true, &bots);
        let home = add_post(&mut arena, 1.0, 0.0, 0.0, 12.0);
        let near = add_post(&mut arena, 2.0, 50.0, 0.0, 8.0);
        let far = add_post(&mut arena, 2.0, -60.0, 0.0, 8.0);
        for i in 0..12 { send(&mut arena, i, home); }
        arena.activate();
        // Their own post is safe: after a look round each asks for another.
        for _ in 0..900 {
            if count(&arena, 0..12, home) == 0 { break; }
            arena.step_one();
        }
        let (a, b) = (count(&arena, 0..12, near), count(&arena, 0..12, far));
        println!("open posts swbf2 {swbf2}: {a} and {b}");
        assert_eq!(a + b, 12);
        assert!(a >= 3 && b >= 3, "both get an attack");
    }
}

/// A post at the end of its capture meter with an enemy in sight outside it: who of the takers stays.
fn taken(setup: Setup, bots: &[BotSpec], takers: usize) -> (Arena, Ref<Post>) {
    let (mut arena, post) = setup.arena(bots);
    // Another post to go for.
    add_post(&mut arena, 3.0 - setup.attackers(), -60.0 * setup.sign(), 60.0 * setup.sign(), 8.0);
    for i in 0..takers { send(&mut arena, i, post); }
    arena.activate();
    arena.run(150);
    let row = arena.w.sim.store.post.get_mut(post).unwrap();
    (row.neutralize_time, row.capture_time) = (0.5, 0.5);
    for _ in 0..600 {
        if arena.w.sim.store.post.get(post).unwrap().team == setup.attackers() { return (arena, post); }
        arena.step_one();
    }
    panic!("the post is taken");
}

fn takers(n: usize) -> Vec<BotSpec> {
    (0..n).map(|i| soldier(1.0, 57.0 + (i % 4) as f64 * 2.0, (i / 4) as f64 * 2.0 - 2.0)).collect()
}

fn check_taken_post_leaves_cover(setup: Setup) {
    let mut bots = takers(8);
    bots.push(player(2.0, 76.0, 0.0));
    let (mut arena, post) = taken(setup, &bots, 8);
    let cover = if setup.swbf2 { 4 } else { 3 };
    assert_eq!(count(&arena, 0..8, post), cover, "swbf2 {}: the cover alone stays", setup.swbf2);
    let meter = arena.w.sim.store.post.get_mut(post).unwrap();
    (meter.neutralize_time, meter.capture_time) = (1.0e9, 1.0e9);
    let mut fewest = cover;
    for _ in 0..20 * 60 {
        arena.step_one();
        fewest = fewest.min(count(&arena, 0..8, post));
    }
    assert_eq!(fewest, cover, "swbf2 {}: it holds for twenty seconds", setup.swbf2);
    assert_eq!(tally(&arena).covers, 1);
    // Then it goes on too, but for those still in a fight, and they when it ends.
    arena.run(20 * 60);
    let fights = |arena: &Arena, bot: usize| arena.controller(bot).fsm.state == state::COMBAT;
    assert!((0..8).all(|i| !going_to(&arena, i, post) || fights(&arena, i)), "swbf2 {}: only a fight holds one", setup.swbf2);
    arena.w.sim.store.unit.get_mut(arena.units[8]).unwrap().alive = false;
    arena.run(20 * 60);
    assert_eq!(count(&arena, 0..8, post), 0, "swbf2 {}: then it goes on too", setup.swbf2);
}

#[test]
fn those_who_took_a_post_past_an_enemy_leave_a_cover_and_send_the_rest_on_2004() {
    for mirrored in [false, true] { check_taken_post_leaves_cover(Setup { swbf2: false, mirrored, ..PLAIN }); }
}

#[test]
fn those_who_took_a_post_past_an_enemy_leave_a_cover_and_send_the_rest_on_2005() {
    for mirrored in [false, true] { check_taken_post_leaves_cover(Setup { swbf2: true, mirrored, ..PLAIN }); }
}

#[test]
fn a_post_taken_with_no_enemy_about_keeps_nobody() {
    for swbf2 in [false, true] {
        let (arena, post) = taken(Setup { swbf2, ..PLAIN }, &takers(6), 6);
        assert_eq!(count(&arena, 0..6, post), 0, "swbf2 {swbf2}");
        assert_eq!(tally(&arena).covers, 0);
    }
}

#[test]
fn a_soldier_who_takes_no_posts_is_neither_sent_round_nor_counted_as_cover() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        // Six who take no posts, with two soldiers: too few of those to split.
        let mut bots: Vec<_> = column(8).into_iter().enumerate().map(|(i, bot)| BotSpec { mixed: i < 6, ..bot }).collect();
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        for _ in 0..40 * 60 {
            arena.step_one();
            assert!((0..6).all(|i| marching(&arena, i).is_none()));
        }
        assert_eq!(tally(&arena).flanks, 0);

        let mut bots: Vec<_> = takers(6).into_iter().enumerate().map(|(i, bot)| BotSpec { mixed: i < 3, ..bot }).collect();
        bots.push(player(2.0, 76.0, 0.0));
        let (arena, post) = taken(setup, &bots, 6);
        assert_eq!(count(&arena, 0..3, post), 0, "swbf2 {swbf2}: they go on");
        assert_eq!(count(&arena, 3..6, post), 3, "swbf2 {swbf2}: the soldiers stay");
    }
}

#[test]
fn an_order_or_a_new_post_ends_a_flank() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let round = |arena: &Arena| (0..8).find(|&i| marching(arena, i) == Some(Task::Flank));
        let mut waited = 0;
        while round(&arena).is_none() {
            arena.step_one();
            waited += 1;
            assert!(waited < 40 * 60, "swbf2 {swbf2}: a group is sent round");
        }
        let bot = round(&arena).unwrap();
        // A player's order takes him off it.
        let hold = crate::ai::control::controller::SourceGoal::new(crate::ai::control::controller::goal::HOLD);
        arena.controller_mut(bot).commands.overwrite(hold);
        arena.run(65);
        assert_eq!(marching(&arena, bot), None, "swbf2 {swbf2}: the order goes first");
        assert!((0..8).all(|i| i == bot || going_to(&arena, i, post)), "swbf2 {swbf2}: the others go on");
    }
}

fn check_friends_flank_with_side(swbf2: bool) {
    let setup = Setup { swbf2, ..PLAIN };
    let mut bots: Vec<_> = column(8).into_iter().enumerate().map(|(i, bot)| BotSpec { team: if i < 4 { 1.0 } else { 3.0 }, ..bot }).collect();
    bots.push(guard());
    let (mut arena, post) = setup.arena(&bots);
    befriend_locals(&mut arena, 1.0);
    for i in 0..8 { send(&mut arena, i, post); }
    arena.activate();
    let seen = watch(setup, &mut arena, post, 8, 70);
    println!("friends swbf2 {swbf2}: {seen:?} {:?}", tally(&arena));
    assert!(seen.by_side.len() >= 2, "swbf2 {swbf2}: one attack of two teams");
}

#[test]
fn friends_who_take_posts_for_the_same_side_flank_with_it_2004() { check_friends_flank_with_side(false); }

#[test]
fn friends_who_take_posts_for_the_same_side_flank_with_it_2005() { check_friends_flank_with_side(true); }

#[test]
fn classic_soldiers_neither_flank_nor_gather_nor_cover() {
    for swbf2 in [false, true] {
        let setup = Setup { swbf2, enhanced: false, ..PLAIN };
        let mut bots = column(8);
        bots.push(guard());
        let (mut arena, post) = setup.arena(&bots);
        for i in 0..8 { send(&mut arena, i, post); }
        arena.activate();
        let seen = watch(setup, &mut arena, post, 8, 40);
        assert!(seen.by_side.is_empty());
        let core = &arena.w.ai.battle().unwrap().runtime.core;
        assert_eq!(core.objectives.attacks, Default::default());
    }
}

/// The battle's bits after so many seconds, and the most one tick allocated once it was warm.
fn replay(swbf2: bool, enhanced: bool, side_door: bool) -> (Vec<[u8; 8]>, usize, Tally) {
    let setup = Setup { swbf2, enhanced, side_door, ..PLAIN };
    let mut bots = column(8);
    bots.push(guard());
    let (mut arena, post) = setup.arena(&bots);
    // The post's own count of those in it grows when the first comes in, which Classic soldiers here never do.
    arena.w.sim.store.post.get_mut(post).unwrap().counts.set(1.0, 0.0);
    for i in 0..8 { send(&mut arena, i, post); }
    arena.activate();
    arena.run(120);
    let mut most = 0;
    for _ in 0..50 * 60 {
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|c| c.set(true));
        arena.step_one();
        COUNTING.with(|c| c.set(false));
        most = most.max(ALLOCATIONS.with(Cell::get));
    }
    (arena.snapshot_bits(), most, tally(&arena))
}

fn check_attacks_replay_and_allocations(swbf2: bool, side_door: bool) {
    let (bits, most, done) = replay(swbf2, true, side_door);
    assert_eq!((bits, most, done), replay(swbf2, true, side_door));
    assert!(done.flanks + done.gathers > 0);
    let (_, classic, _) = replay(swbf2, false, side_door);
    println!("allocations swbf2 {swbf2} side door {side_door}: Enhanced {most}, Classic {classic}");
    assert!(most <= classic.max(1), "swbf2 {swbf2}: {most} against {classic}");
}

#[test]
fn attacks_replay_bit_for_bit_and_allocate_nothing_of_their_own_2004_front_only() {
    check_attacks_replay_and_allocations(false, false);
}

#[test]
fn attacks_replay_bit_for_bit_and_allocate_nothing_of_their_own_2004_side_door() {
    check_attacks_replay_and_allocations(false, true);
}

#[test]
fn attacks_replay_bit_for_bit_and_allocate_nothing_of_their_own_2005_front_only() {
    check_attacks_replay_and_allocations(true, false);
}

#[test]
fn attacks_replay_bit_for_bit_and_allocate_nothing_of_their_own_2005_side_door() {
    check_attacks_replay_and_allocations(true, true);
}
