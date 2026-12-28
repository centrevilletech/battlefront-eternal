//! Homing missiles against every walker of the prepared battles: they hit it from every side, and never
//! fly on between its legs.
use super::*;
use crate::ordnance::{defs::Field, module::{defs_in, ord_update_in}, world::Shot as Fired};
use crate::world::{admit::{admit, string_text, Options}, owner::World};

const TICK: f64 = 1. / 60.;

/// Puts a hull somewhere facing down z, its collision body and target facts with it.
fn put(w: &mut World, r: Ref<Vehicle>, at: [f64; 3]) {
    let mut m = Matrix4::default();
    m.elements[12..15].copy_from_slice(&at);
    let v = w.sim.store.vehicle.get_mut(r).unwrap();
    (v.position, v.matrix) = (at, m.elements);
    let body = v.body.slot;
    JsWorld::new_in(w, r.slot).move_body(body, &m);
    crate::vehicles::module::f2::mark_in(&mut w.fleet, r);
}

/// How many of the missiles launched at a walker, standing and walking in clear air, miss it.
fn misses(w: &mut World, name: &str) -> usize {
    let r = w.sim.store.vehicles.vehicles.iter().copied().find(|&r| string_text(w, w.sim.store.vehicle.get(r).unwrap().name) == name).unwrap_or_else(|| panic!("no {name}"));
    let v = w.sim.store.vehicle.get(r).unwrap();
    let (start, center, id, generation) = ([v.position[0], v.position[1] + 250., v.position[2]], v.center, v.target_id, v.target_generation);
    // Reading a live target every tick must be allocation-free, including unmarked walkers.
    use crate::ai::owned::tests::phase::{ALLOCATIONS, COUNTING};
    ALLOCATIONS.set(0);
    COUNTING.set(true);
    let aim = crate::units::f3_sensors::missile_target_in(w, id, generation, start, [0., -1., 0.]);
    COUNTING.set(false);
    assert!(aim.is_some());
    assert_eq!(ALLOCATIONS.get(), 0, "steering toward {name}");
    // The gunship's flight for whichever homing round this battle has.
    let defs = &mut defs_in(&mut w.ordnance).ordnance;
    let def = defs.iter().position(|d| d.base.is("missile") && matches!(d.turn_rate, Field::Num(t) if t > 0.)).unwrap();
    let d = &mut defs[def];
    (d.velocity, d.life_span, d.turn_rate, d.scale_time) = (Field::Num(120.), Field::Num(5.), Field::Num(3.), Field::Num(1.));
    // An ordinary missile, and one a Battlefront II craft flies over a ground map.
    let craft = (w.fleet.firing.as_ref().unwrap().class_names[0], 8., 180.);
    let mut missed = 0;
    for flight in [None, Some(craft)] { for walk in [0., 3.] { for dir in [[0., 0., 1.], [1., 0., 0.], [0., 0., -1.], [0.6, 0., 0.8], [0., 0.6, 0.8], [0.8, 0.6, 0.], [0., 0.8, -0.6], [0., 1., 0.]] { for range in [80., 150., 240.] {
        put(w, r, start);
        let from: [f64; 3] = std::array::from_fn(|i| start[i] + center[i] + dir[i] * range);
        let Some(Fired::Round(round)) = fire_round_in(w, DefId(def as u32), from, dir.map(|x| -x), OrdnanceOwner::Null, None, BeamSource::Null, 0., id, generation, flight, None, None) else { panic!("no missile") };
        // No missile finishes it off for the next.
        w.sim.store.vehicle.get_mut(r).unwrap().health = 1e6;
        for tick in 1..=480 {
            put(w, r, [start[0], start[1], start[2] + walk * TICK * f64::from(tick)]);
            ord_update_in(w, TICK);
            if w.sim.store.round.get(round).is_none_or(|o| o.gone == Some(true)) { break; }
        }
        if w.sim.store.vehicle.get(r).unwrap().health == 1e6 {
            println!("{name}: missed from {dir:?} at {range} m, walking {walk} m/s, craft {}", flight.is_some());
            missed += 1;
        }
    } } } }
    missed
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn missiles_hit_every_2004_walker() {
    let files = bfe_content::files::DirFiles::new(std::env::var("BFE_CONTENT_DIR").unwrap(), bfe_family::GameFamily::Swbf1);
    let mut missed = 0;
    for (map, side, walkers) in [("geo1", "rep", &["cis_walk_spider", "rep_walk_atte"][..]), ("end1", "all", &["imp_walk_atst_jungle"]), ("hot1", "all", &["imp_walk_atat", "imp_walk_atst_snow"])] {
        let mut w = World::new();
        admit(&mut w, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
        for name in walkers { missed += misses(&mut w, name); }
    }
    assert_eq!(missed, 0);
}

#[test]
#[ignore = "requires prepared 2005 missions in BFE_SWBF2_PREPARED"]
fn missiles_hit_every_2005_walker() {
    let mut missed = 0;
    for (map, era, walkers) in [("geo1", "cw", &["cis_walk_spider", "rep_walk_atte"][..]), ("hot1", "gcw", &["imp_walk_atat", "imp_walk_atst_snow"]), ("uta1", "cw", &["rep_walk_oneman_atst"])] {
        let mut w = crate::battle::script::tests::prepared_battle(map, era);
        for name in walkers { missed += misses(&mut w, name); }
    }
    assert_eq!(missed, 0);
}
