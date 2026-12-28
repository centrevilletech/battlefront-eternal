//! Every walker of a real battle, as the authority admits it and as the client builds it to predict with, driven by
//! the same hands: they must go the same way, and neither driver's aim may leave his arc.

use super::*;
use crate::vehicles::build::{build, HullSource};
use crate::vehicles::hull::{angle, boost_tests::tick_world::RegionWorld, Lease};
use std::collections::BTreeSet;

fn walkers_steer_alike(w: &mut crate::world::owner::World, swbf2: bool, seen: &mut BTreeSet<String>) {
    for (i, r) in w.sim.store.vehicles.vehicles.clone().into_iter().enumerate() {
        let v = w.sim.store.vehicle.get(r).unwrap();
        let name = String::from_utf16_lossy(w.sim.strings.units(v.name));
        if !v.walking || v.creature || !seen.insert(name.clone()) {
            continue;
        }
        let class = &w.fleet.classes.as_ref().unwrap()[&name];
        let mut admitted = Hull::from_store(r, v, class, i);
        let source = HullSource { name: &name, def: &w.fleet.defs.as_ref().unwrap()[&name], template: w.fleet.model_of(&name).unwrap(),
            slot: i, slot_matrix: &Matrix4::default().elements, swbf2 };
        let (mut predicted, _) = build(&source, i, r, i as u32);
        admitted.seats[0].lease = Some(Lease { network_human: true, ..Default::default() });
        (predicted.driver, predicted.seat_index) = (true, 0);
        let arc = admitted.steer_arc.unwrap_or_else(|| panic!("{name}: the authority has no arc"));
        for v in [&mut admitted, &mut predicted] {
            v.alive = true;
            (v.yaw, v.yaw_rate, v.forward_input, v.right_input) = (0.0, 0.0, 0.0, 0.0);
            (v.position, v.velocity) = Default::default();
            (v.seats[0].aim_yaw, v.seats[0].pitch) = (0.0, 0.0);
            (v.seats[0].look_yaw, v.seats[0].look_pitch) = (Some(0.0), Some(0.0));
        }
        let (mut a, mut b) = (RegionWorld::default(), RegionWorld::default());
        let mut most: f64 = 0.0;
        let mut turned: f64 = 0.0;
        for i in 0..2400 {
            // The mouse both ways, slow and fast, with every mix of the keys.
            let input = Input { forward: f64::from(i / 400 % 3) - 1.0, right: f64::from(i / 130 % 3) - 1.0, ..Default::default() };
            let mouse = if i % 2 == 0 { v8math::sin(f64::from(i) / 150.0) * if i / 600 % 2 == 0 { 0.004 } else { 0.1 } } else { 0.0 };
            for (v, w) in [(&mut admitted, &mut a), (&mut predicted, &mut b)] {
                v.seats[0].look_yaw = v.seats[0].look_yaw.map(|yaw| yaw + mouse);
                v.tick(w, 1.0 / 120.0, &input);
                // The bare test world has no floor.
                (v.position.y, v.velocity.y) = (0.0, 0.0);
                let off = angle(v.seats[0].aim_yaw - v.yaw);
                assert!(off >= arc[0] - 1e-9 && off <= arc[1] + 1e-9, "{name}: aim {off} outside {arc:?}");
                most = v8math::max(most, v8math::abs(off));
            }
            turned = v8math::max(turned, v8math::abs(admitted.yaw));
            let of = |v: &Hull| (v.yaw, v.seats[0].aim_yaw, v.position.x, v.position.z);
            assert_eq!(of(&admitted), of(&predicted), "{name} at substep {i}");
        }
        assert!(turned > 0.1, "{name} turned {turned}");
        println!("{name}: arc {:.1} degrees, aim at most {:.3} off, hull turned up to {:.1}", arc[1].to_degrees(), most.to_degrees(), turned.to_degrees());
    }
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn admitted_2004_walkers_steer_as_the_client_predicts() {
    use crate::world::admit::{admit, Options};
    let files = bfe_content::files::DirFiles::new(std::env::var("BFE_CONTENT_DIR").unwrap(), bfe_family::GameFamily::Swbf1);
    let mut seen = BTreeSet::new();
    for (map, side) in [("geo1", "rep"), ("hot1", "all"), ("end1", "all")] {
        let mut w = crate::world::owner::World::new();
        admit(&mut w, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
        walkers_steer_alike(&mut w, false, &mut seen);
    }
    assert!(seen.len() >= 4, "{seen:?}");
}

#[test]
#[ignore = "requires prepared 2005 missions in BFE_SWBF2_PREPARED"]
fn admitted_2005_walkers_steer_as_the_client_predicts() {
    let mut seen = BTreeSet::new();
    for (map, era) in [("geo1", "cw"), ("hot1", "gcw"), ("end1", "gcw")] {
        walkers_steer_alike(&mut crate::battle::script::tests::prepared_battle(map, era), true, &mut seen);
    }
    assert!(seen.len() >= 4, "{seen:?}");
}
