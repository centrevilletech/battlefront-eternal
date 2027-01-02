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
fn a_pilots_friendly_kill_costs_one_kill_and_two_points_without_advancing_awards() {
    use crate::battle::{rules::hero_award, spawning::mission::Waves, stats};
    use crate::players::owner::Player;
    use crate::world::lobby;

    let mut w = synthetic_world();
    let (pilot, pc) = spawn_soldier(&mut w, 2., true);
    let (ally, ac) = spawn_soldier(&mut w, 2., false);
    let (enemy, ec) = spawn_soldier(&mut w, 1., false);
    w.sim.store.unit.get_mut(pilot).unwrap().human = true;
    let hull = f4_tail::rule_tests::crewed_hull(&mut w, pilot);
    w.sim.store.vehicle.get_mut(hull).unwrap().flying = true;
    let seat = w.sim.store.unit.get(pilot).unwrap().seat.unwrap();
    w.sim.store.seat_lease.get_mut(seat).unwrap().team = 2.;
    f3::set_friendly_fire_for_test_in(&mut w.units, true);
    admit_test_script(&mut w, probe_chain("pilot", FIXTURE_RNG_DET), ScriptRulesConfig::strict(31), "con", None, Vec::new());
    w.sim.store.spawning.characters.extend([pc, ac, ec]);
    let mut waves = Waves::new(10., 0.5, false, &Default::default());
    waves.tracks_match_points = true;
    rules(&mut w).waves = Some(waves);
    hero_award::advance(&mut w);

    let mut player = Player::new(0, 0., 1);
    player.character = f4_core::character_handle_in(&mut w.battle, pc);
    let id = w.input.players.admit(player).unwrap() as u32;
    let key = F3UnitKey::of(pilot, w.sim.store.unit.get(pilot).unwrap());
    let owner = crate::combat::owners::capture(&mut w.sim.store, &key).unwrap();
    let points = |w: &Root| w.event_rules().unwrap().personal_points().iter().find(|p| p.character == pc).unwrap().points;
    let crew_kills = |w: &Root| {
        let mut seen = None;
        w.crew_kills(|_, slot, kills, _| if slot == pc.slot { seen = Some(kills) });
        seen.unwrap()
    };

    damage_kill_soldier(&mut w, ally, Attacker::OwnerSnapshot(owner));
    hero_award::advance(&mut w);
    assert_eq!(w.sim.store.character.get(ac).unwrap().deaths, 1.);
    let c = w.sim.store.character.get_mut(pc).unwrap();
    assert_eq!((c.kills, c.team_kills, c.net_kills()), (1., 1., -1.));
    let slot = &stats::record_of(c).slots[1];
    assert_eq!((slot.team_kills, slot.life_kills_best, slot.spree), (1., 0., 0.));
    assert_eq!((crew_kills(&w), w.team_census()[2].kills), (0., 0));
    assert_eq!(points(&w), -2);
    assert_eq!(tally(&w, pc).unwrap().progress, [0; MEDALS]);
    let mut displayed = None;
    w.roster_sight(|row| if row.human { displayed = Some(row.kills) });
    assert_eq!(displayed, Some(-1));
    assert_eq!(lobby::player_net_kills(&w, id), Some((0, -1)));
    let board = lobby::board_body("match", &lobby::table(&w, 1), |_| None);
    assert_eq!(board["rows"][0][3], -1);

    damage_kill_soldier(&mut w, enemy, Attacker::OwnerSnapshot(owner));
    hero_award::advance(&mut w);
    assert_eq!(lobby::player_net_kills(&w, id), Some((0, 0)));
    assert_eq!((crew_kills(&w), w.team_census()[2].kills), (1., 1));
    assert_eq!((points(&w), tally(&w, pc).unwrap().progress[6]), (-1, 1));
    let slot = &stats::record_of(w.sim.store.character.get_mut(pc).unwrap()).slots[1];
    assert_eq!((slot.team_kills, slot.life_kills_best), (1., 1.));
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
fn published_buffs_follow_the_same_life_and_timers_as_damage_and_regeneration() {
    use crate::combat::powers::{finish_tick_in, Buff};
    use crate::wire::{stagger::Stagger, store_world::buffs};
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let (ally, _) = member(&mut w, 2., false);
    let life = |r| LifeKey::of(r, w.sim.store.unit.get(r).unwrap());
    let (holder, recipient) = (life(player), life(ally));
    let mut stage = Stagger::new();
    let mut shown = |w: &Root, tick| {
        stage.begin();
        buffs::take(tick, 1., &w.sim.store, &w.combat.power_effects, &mut stage).unwrap();
        let mut rows = Vec::new();
        for field in stage.world() {
            assert_eq!(field.schema, f64::from(buffs::SCHEMA));
            for (index, generation, mask) in buffs::read(field.id as u32, &field.payload).unwrap() {
                rows.push(((field.id as usize * buffs::PAGE + index) as u32, generation, mask));
            }
        }
        rows
    };
    assert!(shown(&w, 1.).is_empty());
    rules(&mut w).set_medal_career(MedalCareer::Network);
    rules(&mut w).credit_life_points(pc, 36);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(scales(&w, player), (1.5, 0.5));
    let medals = (holder.slot, holder.life as u32, 3);
    assert_eq!(shown(&w, 2.), [medals]);

    // Another soldier has a timed damage bonus and a shorter heal.
    let unit = w.sim.store.unit.get_mut(ally).unwrap();
    unit.combat.health = unit.combat.max_health - 10.;
    let health = unit.combat.health;
    w.combat.power_effects.reserve(ally.slot as usize + 1);
    assert!(w.combat.power_effects.give(recipient, Some(Buff { seconds: 1., value: 2. }), None,
        Some(Buff { seconds: 0.5, value: 8. })));
    finish_tick_in(&mut w, 0.25);
    assert_eq!(w.sim.store.unit.get(ally).unwrap().combat.health, health + 2.);
    assert_eq!(scales(&w, ally), (2., 1.));
    assert!(shown(&w, 3.).contains(&(recipient.slot, recipient.life as u32, 5)));
    finish_tick_in(&mut w, 0.25);
    assert!(shown(&w, 4.).contains(&(recipient.slot, recipient.life as u32, 1)));
    finish_tick_in(&mut w, 0.5);
    assert_eq!(scales(&w, ally), (1., 1.));
    assert_eq!(shown(&w, 5.), [medals]);
    let unit = w.sim.store.unit.get_mut(player).unwrap();
    unit.combat.dead = true;
    assert!(shown(&w, 6.).is_empty());
    let unit = w.sim.store.unit.get_mut(player).unwrap();
    unit.combat.dead = false;
    unit.generation += 1.;
    assert!(shown(&w, 7.).is_empty(), "the old life still has an effect row");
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
fn a_weapon_medal_counts_only_enemy_kills_before_the_boards_freeze() {
    let mut w = combat_arena();
    let (_, pc) = member(&mut w, 1., true);
    let pistol = crate::combat::module::test_weapon(&mut w.combat, &[("ScoreForMedalsType", 0.)]);
    let kill = |w: &mut Root, victim_team| {
        let credit = Credit { character: Some(pc), team: 1, human: true };
        credit_soldier_medal(w, credit, victim_team, Some((Some(Weapon::RangedClass(pistol)), false)));
    };
    kill(&mut w, 1);
    assert_eq!(tally(&w, pc).map_or(0, |t| t.progress[0]), 0);
    // Decided but not yet shown: kills count as points do.
    w.sim.store.battle.over = true;
    kill(&mut w, 2);
    assert_eq!(tally(&w, pc).map(|t| t.progress[0]), Some(1));
    // From the frozen boards on nothing counts.
    w.sim.store.battle.game_over = true;
    kill(&mut w, 2);
    assert_eq!(tally(&w, pc).map(|t| t.progress[0]), Some(1));
}

#[test]
fn battle_options_control_hero_candidates_and_medal_inventory_at_admission() {
    use crate::abi::context::Context;
    use crate::battle::rules::{awards::medal_arsenals, hero_award::{self, HeroSettings, HeroUnlock}};
    use crate::gen::SpawnClass;
    use crate::world::admit::mission::{admit_developer_mission, MissionPreferences};
    use bfe_content::files::Files;
    use serde_json::json;

    let (mut files, options, selection) = flat_files(FlatMission::invented(), 23, false);
    // Add a replacement for the arena rifle unlocked by a Frenzy medal.
    let path = "sides/rep/units.json";
    let mut side: serde_json::Value = serde_json::from_slice(&files.read(path).unwrap()).unwrap();
    for class in side["units"].as_object_mut().unwrap().values_mut() {
        let mut award = class["weapons"][0].clone();
        award["class"] = crate::test_json(r#""arena_prize""#);
        award["MedalsTypeToUnlock"] = json!(1);
        class["weapons"][0]["MedalsTypeToLock"] = json!(1);
        class["weapons"].as_array_mut().unwrap().push(award);
    }
    files.insert(path, serde_json::to_vec(&side).unwrap());
    let mut digests = Vec::new();
    for (ai, weapons) in [(true, false), (false, true)] {
        let toggle = |on| if on { "on" } else { "off" };
        let choices = json!({"ai-heroes":toggle(ai), "award-weapons":toggle(weapons)});
        let doc = json!({"order":["host","local"],"mods":{
            "host":{"serverScope":true,"server":choices,"choices":choices},
            "local":{"choices":{"ai-heroes":toggle(!ai),"award-weapons":toggle(!weapons)}}}});
        files.insert("mod-options.json", serde_json::to_vec(&doc).unwrap());
        let preferences = MissionPreferences {
            heroes: Some(HeroSettings { unlock: HeroUnlock::Points(0), ..Default::default() }),
            career: Some([64; MEDALS]), ..Default::default()
        };
        let check = |w: &mut Root| {
            // Supply the synthetic arena's team with one award class. The regular
            // hero page still governs class availability independent of bot eligibility.
            let champion = w.sim.strings.intern_str("rep_champion");
            w.sim.store.spawning.heroes = true;
            let team = &mut w.sim.store.spawning.teams[1];
            team.classes.push(SpawnClass { name: champion, hero: true, ..Default::default() });
            let members = team.characters.clone();
            for &r in &members {
                w.sim.store.character.get_mut(r).unwrap().human = false;
            }
            hero_award::advance(w);
            let has_hero = |w: &Root| members.iter().any(|&r| w.sim.store.character.get(r).unwrap().class_name == Some(champion));
            assert_eq!(has_hero(w), ai);
            if !ai {
                let human = members[0];
                w.sim.store.character.get_mut(human).unwrap().human = true;
                hero_award::advance(w);
                assert!(hero_award::offered_class(w, human).is_some(), "a human can still take the hero");
            }
            let (body, player) = spawn_soldier(w, 1., true);
            let class = w.sim.store.unit.get(body).unwrap().class_def;
            let defs = crate::combat::module::defs_ref(&w.combat);
            let base = defs.loadout(class).to_vec();
            let award = defs.awards(class).to_vec();
            assert_eq!((base.len(), award.len()), (1, 1));
            let combat = &mut w.sim.store.unit.get_mut(body).unwrap().combat;
            crate::combat::weapons::arm_into(&base, &defs.weapons, true, &mut combat.weapons);
            let r = rules(w);
            for _ in 0..12 { r.credit_medal(player, 1, true, false, 0, false); }
            r.refresh_medal_bonuses();
            assert_ne!(tally(w, player).unwrap().bonus & 2, 0);
            medal_arsenals(w);
            assert_eq!(w.armed_weapon_defs(body), if weapons { award } else { base });
        };
        let mut world = Root::new();
        let (_, journal, _) = admit_developer_mission(&mut world, &files, &options, &selection, preferences).unwrap();
        check(&mut world);
        digests.push(journal.resources.admission_digest.clone());
        let mut local = doc;
        local["mods"]["local"]["choices"] = crate::test_json(r#"{"hero-voice-over":"off", "custom-map-color":"on", "award-effects":"off"}"#);
        files.insert("mod-options.json", serde_json::to_vec(&local).unwrap());
        let (_, other, _) = admit_developer_mission(&mut Root::new(), &files, &options, &selection, preferences).unwrap();
        assert_eq!(other.resources.admission_digest, journal.resources.admission_digest);
        let context = Context::new();
        let conflicting = MissionPreferences { disable_award_weapons: Some(weapons), ..preferences };
        context.world_network_mission_content(&files, &options, &selection, conflicting).unwrap();
        context.owned(check).unwrap();
    }
    assert_ne!(digests[0], digests[1]);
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

// No cap on how many holders are buffed.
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

// The medal's buff and a power's share one slot. The game sets the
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

/// Real-round Demolition test: fires real rocket rounds through `ordnance::Cx`
/// into enemy vehicle hulls with weak spots and wreck explosions.
/// - Direct weak-spot kill credits Demolition once; its wreck blast killing a nearby hull does not.
/// - Weak-spot hit finished by the rocket's own impact blast credits Demolition once; its wreck blast does not.
/// - Non-weak-spot hit (even if killed by direct + blast) never credits Demolition.
#[test]
fn real_rocket_rounds_credit_demolition_on_direct_and_blast_finish_never_wreck_blast() {
    use crate::ordnance::{self, defs::{Field, OrdnanceDef}, module as ord};
    use crate::vehicles::module::{self as fleet, f2};

    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let collision_world = crate::units::f3::collision_world_in(&w.units);

    // Equip the player with a rocket launcher (ScoreForMedalsType = 2) on channel 0.
    let launcher = crate::combat::module::test_weapon(&mut w.combat, &[("channel", 0.), ("ScoreForMedalsType", 2.)]);
    {
        let defs = crate::combat::module::defs_ref(&w.combat);
        assert!(crate::combat::combat::rearm(&mut w.sim.store.unit.get_mut(player).unwrap().combat, &[launcher], &defs.weapons));
        w.sim.store.unit.get_mut(player).unwrap().combat.selected = [0., 0.];
    }
    crate::units::f3::sync_rearmed_in(&mut w, player);

    // Enable friendly fire so Hull A's team-2 wreck blast can destroy nearby team-2 Hull B.
    f3::set_friendly_fire_for_test_in(&mut w.units, true);

    // Register two explosions (ids 20 and 21):
    // - Explosion 20: vehicle wreck blast (500 dmg, inner 10 m, outer 12 m)
    // - Explosion 21: rocket impact blast (80 dmg, inner 2 m, outer 2.5 m)
    let register_explosion = |w: &mut Root, id: u32, damage: f64, inner: f64, outer: f64| {
        let fields = ["Damage", "DamageRadiusInner", "DamageRadiusOuter"].map(|n| w.sim.strings.intern_str(n));
        w.sim.calls.result(11, |r, _| {
            r.copy_from_slice(&[7., 3., fields[0].0 as f64, 4., damage, fields[1].0 as f64, 4., inner, fields[2].0 as f64, 4., outer]);
        });
        crate::combat::module::cmb_explosion_in(w, id);
        w.sim.calls.result(F3BlastBinding::WORDS, |r, h| F3BlastBinding { explosion: id, combat: id }.put(r, h));
        f3::f3_blast_binding_in(w);
    };
    register_explosion(&mut w, 20, 500.0, 10.0, 12.0);
    register_explosion(&mut w, 21, 80.0, 2.0, 2.5);

    // Register two missile ordnance defs (ids 10 and 11, avoiding arena's base defs):
    // - Ord 10: direct-kill rocket (damage 100, no impact blast)
    // - Ord 11: blast-finish rocket (direct damage 40 + impact blast Explosion 21 of 80 dmg)
    let register_rocket = |w: &mut Root, id: u32, damage: f64, impact_blast: Option<u32>| {
        let mut words = vec![0.0; OrdnanceDef::FIELDS.len() * 2];
        let set_field = |words: &mut [f64], strings: &mut crate::store::Strings, name: &str, f: Field| {
            let idx = OrdnanceDef::FIELDS.iter().position(|x| *x == name).unwrap();
            let (tag, val) = ord::field_words(&f, strings);
            words[2 * idx] = tag as f64;
            words[2 * idx + 1] = val;
        };
        set_field(&mut words, &mut w.sim.strings, "base", Field::Str("missile".into()));
        set_field(&mut words, &mut w.sim.strings, "Velocity", Field::Num(120.0));
        set_field(&mut words, &mut w.sim.strings, "LifeSpan", Field::Num(2.0));
        set_field(&mut words, &mut w.sim.strings, "Damage", Field::Num(damage));
        if let Some(exp) = impact_blast {
            set_field(&mut words, &mut w.sim.strings, "ExplosionImpact", Field::Explosion(DefId(exp)));
        }
        w.sim.calls.result(words.len(), |r, _| r.copy_from_slice(&words));
        ord::ord_def_in(w, id);
        w.sim.calls.result(F3HitPolicy::WORDS, |r, h| F3HitPolicy {
            ordnance: DefId(id), damage, person: 1., animal: 1., droid: 1., vehicle: 1., building: 1., shield: 1.,
        }.put(r, h));
        f3::f3_hit_policy_in(w);
    };
    register_rocket(&mut w, 10, 100.0, None);
    register_rocket(&mut w, 11, 40.0, Some(21));

    // Register a vehicle class "target_tank" with a weak spot on its front face at local [0, 1, -1.5] (scale 2.0).
    let class_name = w.sim.strings.intern_str("target_tank");
    let class_json = w.sim.strings.intern_str(
        r#"{"explosion":"wreck","hitLocations":[{"kind":0,"size":[1.0,0.8,0.6],"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,-1.5,1],"scale":2.0}]}"#,
    );
    fleet::veh_class_in(&mut w, class_name.0, class_json.0, 0.0);
    let pack = br#"{"models":{"frame":{"parts":[],"bones":[]}},"collision":{"frame":{}},"classes":{"target_tank":{"model":"frame","seats":[{}]}}}"#;
    let bytes = fleet::veh_bytes_in(&mut w, (pack.len().next_multiple_of(4)) as u32).unwrap();
    bytes[..pack.len()].copy_from_slice(pack);
    assert_eq!(fleet::veh_pack_in(&mut w, pack.len() as u32, 0, 0, 0), 1);

    // Initialize vehicle fleet pads and a 2x4x2 collision box mesh for enemy hulls.
    let pads = w.sim.strings.intern_str("[{},{},{},{},{}]");
    for _ in 0..5 {
        w.sim.store.vehicles.slots.push(SpawnSlot::default());
    }
    f2::f2_init_in(&mut w, pads.0, 0.0, 0.0);

    // Build a 12-triangle box tree [-1.5..1.5, 0..4, -1.5..1.5] for hull collision.
    let box_pos: Vec<f32> = vec![
        -1.5, 0.0, -1.5,  1.5, 0.0, -1.5,  1.5, 4.0, -1.5, -1.5, 4.0, -1.5,
        -1.5, 0.0,  1.5,  1.5, 0.0,  1.5,  1.5, 4.0,  1.5, -1.5, 4.0,  1.5,
    ];
    let box_idx: Vec<u32> = vec![
        0, 1, 2, 0, 2, 3,  4, 6, 5, 4, 7, 6,
        0, 4, 5, 0, 5, 1,  2, 6, 7, 2, 7, 3,
        0, 3, 7, 0, 7, 4,  1, 5, 6, 1, 6, 2,
    ];
    let box_polys = vec![0u32; box_idx.len() / 3];
    let box_tree = w.collision.native_shape(crate::collision::Corners::F32(box_pos), box_idx, box_polys).unwrap();

    let spawn_hull = |w: &mut Root, pad_index: u32, pos: [f64; 3], health: f64, wreck_explosion: Option<u32>| -> Ref<Vehicle> {
        let mut matrix = [0.0; 16];
        matrix[0] = 1.0; matrix[5] = 1.0; matrix[10] = 1.0; matrix[15] = 1.0;
        matrix[12..15].copy_from_slice(&pos);
        let mut inverse = [0.0; 16];
        inverse[0] = 1.0; inverse[5] = 1.0; inverse[10] = 1.0; inverse[15] = 1.0;
        inverse[12] = -pos[0]; inverse[13] = -pos[1]; inverse[14] = -pos[2];
        let body_slot = w.collision.native_body(collision_world as u32, crate::collision::Body {
            tree: box_tree as usize,
            moving: true,
            prop: false,
            prop_closed: false,
            offset: 0.0,
            bounds: [pos[0] - 1.5, pos[1], pos[2] - 1.5, pos[0] + 1.5, pos[1] + 4.0, pos[2] + 1.5],
            matrix,
            inverse,
        }).unwrap();
        w.collision.enable_body(body_slot, true);
        let body = Ref::new(body_slot, 0);
        w.fleet.collision.as_mut().unwrap().bind_body(body, body_slot);
        if let Some(order) = w.collision.state.worlds[collision_world].order.iter().position(|&s| s == body_slot) {
            w.movement.flags_mut()[order] = 1;
        }
        let vehicle = w.sim.store.vehicle.insert(Vehicle {
            name: class_name,
            alive: true,
            team: Some(2.0),
            health,
            max_health: health,
            slot_index: pad_index as f64,
            target_generation: 1.0,
            body,
            position: pos,
            center: [0.0, 2.0, 0.0],
            size: [3.0, 4.0, 3.0],
            matrix,
            seats: vec![VehicleSeat::default()],
            seat_views: vec![SeatView::default()],
            seat_leases: vec![SeatLeaseView::default()],
            ..Default::default()
        });
        let (pose, _) = fleet::new_pose_in(w, "target_tank").unwrap();
        let words = crate::vehicles::posing::pull_len(&pose) as u32;
        fleet::veh_input_in(w, words);
        assert_eq!(fleet::veh_pull_in(w, vehicle.slot, 1.0, words, 0), 1);
        f2::f2_register_in(w, vehicle.slot, vehicle.gen, 0);
        let id = w.sim.store.units.list.len() as u32;
        let member = Member::VehicleTarget(Ref::new(id, 0));
        w.sim.store.units.list.push(member);
        w.sim.calls.result(F3HullSetup::WORDS, |r, h| F3HullSetup {
            hull: vehicle,
            member: Some(member),
            health: 3,
            blast_center: [0.0, 2.0, 0.0],
            blast_radius: 2.0,
            explosion: wreck_explosion,
            final_explosion: wreck_explosion,
            ..Default::default()
        }.put(r, h));
        crate::units::f3_hulls::f3_hull_in(w);
        vehicle
    };

    let fire_and_step = |w: &mut Root, ord_id: u32, origin: [f64; 3], dir: [f64; 3]| {
        f3::with_services_in(w, |w, services| {
            let mut world = ord::JsWorld::with_services(w, services);
            let mut cx = ordnance::Cx::new(&mut world);
            let owner = OrdnanceOwner::Unit(player);
            let shot = cx.fire_round(DefId(ord_id), origin, dir, owner, None, None, ordnance::as_source(owner), 0.0, None, None);
            assert!(shot.is_some(), "rocket round must spawn");
            for _ in 0..30 {
                cx.update(1.0 / 60.0);
            }
            world.finish();
        });
    };

    let demolition = |w: &Root| tally(w, pc).map_or(0, |t| t.progress[2]);

    // Scenario A: Direct weak-spot rocket kills Hull A (150 HP < 100*2), and Hull A's wreck
    // explosion kills nearby Hull B (100 HP). Only Hull A may credit Demolition.
    let hull_a = spawn_hull(&mut w, 0, [0.0, 0.0, 20.0], 150.0, Some(20));
    let hull_b = spawn_hull(&mut w, 1, [4.0, 0.0, 20.0], 100.0, None);
    fire_and_step(&mut w, 10, [0.0, 1.0, 14.0], [0.0, 0.0, 1.0]);
    assert!(!w.sim.store.vehicle.get(hull_a).unwrap().alive, "Hull A must die to direct weak-spot hit");
    assert!(!w.sim.store.vehicle.get(hull_b).unwrap().alive, "Hull B must die to Hull A's wreck explosion");
    assert_eq!(demolition(&w), 1, "direct weak-spot kill counts once; wreck blast must not credit Hull B");

    // Scenario B: Weak-spot rocket deals 40*2 = 80 direct (leaving Hull C alive at 40 HP),
    // then the rocket's own impact blast (80 dmg) finishes Hull C, whose wreck blast kills Hull D.
    // Hull C must count (progress 1 -> 2), and Hull D must NOT count.
    let hull_c = spawn_hull(&mut w, 2, [0.0, 0.0, 40.0], 120.0, Some(20));
    let hull_d = spawn_hull(&mut w, 3, [5.0, 0.0, 40.0], 80.0, None);
    fire_and_step(&mut w, 11, [0.0, 1.0, 34.0], [0.0, 0.0, 1.0]);
    assert!(!w.sim.store.vehicle.get(hull_c).unwrap().alive, "Hull C must die to rocket's own impact blast");
    assert!(!w.sim.store.vehicle.get(hull_d).unwrap().alive, "Hull D must die to Hull C's wreck explosion");
    assert_eq!(demolition(&w), 2, "hull finished by rocket's own blast after weak-spot hit must credit Demolition once");

    // Scenario C: Non-weak-spot rocket hits Hull E at y=3.5 (outside weak spot at y=1.0) and kills it.
    let hull_e = spawn_hull(&mut w, 4, [0.0, 0.0, 60.0], 100.0, None);
    fire_and_step(&mut w, 11, [0.0, 3.5, 54.0], [0.0, 0.0, 1.0]);
    assert!(!w.sim.store.vehicle.get(hull_e).unwrap().alive, "Hull E must die to non-critical rocket");
    assert_eq!(demolition(&w), 2, "non-weak-spot rocket kill must not credit Demolition");
}

#[test]
fn empty_or_null_score_for_medals_type_never_credits_gunslinger() {
    use crate::combat::defs::Js;
    let mut w = combat_arena();
    let (_, pc) = member(&mut w, 1., true);
    let credit = Credit { character: Some(pc), team: 1, human: true };
    let bad = [
        crate::combat::module::test_weapon_js(&mut w.combat, &[("ScoreForMedalsType", Js::Null)]),
        crate::combat::module::test_weapon_js(&mut w.combat, &[("ScoreForMedalsType", Js::Str("".into()))]),
        crate::combat::module::test_weapon_js(&mut w.combat, &[("ScoreForMedalsType", Js::Str("  ".into()))]),
        crate::combat::module::test_weapon_js(&mut w.combat, &[("ScoreForMedalsType", Js::Bool(false))]),
    ];
    for def in bad {
        credit_soldier_medal(&mut w, credit, 2, Some((Some(Weapon::RangedClass(def)), false)));
    }
    assert_eq!(tally(&w, pc).map_or(0, |t| t.progress[0]), 0, "null/empty/false ScoreForMedalsType must never credit Gunslinger");
    let explicit_zero = crate::combat::module::test_weapon_js(&mut w.combat, &[("ScoreForMedalsType", Js::Str("0".into()))]);
    credit_soldier_medal(&mut w, credit, 2, Some((Some(Weapon::RangedClass(explicit_zero)), false)));
    assert_eq!(tally(&w, pc).map_or(0, |t| t.progress[0]), 1, "explicit string \"0\" must credit Gunslinger");
}

#[test]
fn award_buffs_stay_active_when_award_weapons_are_disabled() {
    let mut w = combat_arena();
    let (player, pc) = member(&mut w, 1., true);
    let r = rules(&mut w);
    r.set_medal_career(MedalCareer::Career([64; MEDALS]));
    r.set_award_weapons_disabled(true);
    r.credit_life_points(pc, 0);
    tick_world(&mut w, 1. / 60.);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(tally(&w, pc).unwrap().bonus, 0x1ff);
    assert_eq!(scales(&w, player), (1.5, 0.5));
    assert_eq!(w.units.infantry.as_ref().unwrap().endurance(player.slot), Some(true));
}

#[test]
fn disabling_award_weapons_keeps_base_arsenal_under_legendary_career() {
    use crate::battle::rules::awards::{medal_alloc_world, medal_arsenals};
    use crate::combat::combat::CombatDefs;
    use crate::combat::defs::{DefTable, Js, JsObj, WeaponClass};
    use crate::store::DefId;
    use std::rc::Rc;

    let make_wep = |lock: Option<f64>, unlock: Option<f64>| {
        let mut fields = vec![
            ("base".into(), Js::Str("cannon".into())),
            ("channel".into(), Js::Num(0.0)),
            ("RoundsPerClip".into(), Js::Num(40.0)),
            ("ammo".into(), Js::Num(4.0)),
        ];
        if let Some(m) = lock {
            fields.push(("MedalsTypeToLock".into(), Js::Num(m)));
        }
        if let Some(m) = unlock {
            fields.push(("MedalsTypeToUnlock".into(), Js::Num(m)));
        }
        WeaponClass::new(Rc::new(JsObj { fields, def: None }))
    };
    let wep_ref = |id: u32| Js::Obj(Rc::new(JsObj { fields: Vec::new(), def: Some((DefTable::Weapon, DefId(id))) }));

    let mut defs = CombatDefs::default();
    defs.weapons.set(DefId(0), make_wep(Some(1.0), None));
    defs.weapons.set(DefId(1), make_wep(None, Some(1.0)));
    defs.set_class(
        DefId(0),
        Rc::new(JsObj {
            fields: vec![
                ("AddHealth".into(), Js::Num(100.0)),
                ("weapons".into(), Js::Arr(Rc::new(vec![wep_ref(0)]))),
                ("awardWeapons".into(), Js::Arr(Rc::new(vec![wep_ref(1)]))),
            ],
            def: None,
        }),
    );

    let (mut w, pc, unit) = medal_alloc_world(defs, &[DefId(0)]);
    let r = rules(&mut w);
    r.set_medal_career(MedalCareer::Career([64; MEDALS]));
    r.set_award_weapons_disabled(true);
    r.credit_life_points(pc, 0);
    r.refresh_medal_bonuses();
    medal_arsenals(&mut w);
    assert_eq!(w.armed_weapon_defs(unit), vec![DefId(0)]);

    // Turning award weapons back on equips the unlocked award weapon on the next tick.
    rules(&mut w).set_award_weapons_disabled(false);
    medal_arsenals(&mut w);
    assert_eq!(w.armed_weapon_defs(unit), vec![DefId(1)]);
}
