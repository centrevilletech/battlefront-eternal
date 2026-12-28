//! Every walker of a real battle, posed with its guns turned, in stride and in recoil: each turret, gun and barrel
//! must stay where the model mounts it, whoever is aboard.

use super::*;
use crate::vehicles::build::{build, HullSource};
use crate::vehicles::hull::{boost_tests::tick_world::RegionWorld, Lease};
use std::collections::BTreeMap;

/// How far each walker's guns stood from their mounts at most, in metres, by class.
fn guns_stay_mounted(w: &crate::world::owner::World, swbf2: bool, seen: &mut BTreeMap<String, f64>) {
    for (i, r) in w.sim.store.vehicles.vehicles.iter().copied().enumerate() {
        let v = w.sim.store.vehicle.get(r).unwrap();
        let name = String::from_utf16_lossy(w.sim.strings.units(v.name));
        if !v.walking || v.creature || seen.contains_key(&name) {
            continue;
        }
        let source = HullSource { name: &name, def: &w.fleet.defs.as_ref().unwrap()[&name], template: w.fleet.model_of(&name).unwrap(),
            slot: i, slot_matrix: &Matrix4::default().elements, swbf2 };
        let mut worst: (f64, String) = Default::default();
        // Nobody, each seat alone, and everybody.
        let seats = v.seat_leases.len();
        for crew in std::iter::once(0).chain((0..seats).map(|s| 1usize << s)).chain((seats > 1).then_some((1 << seats) - 1)) {
            for speed in [0.0, 1.5] {
                // The same aim in every seat, then each seat turned against the one before it.
                for (yaw, pitch, turn) in [(0.0, 0.0, 1.0), (0.4, 0.2, 1.0), (0.4, 0.2, -1.0)] {
                    // A new hull each time, as after a respawn.
                    let (mut hull, _) = build(&source, i, r, i as u32);
                    hull.alive = true;
                    for (s, seat) in hull.seats.iter_mut().enumerate() {
                        seat.lease = (crew >> s & 1 == 1).then(|| Lease { network_human: true, ..Default::default() });
                        let side = if s % 2 == 1 { turn } else { 1.0 };
                        (seat.aim_yaw, seat.pitch) = (yaw * side, pitch * side);
                    }
                    hull.velocity.z = speed;
                    // The world's clock stands at 0: every barrel has just fired.
                    let pose = hull.pose.as_mut().unwrap();
                    for m in pose.seats.iter_mut().flat_map(|s| &mut s.weapons).flat_map(|w| &mut w.muzzles) {
                        m.kick_at = Some(0.0);
                    }
                    let mut ground = RegionWorld::default();
                    for tick in 0..90 {
                        hull.aim_tick(&mut ground, 1.0, 1.0 / 60.0);
                        if tick % 9 != 0 {
                            continue;
                        }
                        hull.render(&mut ground, 1.0, 1.0 / 60.0, true);
                        let pose = hull.pose.as_ref().unwrap();
                        let off = |bone: three::NodeId, slide: f64| {
                            let node = pose.rig.tree.node(bone);
                            let at = pose.rig.bone_index(bone).unwrap();
                            let mut rest = Vector3::new(0.0, 0.0, -slide);
                            rest.apply_quaternion(&node.quaternion).add(&pose.rig.bind_p[at]);
                            (node.position.distance_to(&rest), pose.rig.by_name.key_of(at).unwrap_or_default())
                        };
                        let guns = pose.seats.iter().flat_map(|s| &s.weapons);
                        let barrels: Vec<_> = guns.clone().flat_map(|w| &w.muzzles)
                            .filter_map(|m| Some((m.barrel?, m.recoil.unwrap_or(0.0)))).collect();
                        let turned = pose.seats.iter().filter_map(|s| s.turret).chain(guns.flat_map(|w| &w.aimers).filter_map(|a| a.bone))
                            .filter(|bone| barrels.iter().all(|(b, _)| b != bone)).map(|bone| (bone, 0.0));
                        for (bone, slide) in turned.chain(barrels.iter().copied()) {
                            let (gap, part) = off(bone, slide);
                            if gap > worst.0 {
                                worst = (gap, format!("{part}, crew {crew:02b}, speed {speed}, aim {yaw} {pitch} {turn}"));
                            }
                        }
                        // A barrel only slides: it points where the node it hangs from does.
                        for &(bone, _) in &barrels {
                            let at = pose.rig.bone_index(bone).unwrap();
                            let aimer = pose.seats.iter().flat_map(|s| &s.weapons).flat_map(|w| &w.aimers).any(|a| a.bone == Some(bone));
                            let turn = pose.rig.tree.node(bone).quaternion.angle_to(&pose.rig.bind_q[at]);
                            if !aimer && turn > 1e-3 && worst.0 < 1e-3 {
                                worst = (turn, format!("turn of {}, crew {crew:02b}, speed {speed}", pose.rig.by_name.key_of(at).unwrap_or_default()));
                            }
                        }
                    }
                }
            }
        }
        println!("{name}, {seats} seats: guns off their mounts by at most {:.4} ({})", worst.0, worst.1);
        seen.insert(name, worst.0);
    }
}

fn check(seen: &BTreeMap<String, f64>, walkers: &[&str]) {
    for name in walkers {
        assert!(seen.contains_key(*name), "{name} was not in the battles: {seen:?}");
    }
    let adrift: Vec<_> = seen.iter().filter(|(_, gap)| **gap > 1e-3).collect();
    assert!(adrift.is_empty(), "guns away from their mounts: {adrift:?}");
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn guns_of_2004_walkers_stay_on_their_mounts() {
    use crate::world::admit::{admit, Options};
    let files = bfe_content::files::DirFiles::new(std::env::var("BFE_CONTENT_DIR").unwrap(), bfe_family::GameFamily::Swbf1);
    let mut seen = BTreeMap::new();
    for (map, side) in [("geo1", "rep"), ("hot1", "all"), ("end1", "all")] {
        let mut w = crate::world::owner::World::new();
        admit(&mut w, &files, &Options { map: map.into(), side: side.into(), seed: 1, ..Default::default() }).unwrap();
        guns_stay_mounted(&w, false, &mut seen);
    }
    check(&seen, &["imp_walk_atat", "imp_walk_atst_snow", "rep_walk_atte", "cis_walk_spider"]);
}

#[test]
#[ignore = "requires prepared 2005 missions in BFE_SWBF2_PREPARED"]
fn guns_of_2005_walkers_stay_on_their_mounts() {
    let mut seen = BTreeMap::new();
    for (map, era) in [("geo1", "cw"), ("hot1", "gcw"), ("end1", "gcw")] {
        guns_stay_mounted(&crate::battle::script::tests::prepared_battle(map, era), true, &mut seen);
    }
    check(&seen, &["imp_walk_atat", "rep_walk_atte"]);
}
