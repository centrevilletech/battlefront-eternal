//! Script-directed selection uses the mission's zero-based class table.
//! A hero declared at post-load follows the ordinary classes in that table.
use super::*;
use super::super::extended::tests::{abc, abx, chunk_with_functions as chunk};
use crate::battle::spawning;

fn selection_script(index: f32, deploy: bool) -> Vec<u8> {
    let get = |reg, name| abx(5, reg, name);
    let load = |reg, value| abx(1, reg, value);
    let ret = abc(27, 0, 1, 0);
    let mut body = vec![
        get(0, 0), load(1, 12), load(2, 1), abc(25, 0, 3, 1),
        // Put GetTeamClassCount(1) and GetTeamSize(1) in the team scores.
        get(0, 2), load(1, 12), get(2, 3), load(3, 12), abc(25, 2, 2, 2), abc(25, 0, 3, 1),
        get(0, 2), load(1, 13), get(2, 4), load(3, 12), abc(25, 2, 2, 2), abc(25, 0, 3, 1),
        // R0 = GetTeamMember(1, 0). The dormant member must be skipped.
        get(0, 5), load(1, 12), load(2, 14), abc(25, 0, 3, 2),
        get(1, 6), abc(0, 2, 0, 0), load(3, 15), abc(25, 1, 3, 1),
        get(1, 7), abc(0, 2, 0, 0), abc(25, 1, 2, 2),
        get(2, 9), load(3, 12), abc(0, 4, 1, 0), abc(25, 2, 3, 1),
    ];
    if deploy {
        body.extend([
            get(1, 8), abc(0, 2, 0, 0),
            get(3, 10), load(4, 11), load(5, 14), abc(25, 3, 3, 2),
            abc(25, 1, 3, 1),
        ]);
    }
    body.push(ret);
    let words = ["SetHeroClass", "CHAMPION", "SetTeamPoints", "GetTeamClassCount",
        "GetTeamSize", "GetTeamMember", "SelectCharacterClass", "GetCharacterClass",
        "SpawnCharacter", "AddTeamPoints", "GetPathPoint", "north"];
    let post = chunk(&body, &words, &[1., 2., 0., index], 0, &[]);
    chunk(&[
        get(0, 0), load(1, 4), load(2, 1), abc(25, 0, 3, 1),
        get(0, 0), load(1, 4), load(2, 2), abc(25, 0, 3, 1),
        abx(34, 0, 0), abx(7, 0, 3), ret,
    ], &["AddUnitClass", "trooper", "scout", "ScriptPostLoad"], &[1.], 0, &[post])
}

#[test]
fn post_load_class_index_is_distinct_and_a_refused_pick_cannot_spawn_the_previous_class() {
    for (index, heroes, deploy, points, refused) in [
        (1., false, false, 4, 0),
        (2., true, false, 5, 0),
        (2., false, true, 3, 0),
        (1.5, true, true, 3, 1),
        (3., true, true, 3, 1),
    ] {
        let mut w = synthetic_world();
        w.sim.store.spawning.teams = spawning::make_teams(8.);
        let soldier = w.sim.strings.intern_str("trooper");
        let champion = w.sim.strings.intern_str("champion");
        let mut insert = |dormant| {
            let s = &mut w.sim.store;
            let who = spawning::insert(s, 1., false, -1., Default::default(), &mut w.sim.strings).unwrap();
            let c = s.character.get_mut(who).unwrap();
            c.class_name = Some(soldier);
            c.network_dormant = Some(dormant);
            c.spawn.as_mut().unwrap().ready = false;
            who
        };
        let _dormant = insert(true);
        let bot = insert(false);
        let params = ModeParameters { command_limit: DEFAULT_SCRIPT_COMMAND_LIMIT, timer_limit: DEFAULT_SCRIPT_TIMER_LIMIT,
            score_limit: None, time_limit: None };
        let chain = probe_chain("classes", &selection_script(index, deploy));
        let mut rules = ScriptRules::with_goal_handles(chain, Default::default(), w.goal_handles()).unwrap();
        apply_load_setup_to_world(rules.run_load().unwrap(), &mut w);
        assert!(rules.host().selects_classes);
        rules.host_mut().spawn_paths.push(("north".into(), vec![[0.; 4]]));
        rules.host_mut().scripted_heroes = heroes.then(|| vec![("champion".into(), champion)]);
        w.prepare_script_rules("xl", params, rules).unwrap();
        prepare_mission_tail(&mut w);
        f4_tail::select_rules(&mut w, GameFamily::Swbf2, "xl", params, vec![]).unwrap();
        tick_world(&mut w, 0.);
        let host = w.mission_view().unwrap().host;
        let d = &host.diagnostics;
        assert!(!d.faulted && d.callback_errors == 0 && d.not_available_ops == 0, "{d:?}");
        assert_eq!(d.refused_writes, refused, "{d:?}");
        assert_eq!(host.scores()[1], points, "{d:?}");
        assert_eq!(host.scores()[2], 1);
        let c = w.sim.store.character.get(bot).unwrap();
        assert_eq!(c.class_name, Some(soldier));
        assert!(c.unit.is_none() && c.hero == Some(false));
    }
}


/// The two XL scripts add their heroes in ScriptPostLoad. Their first
/// class selection runs 32 seconds later. An ordinary soldier in the
/// last roster slot used to get the hero's health and die one tick later.
#[test]
#[ignore = "needs the prepared Battlefront II TJW XL missions"]
fn prepared_tjw_xl_selects_its_heroes_only_when_enabled() {
    let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), GameFamily::Swbf2);
    for (era, names) in [
        ("cw", ["rep_hero_obiwan", "cis_hero_jangofett"]),
        ("gcw", ["imp_hero_bobafett", "anh_hero_ep4_luke"]),
    ] {
        for heroes in [false, true] {
            let mission = FlatMission { map: "tjw", era, mode: "xl", entry: "", prepared: true };
            let (mut w, admitted, _) = prepared_world_with_heroes(&files, mission, 479, 32, heroes);
            let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
            let mut victims = Vec::new();
            for tick in 1..=2100 {
                flat_step(&mut w, admitted.units, &mut clock, tick);
                if !matches!(tick, 1921 | 1922 | 2100) { continue; }
                let mut seen = [false; 2];
                for (id, unit) in w.sim.store.unit.iter().filter(|(_, u)| u.alive && !u.combat.dead) {
                    if !unit.hero {
                        assert_ne!(unit.combat.max_health, 4000., "{era} {tick} gave hero health to a regular bot");
                        continue;
                    }
                    let team = unit.team as usize - 1;
                    assert!(heroes && !seen[team], "{era} {tick} team {}", team + 1);
                    assert_eq!(String::from_utf16_lossy(w.sim.strings.units(unit.class_name)), names[team]);
                    assert_eq!(unit.combat.max_health, 4000.);
                    if tick == 1921 { assert_eq!(unit.combat.health, 4000.); }
                    if tick == 2100 { victims.push((id, unit.character.unwrap())); }
                    seen[team] = true;
                }
                assert_eq!(seen, [heroes; 2], "{era} {tick}");
            }
            let d = &w.mission_view().unwrap().host.diagnostics;
            assert!(!d.faulted && d.callback_errors == 0 && d.errors.is_empty() && d.refused_writes == 0, "{era} {heroes}: {d:?}");
            for &(unit, who) in &victims {
                let hero_name = w.sim.store.unit.get(unit).unwrap().class_name;
                f3::with_services_in(&mut w, |w, services| {
                    crate::combat::live::ordered_damage_in(w, unit, 100_000., Attacker::Null, services.unwrap());
                });
                let c = w.sim.store.character.get(who).unwrap();
                assert!(c.unit.is_none() && c.hero == Some(false), "{era} scripted hero still held after death");
                assert_eq!(c.class_name, Some(hero_name), "keep the class for the kill feed");
            }
            if heroes {
                for tick in 2101..=2342 { flat_step(&mut w, admitted.units, &mut clock, tick); }
                for (_, who) in victims {
                    let c = w.sim.store.character.get(who).unwrap();
                    assert!(w.sim.store.spawning.teams[c.team as usize].classes.iter()
                        .any(|k| !k.hero && Some(k.name) == c.class_name), "{era} hero retained beyond respawn delay");
                }
            }
        }
    }
}
