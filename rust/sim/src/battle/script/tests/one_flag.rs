//! One Flag: the region the mission's own script marks for the carrier's team is the one that scores.

use super::*;

/// The ground missions of the 2005 game's one-flag Capture the Flag.
const GROUND: [(&str, &str); 16] = [
    ("dea1", "cw"), ("dea1", "gcw"), ("end1", "gcw"), ("fel1", "cw"), ("fel1", "gcw"), ("hot1", "gcw"), ("tat3", "cw"), ("tat3", "gcw"),
    ("kam1", "cw"), ("kam1", "gcw"), ("tan1", "cw"), ("tan1", "gcw"), ("uta1", "cw"), ("uta1", "gcw"), ("yav1", "cw"), ("yav1", "gcw"),
];

/// Keeps a living soldier of `team` at `at` for this tick, the flag's carrier if he is one of them.
fn hold(w: &mut Root, team: f64, at: [f64; 3]) -> Option<Ref<Character>> {
    let carrier = w.event_rules().and_then(|r| r.ctf()).and_then(|c| c.flags[0].carrier);
    let fit = |u: &Unit| u.alive && !u.dead && !u.removed && u.seat.is_none() && u.team == team
        && u.character.is_some() && matches!(u.soldier, UnitBody::Soldier(_));
    let slot = w.sim.store.unit.iter().filter(|(_, u)| fit(u)).max_by_key(|(_, u)| u.character == carrier).map(|(slot, _)| slot)?;
    let body = w.sim.store.unit.get_mut(slot)?;
    body.combat.health = 10_000.;
    let UnitBody::Soldier(soldier) = &mut body.soldier else { unreachable!() };
    soldier.position = at;
    soldier.previous = at;
    body.character
}

// On every ground map and for both teams: once a soldier has the flag the script marks one region
// for his team, and taking the flag there scores. Each line also says how far that zone lies from
// where each team first stood, which shows whose base it is.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn prepared_one_flag_missions_mark_the_region_where_the_carrier_scores() {
    for (map, era) in GROUND {
        for team in [1usize, 2] {
            let on = format!("{map} {era} team {team}");
            let (mut w, admitted, _) = prepared_world(FlatMission { map, era, mode: "1flag", entry: "", prepared: true }, 31, 8);
            let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
            let mut tick = 0;
            let mut step = |w: &mut Root| { tick += 1; flat_step(w, admitted.units, &mut clock, tick); tick };
            while step(&mut w) < 300 {}
            let first: Vec<(f64, [f64; 3])> = w.sim.store.unit.iter().filter(|(_, u)| u.alive).filter_map(|(_, u)| match &u.soldier {
                UnitBody::Soldier(s) => Some((u.team, s.position)),
                _ => None,
            }).collect();
            let mut carries = false;
            while !carries {
                let at = w.event_rules().and_then(|r| r.ctf()).expect("a flag battle").flags[0].position;
                let held = hold(&mut w, team as f64, at);
                assert!(step(&mut w) < 3_000, "{on}: nobody took the flag");
                carries = held.is_some() && w.event_rules().unwrap().ctf().unwrap().flags[0].carrier == held;
            }
            // The script hears of it on the tick after.
            for _ in 0..3 { step(&mut w); }
            let mut markers = Vec::new();
            w.marker_sights(&mut markers);
            let zone = super::super::state::sole_region(&markers, team as i32).unwrap_or_else(|| panic!("{on}: {markers:?}"));
            let zone = markers[zone].position;
            // What a joined client is sent is the same place, within the wire's precision.
            let sent = zones_on_the_wire(&w).into_iter().find(|(to, _)| usize::from(*to) == team);
            assert_eq!(sent, Some((team as u8, zone.map(|axis| axis as f32))), "{on}");
            let nearest = |side: f64| first.iter().filter(|(t, _)| *t == side)
                .map(|(_, p)| v8math::hypot3(p[0] - zone[0], p[1] - zone[1], p[2] - zone[2])).fold(f64::INFINITY, v8math::min);
            println!("ONE_FLAG_ZONE {on} at={:?} from_own_start={:.0} from_enemy_start={:.0}", zone, nearest(team as f64), nearest(3. - team as f64));
            let before = w.event_rules().unwrap().team_points()[team];
            let limit = step(&mut w) + 600;
            while w.event_rules().unwrap().team_points()[team] == before {
                hold(&mut w, team as f64, zone);
                assert!(step(&mut w) < limit, "{on}: no point at the marked zone");
            }
            assert_eq!(w.event_rules().unwrap().team_points()[team], before + 1, "{on}");
        }
    }
}
