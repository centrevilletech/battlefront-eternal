//! One Flag: the region the mission's own script marks for the carrier's team is the one that scores.

use super::*;

/// The ground and space missions of the 2005 game's one-flag Capture the Flag.
const MISSIONS: [(&str, &str); 22] = [
    ("dea1", "cw"), ("dea1", "gcw"), ("end1", "gcw"), ("fel1", "cw"), ("fel1", "gcw"), ("hot1", "gcw"), ("tat3", "cw"), ("tat3", "gcw"),
    ("kam1", "cw"), ("kam1", "gcw"), ("tan1", "cw"), ("tan1", "gcw"), ("uta1", "cw"), ("uta1", "gcw"), ("yav1", "cw"), ("yav1", "gcw"),
    ("spa1", "gcw"), ("spa3", "cw"), ("spa6", "cw"), ("spa7", "cw"), ("spa8", "gcw"), ("spa9", "gcw"),
];

// Use one player and no bots. Put the flag within reach, then carry it to the
// zone the script marks. A separate sortie covers a pickup and delivery in flight.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn prepared_one_flag_missions_mark_the_region_where_the_carrier_scores() {
    use crate::world::admit::{mission::*, Bots, Options};
    let family = GameFamily::Swbf2;
    let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), family);
    let mut returns = 0;
    for (map, era) in MISSIONS {
        let mut checked = [false; 2];
        for side in if era == "cw" { ["rep", "cis"] } else { ["all", "imp"] } {
            let options = Options {
                family, mode: "1flag".into(), practice_target: None, map: map.into(),
                side: side.into(), unit: None, seed: 31, heroes: false, enhanced: true,
                name: None, bots: Bots::default(),
            };
            let selection = MissionSelection { family, map: map.into(), era: era.into(), mode: "1flag".into(), seed: 31 };
            let mut w = Root::new();
            let preferences = MissionPreferences { bots_per_team: Some(0), direct_spawn: true, ..Default::default() };
            let (admitted, _, _) = admit_developer_mission(&mut w, &files, &options, &selection, preferences).unwrap();
            w.step_init(&admitted.setup);
            let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
            let mut tick = 0;
            let mut step = |w: &mut Root| { tick += 1; flat_step(w, admitted.units, &mut clock, tick); };
            for _ in 0..5 { step(&mut w); }
            let unit = w.space_player_unit(admitted.handles.player).unwrap().reference();
            let body = w.sim.store.unit.get(unit).unwrap();
            let team = body.team as usize;
            let who = body.character.unwrap();
            let on = format!("{map} {era} {side} team {team}");
            if let Some(bay) = w.space().and_then(|s| s.bounds.landing_zones.first()).map(|z| z.center) {
                // Take the flag into a hangar, then collect it again and score.
                let home = w.event_rules().unwrap().ctf().unwrap().flags[0].position;
                let before = w.event_rules().unwrap().team_points()[team];
                super::flight_sorties::put_soldier(&mut w, unit, home);
                for _ in 0..3 { step(&mut w); }
                assert_eq!(w.event_rules().unwrap().ctf().unwrap().flags[0].carrier, Some(who), "{on}");
                super::flight_sorties::put_soldier(&mut w, unit, bay);
                for _ in 0..3 { step(&mut w); }
                let mut sights = Vec::new();
                w.flag_sights(&mut sights);
                assert_eq!((sights[0].position, sights[0].carrier, sights[0].dropped, sights[0].home_in), (home, None, false, None), "{on}");
                assert_flags_on_the_wire(&w, &sights);
                returns += 1;
                assert_eq!(w.event_rules().unwrap().team_points()[team], before, "{on}");
                super::flight_sorties::put_soldier(&mut w, unit, home);
            } else {
                let ctf = w.event_rules_mut().unwrap().ctf_mut().unwrap();
                // A loose flag has no stand raising it above the player's feet.
                ctf.flags[0].position = ctf.walker(who).expect("deployed player").position;
                ctf.flags[0].dropped = true;
            }
            // The script hears of the pickup on the following tick.
            for _ in 0..3 { step(&mut w); }
            assert_eq!(w.event_rules().unwrap().ctf().unwrap().flags[0].carrier, Some(who), "{on}");
            let mut markers = Vec::new();
            w.marker_sights(&mut markers);
            let zone = super::super::state::sole_region(&markers, team as i32).unwrap_or_else(|| panic!("{on}: {markers:?}"));
            let zone = markers[zone].position;
            let sent = zones_on_the_wire(&w).into_iter().find(|(to, _)| usize::from(*to) == team);
            assert_eq!(sent, Some((team as u8, zone.map(|axis| axis as f32))), "{on}");
            let before = w.event_rules().unwrap().team_points()[team];
            super::flight_sorties::put_soldier(&mut w, unit, zone);
            for _ in 0..3 { step(&mut w); }
            assert_eq!(w.event_rules().unwrap().team_points()[team], before + 1, "{on}");
            assert_eq!(w.event_rules().unwrap().ctf().unwrap().flags[0].carrier, None, "{on}");
            checked[team - 1] = true;
            println!("ONE_FLAG_ZONE {on} scored at {zone:?}");
        }
        assert_eq!(checked, [true; 2], "{map} {era}");
    }
    assert_eq!(returns, 12, "both teams on all six space maps");
}
