//! The 2005 medals inside a battle world: who holds a bonus, what it gives, when counting stops,
//! and what a network battle takes from a player's preferences.

use super::*;
use crate::battle::rules::awards::{
    credit_soldier_medal, Credit, MedalCareer, GUARDIAN_DEFENSE, MEDALS, WAR_HERO_OFFENSE,
};
use crate::combat::powers::LifeKey;
use crate::units::infantry::contact::Weapon;

/// The arena's first living soldier of `team`, made a person (or a bot).
fn member(w: &mut Root, team: f64, human: bool) -> (Ref<Unit>, Ref<Character>) {
    let (unit, character) = w.sim.store.unit.iter()
        .find(|(_, u)| u.team == team && u.alive && !u.dead && !u.removed && u.character.is_some())
        .map(|(r, u)| (r, u.character.unwrap()))
        .unwrap();
    w.sim.store.character.get_mut(character).unwrap().human = human;
    w.sim.store.unit.get_mut(unit).unwrap().human = human;
    (unit, character)
}

/// The damage a soldier deals and takes, as multiples.
fn scales(w: &Root, unit: Ref<Unit>) -> (f64, f64) {
    let life = LifeKey::of(unit, w.sim.store.unit.get(unit).unwrap());
    let effects = &w.combat.power_effects;
    (effects.damage_scale(Some(life), None), effects.damage_scale(None, Some(life)))
}

fn rules(w: &mut Root) -> &mut crate::battle::rules::events::EventDriven {
    crate::battle::f4_tail::event_rules_mut(w).unwrap()
}

fn tally(w: &Root, who: Ref<Character>) -> Option<crate::battle::rules::awards::PlayerTally> {
    w.event_rules().unwrap().player_tallies().iter().find(|t| t.character == who).copied()
}

#[test]
fn a_legendary_career_buffs_its_player_and_never_a_bot() {
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let (bot, bc) = member(&mut w, 2., false);
    let r = rules(&mut w);
    r.set_medal_career(MedalCareer::Career([64; MEDALS]));
    // A row for each, as a flag captured or a hero's points make one.
    r.credit_life_points(bc, 0);
    r.credit_life_points(pc, 0);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!((tally(&w, pc).unwrap().bonus, tally(&w, bc).unwrap().bonus), (0x1ff, 0));
    assert_eq!(scales(&w, player), (WAR_HERO_OFFENSE, GUARDIAN_DEFENSE));
    assert_eq!(scales(&w, bot), (1., 1.));
}

#[test]
fn a_bonus_lost_at_death_leaves_the_next_life_unbuffed() {
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    // War Hero (36 points) in a network battle: the damage bonus at once.
    rules(&mut w).set_medal_career(MedalCareer::Network);
    rules(&mut w).credit_life_points(pc, 36);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(scales(&w, player).0, WAR_HERO_OFFENSE);
    // Past the grace the bonus goes at death; the same body's next life starts without the buff.
    for _ in 0..crate::battle::rules::awards::BONUS_GRACE_TICKS {
        tick_world(&mut w, 1. / 60.);
    }
    w.battle.rule_events.as_mut().unwrap().push(crate::battle::rules::events::Event::MissionSoldierKilled {
        victim: pc, victim_team: 1, human: true, hero: false, credit: None, death: Default::default(),
    });
    tick_world(&mut w, 1. / 60.);
    assert_eq!(tally(&w, pc).unwrap().bonus, 0);
    let unit = w.sim.store.unit.get_mut(player).unwrap();
    unit.generation += 1.;
    (unit.alive, unit.combat.dead) = (true, false);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(scales(&w, player), (1., 1.));
}

#[test]
fn every_medal_stops_counting_when_the_boards_freeze() {
    let mut w = combat_arena();
    let (_, pc) = member(&mut w, 1., true);
    let pistol = crate::combat::module::test_weapon(&mut w.combat, &[("ScoreForMedalsType", 0.)]);
    let kill = |w: &mut Root| {
        let credit = Credit { character: Some(pc), team: 1, human: true };
        credit_soldier_medal(w, credit, 2, Some((Some(Weapon::RangedClass(pistol)), false)));
    };
    // Decided but not yet shown: kills count as points do.
    w.sim.store.battle.over = true;
    kill(&mut w);
    assert_eq!(tally(&w, pc).map(|t| t.progress[0]), Some(1));
    // From the frozen boards on nothing counts.
    w.sim.store.battle.game_over = true;
    kill(&mut w);
    assert_eq!(tally(&w, pc).map(|t| t.progress[0]), Some(1));
}

#[test]
fn a_network_battle_ignores_the_career_a_player_sends() {
    use crate::abi::context::Context;
    let career = Some([64; MEDALS]);
    let (files, options, selection) = flat_files(FlatMission::invented(), 23, false);
    let context = Context::new();
    let preferences = crate::world::admit::mission::MissionPreferences { career, ..Default::default() };
    context.world_network_mission_content(&files, &options, &selection, preferences).unwrap();
    context.owned(|w| assert_eq!(w.event_rules().unwrap().medal_career(), MedalCareer::Network)).unwrap();
    // Instant Action takes it.
    let (files, options, selection) = flat_files(FlatMission::invented(), 23, false);
    let mut world = Root::new();
    crate::world::admit::mission::admit_developer_mission(&mut world, &files, &options, &selection,
        crate::world::admit::mission::MissionPreferences { career, ..Default::default() }).unwrap();
    assert_eq!(world.event_rules().unwrap().medal_career(), MedalCareer::Career([64; MEDALS]));
}

// Review of c9/stats, finding 4: no cap on how many holders are buffed.
#[test]
fn a_holder_past_the_sixty_fourth_row_is_buffed_too() {
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let r = rules(&mut w);
    r.set_medal_career(MedalCareer::Career([64; MEDALS]));
    for slot in 0..64 {
        r.credit_life_points(Ref::new(10_000 + slot, 1), 0);
    }
    r.credit_life_points(pc, 0);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(scales(&w, player), (WAR_HERO_OFFENSE, GUARDIAN_DEFENSE));
}

// Review of c9/stats, finding 8: the medal's buff and a power's share one slot. The game sets the
// slot to the medal's value every frame while the bonus is held, so a power's shorter buff on that
// soldier gives way to it.
#[test]
fn a_held_medal_buff_outlasts_a_power_buff_on_the_same_soldier() {
    use crate::combat::powers::Buff;
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let life = LifeKey::of(player, w.sim.store.unit.get(player).unwrap());
    w.combat.power_effects.reserve(player.slot as usize + 1);
    w.combat.power_effects.give(life, Some(Buff { seconds: 10., value: 2. }), Some(Buff { seconds: 10., value: 0.25 }), None);
    assert_eq!(scales(&w, player), (2., 0.25));
    rules(&mut w).set_medal_career(MedalCareer::Network);
    rules(&mut w).credit_life_points(pc, 36);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    // 36 points: War Hero's damage and Guardian's defense (earned at 24) replace the power's.
    assert_eq!(scales(&w, player), (WAR_HERO_OFFENSE, GUARDIAN_DEFENSE));
    // A power given while the medal is held does not take the slot from it.
    w.combat.power_effects.give(life, Some(Buff { seconds: 20., value: 3. }), None, None);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(scales(&w, player).0, WAR_HERO_OFFENSE);
}

// Endurance's bonus reaches the soldier's movement step on the server: a person's, never a bot's.
#[test]
fn endurance_steps_a_persons_soldier_and_never_a_bots() {
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let (bot, bc) = member(&mut w, 2., false);
    let endurance = |w: &Root, unit: Ref<Unit>| w.units.infantry.as_ref().unwrap().endurance(unit.slot);
    assert_eq!((endurance(&w, player), endurance(&w, bot)), (Some(false), Some(false)));
    let r = rules(&mut w);
    r.set_medal_career(MedalCareer::Network);
    r.credit_life_points(pc, 12);
    r.credit_life_points(bc, 12);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(tally(&w, pc).unwrap().bonus, 1 << 6);
    assert_eq!((endurance(&w, player), endurance(&w, bot)), (Some(true), Some(false)));
}

// Demolition: four enemy vehicles destroyed by rounds of a rocket launcher (medal type 2) landing
// on a weak spot; a round off the weak spots, a friendly vehicle or a soldier killed with the same
// launcher counts nothing toward it.
#[test]
fn demolition_counts_critical_rocket_kills_of_enemy_vehicles_only() {
    let mut w = combat_arena();
    let (_, pc) = member(&mut w, 1., true);
    let launcher = crate::combat::module::test_weapon(&mut w.combat, &[("ScoreForMedalsType", 2.)]);
    let credit = Credit { character: Some(pc), team: 1, human: true };
    let demolition = |w: &Root| tally(w, pc).map_or((0, 0), |t| (t.progress[2], t.medals[2]));
    crate::battle::rules::awards::credit_vehicle_medal(&mut w, credit, 2, launcher, false);
    crate::battle::rules::awards::credit_vehicle_medal(&mut w, credit, 1, launcher, true);
    credit_soldier_medal(&mut w, credit, 2, Some((Some(Weapon::RangedClass(launcher)), true)));
    assert_eq!(demolition(&w), (0, 0));
    for _ in 0..4 {
        crate::battle::rules::awards::credit_vehicle_medal(&mut w, credit, 2, launcher, true);
    }
    assert_eq!(demolition(&w), (4, 1));
}

#[test]
fn an_appended_award_weapon_extends_random_bindings_and_draws_without_panicking() {
    let mut w = combat_arena();
    let (player, _) = member(&mut w, 1., true);
    let award = crate::combat::module::test_weapon(&mut w.combat, &[("MedalsTypeToUnlock", 2.)]);
    let mut want: Vec<_> = w.sim.store.unit.get(player).unwrap().combat.weapons.iter().map(|w| w.def).collect();
    let start = want.len();
    want.push(award);
    let defs = crate::combat::module::defs_ref(&w.combat);
    assert!(crate::combat::combat::rearm(&mut w.sim.store.unit.get_mut(player).unwrap().combat, &want, &defs.weapons));
    crate::units::f3::sync_rearmed_in(&mut w, player);
    let draw = crate::units::f3::random_draw_in(&mut w.units, player, Some(start as u32));
    assert!((0.0..1.0).contains(&draw));
}

#[test]
fn an_award_weapon_takes_its_random_flag_from_the_weapon_stream_not_combat() {
    use crate::units::f3;
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let award = crate::combat::module::test_weapon(&mut w.combat, &[("MedalsTypeToUnlock", 2.)]);
    let metadata = {
        let u = w.sim.store.unit.get(player).unwrap();
        F3Metadata {
            character: Some(pc), controller: u.controller, team: u.team, life: u.generation,
            human: true, network_human: u.network_human, hero: u.hero,
        }
    };
    let original: Vec<_> = w.sim.store.unit.get(player).unwrap().combat.weapons.iter().map(|w| w.def).collect();
    let mut appended = original.clone();
    appended.push(award);

    // Case 1: combat stream bound (0), weapon stream unbound (NO_RANDOM_STREAM).
    // A new award weapon must not inherit combat's random flag; drawing if random must never fail f3.
    f3::bind_native_life_in(&mut w, player, &metadata, 0, NO_RANDOM_STREAM);
    let defs = crate::combat::module::defs_ref(&w.combat);
    assert!(crate::combat::combat::rearm(&mut w.sim.store.unit.get_mut(player).unwrap().combat, &appended, &defs.weapons));
    f3::sync_rearmed_in(&mut w, player);
    let new_idx = w.sim.store.unit.get(player).unwrap().combat.weapons.len() - 1;
    let new_random = w.sim.store.unit.get(player).unwrap().combat.weapons[new_idx].random;
    if new_random {
        let _ = f3::random_draw_in(&mut w.units, player, Some(new_idx as u32));
    }
    assert!(!new_random, "award weapon must not set random=true when weapon stream is NO_RANDOM_STREAM");
    assert!(!f3::failed_in(&w.units), "unit service failure flag must stay clear");

    // Case 2: combat stream unbound (NO_RANDOM_STREAM), weapon stream bound (0).
    // Reverting and re-arming with the award weapon must set random=true from the weapon stream.
    let defs = crate::combat::module::defs_ref(&w.combat);
    assert!(crate::combat::combat::rearm(&mut w.sim.store.unit.get_mut(player).unwrap().combat, &original, &defs.weapons));
    f3::bind_native_life_in(&mut w, player, &metadata, NO_RANDOM_STREAM, 0);
    let defs = crate::combat::module::defs_ref(&w.combat);
    assert!(crate::combat::combat::rearm(&mut w.sim.store.unit.get_mut(player).unwrap().combat, &appended, &defs.weapons));
    f3::sync_rearmed_in(&mut w, player);
    let new_idx = w.sim.store.unit.get(player).unwrap().combat.weapons.len() - 1;
    assert!(w.sim.store.unit.get(player).unwrap().combat.weapons[new_idx].random);
    let draw = f3::random_draw_in(&mut w.units, player, Some(new_idx as u32));
    assert!((0.0..1.0).contains(&draw));
    assert!(!f3::failed_in(&w.units));
}
