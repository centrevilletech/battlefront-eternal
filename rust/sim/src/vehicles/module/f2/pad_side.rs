//! Whose the vehicles of a real battle's pads are, before and after an enemy takes one and its post.
use super::live_seats;
use crate::{gen::*, world::owner::World as Root};
use bfe_family::GameFamily;

/// A battle of the prepared game: every pad's vehicle stands there for nobody (a mobile command post for its pad's side),
/// made for whoever holds its post, an enemy takes one over, and the pad whose post is captured sends the next one for the new side. False on a map
/// where no enemy pad has a vehicle for both sides. `map` may name its era: `hot1:gcw`.
fn pads(family: GameFamily, variable: &str, map: &str, side: &str) -> bool {
    use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, string_text, Bots, Options};
    let c = crate::abi::context::Context::new();
    let (map, era) = map.split_once(':').unwrap_or((map, "cw"));
    let options = Options {
        family, map: map.into(), side: side.into(), mode: if family == GameFamily::Swbf2 { "con" } else { "" }.into(), seed: 59,
        bots: Bots { fielded: false, ..Default::default() }, ..Default::default()
    };
    let files = bfe_content::files::DirFiles::from_resolved_root(std::env::var_os(variable).unwrap(), family);
    let preferences = MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() };
    let admission = if family == GameFamily::Swbf2 {
        let selection = MissionSelection { family, map: map.into(), era: era.into(), mode: options.mode.clone(), seed: options.seed };
        c.world_admit_mission(&files, &options, &selection, preferences)
    } else {
        c.world_admit(&files, &options)
    }.unwrap();
    let h = admission.handles;
    c.world_step_init(admission.setup).unwrap();
    c.world_host_start(None, Default::default()).unwrap();
    c.world_host_client(h.player, h.edges).unwrap();
    let mut clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
    let mut n = 0.;
    let mut run = |ticks: usize| for _ in 0..ticks {
        n += 1.;
        let at = n * 1000. / 60.;
        c.players_input(h.player, at, 1., 1).unwrap();
        let result = c.world_tick(WorldTickInput {
            dt: 1. / 60., tick: n, clock: clock.clone(), at, units: c.world_prepare_units().unwrap(), live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {n}");
        clock = result.clock;
    };
    run(60);
    let found = c.owned(|w| {
        let player = w.input.players.pool.get(h.player as usize).unwrap();
        let unit = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap().unit.unwrap();
        let own = w.sim.store.unit.get(unit).unwrap().team;
        for &r in &w.sim.store.vehicles.vehicles {
            let v = w.sim.store.vehicle.get(r).unwrap();
            if !v.alive { continue; }
            let command = string_text(w, v.name).contains("command");
            assert!(v.pad_team.is_some_and(|team| team > 0.));
            assert!(v.team == if v.neutral_empty { Some(0.) } else { v.pad_team }, "{}: {:?}", string_text(w, v.name), v.team);
            assert!(!(command && v.neutral_empty), "{}", string_text(w, v.name));
        }
        for (slot, post) in w.sim.store.vehicles.slots.iter().zip(&w.fleet.scheduler.pad_posts) {
            let (Some(v), Some(post)) = (slot.vehicle.and_then(|r| w.sim.store.vehicle.get(r)), post.and_then(|r| w.sim.store.post.get(r))) else { continue };
            assert!(!v.alive || v.pad_team == Some(post.team), "{} at {}", string_text(w, v.name), string_text(w, post.name));
        }
        // An enemy pad that has something for his side as well once its post is taken.
        w.fleet.scheduler.descs.iter().enumerate().find_map(|(i, d)| {
            let hull = w.sim.store.vehicles.slots[i].vehicle?;
            let v = w.sim.store.vehicle.get(hull).filter(|v| v.alive && v.neutral_empty && v.pad_team != Some(own))?;
            let name = d.post.as_ref()?;
            let post = w.sim.store.post.iter().find(|(_, p)| string_text(w, p.name).eq_ignore_ascii_case(name))?.0;
            d.class_for(own)?;
            Some((i, post, v.pad_team.unwrap(), own, unit))
        })
    }).unwrap();
    let Some((pad, post, old, new, unit)) = found else { return false };
    let hull = |w: &Root| {
        let hull = w.sim.store.vehicles.slots[pad].vehicle.unwrap();
        (hull, w.sim.store.vehicle.get(hull).unwrap().target_generation)
    };
    let seat = |op| c.owned(|w| {
        let (hull, hull_life) = hull(w);
        let unit_life = w.sim.store.unit.get(unit).unwrap().generation;
        live_seats::command_in(w, F2SeatCommand { op, unit: Some(unit), unit_life, hull: Some(hull), hull_life, force: true, placement: true, ..Default::default() }).accepted
    }).unwrap();
    let sides = || c.owned(|w| { let v = w.sim.store.vehicle.get(hull(w).0).unwrap(); (v.alive, v.team, v.pad_team) }).unwrap();
    assert_eq!(sides(), (true, Some(0.), Some(old)));
    assert!(seat(F2SeatOp::Board));
    run(10);
    assert_eq!(sides(), (true, Some(new), Some(old)), "taken over");
    assert!(seat(F2SeatOp::Unboard));
    run(10);
    assert_eq!(sides(), (true, Some(0.), Some(old)), "left again");
    // His side holds the post; the old vehicle is gone.
    c.owned(|w| {
        w.sim.store.post.get_mut(post).unwrap().team = new;
        let (hull, _) = hull(w);
        w.sim.store.vehicles.slots[pad].remaining = 1.;
        assert_eq!(super::f2_retire_in(w, hull.slot, hull.gen), 1);
    }).unwrap();
    // It takes the pad's whole time from the capture on.
    for _ in 0..180 {
        run(60);
        if c.owned(|w| w.sim.store.vehicles.slots[pad].vehicle.is_some()).unwrap() { break; }
    }
    let neutral = c.owned(|w| w.sim.store.vehicle.get(hull(w).0).unwrap().neutral_empty).unwrap();
    assert_eq!(sides(), (true, Some(if neutral { 0. } else { new }), Some(new)), "the captured pad's next one");
    true
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_captured_pad_sends_its_vehicle_for_the_new_side_2005() {
    assert!(["kas2", "nab2", "tat2", "geo1", "uta1", "yav1"].iter().any(|map| pads(GameFamily::Swbf2, "BFE_SWBF2_PREPARED", map, "cis")));
}

/// Its script gives posts to other sides than the map does.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn no_pad_starts_with_the_vehicle_of_the_maps_own_side_2005() {
    pads(GameFamily::Swbf2, "BFE_SWBF2_PREPARED", "hot1:gcw", "all");
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn a_captured_pad_sends_its_vehicle_for_the_new_side_2004() {
    assert!(pads(GameFamily::Swbf1, "BFE_CONTENT_DIR", "nab2", "cis"));
}
