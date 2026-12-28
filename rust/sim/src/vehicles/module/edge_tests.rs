//! Every stock map with aircraft: its own craft, in its own flight limits, flown out level in all
//! directions through open air. Where is the craft turned back, and where does the map's boundary
//! start the warning?
use super::*;
use crate::abi::context::Context;
use crate::collision::{js_max, js_min};
use crate::world::{admit::{mission::{MissionPreferences, MissionSelection}, string_text, Bots, Options}, owner::World};
use crate::vehicles::hull::boost_tests::tick_world::RegionWorld;
use bfe_family::GameFamily;
use std::collections::BTreeSet;

const COURSES: u32 = 16;

/// Flies the craft level from `start` for a minute, or until `done`, and gives, for each tick, where it was and
/// how far (radians) its heading had been taken from the course nobody asked it to leave.
fn fly(world: &mut World, craft: Ref<Vehicle>, start: Vector3, yaw: f64, bot: bool, mut done: impl FnMut(&Vector3) -> bool) -> Vec<(Vector3, f64)> {
    let index = world.sim.store.vehicles.vehicles.iter().position(|r| *r == craft).unwrap();
    let mut hull = load_flyer_in(world, craft, index);
    hull.driver = true;
    hull.position = start;
    hull.quaternion.set_from_axis_angle(&Vector3::new(0., 1., 0.), yaw);
    hull.velocity = Vector3::new(v8math::sin(yaw), 0., v8math::cos(yaw));
    hull.velocity.multiply_scalar(hull.flight.config.max_speed);
    hull.flight.state = Some(crate::flight::FlightState::Flying);
    let keys = FlightInput { forward: 1., right: 0., turn: 0., bot: f64::from(u8::from(bot)), ..FlightInput::default() };
    let mut open = RegionWorld { env: world.fleet.flight_env.clone().unwrap(), ..Default::default() };
    let mut path = Vec::new();
    for _ in 0..60 * 60 {
        hull.flyer_tick(&mut open, 1. / 60., &keys, Some(&keys));
        if !hull.alive { break; }
        let mut nose = Vector3::new(0., 0., 1.);
        nose.apply_quaternion(&hull.quaternion);
        let off = v8math::atan2(nose.x, nose.z) - yaw;
        path.push((hull.position, v8math::abs(v8math::atan2(v8math::sin(off), v8math::cos(off)))));
        if done(&hull.position) { break; }
    }
    // The world keeps the craft as it stood on its pad.
    if f2::active_in(&world.fleet) { f2::recycle_in(world, hull); }
    path
}

/// The battles shared out among a few threads; how many craft were flown.
fn check(root: std::path::PathBuf, family: GameFamily, battles: &[(String, String)]) -> usize {
    const THREADS: usize = 4;
    let (flown, wrong) = std::thread::scope(|scope| {
        let parts: Vec<_> = (0..THREADS).map(|part| {
            let mine: Vec<_> = battles.iter().skip(part).step_by(THREADS).cloned().collect();
            let root = root.clone();
            std::thread::Builder::new().stack_size(32 << 20).spawn_scoped(scope, move || fly_out(root, family, &mine)).unwrap()
        }).collect();
        parts.into_iter().map(|part| part.join().unwrap()).fold((0, Vec::new()), |(count, mut all), (flown, wrong)| {
            all.extend(wrong);
            (count + flown, all)
        })
    });
    println!("{flown} craft flown");
    assert!(wrong.is_empty(), "{wrong:#?}");
    flown
}

fn fly_out(root: std::path::PathBuf, family: GameFamily, battles: &[(String, String)]) -> (usize, Vec<String>) {
    let files = match family {
        GameFamily::Swbf1 => bfe_content::files::DirFiles::new(root, family),
        GameFamily::Swbf2 => bfe_content::files::DirFiles::from_resolved_root(root, family),
    };
    let mut flown = BTreeSet::new();
    let mut wrong = Vec::new();
    for (map, side) in battles {
        let context = Context::new();
        let options = Options { family, map: map.clone(), side: side.clone(), mode: "con".into(), seed: 1,
            bots: Bots { fielded: false, ..Default::default() }, ..Default::default() };
        let admitted = match family {
            GameFamily::Swbf1 => context.world_network_admit(&files, &options).map(drop),
            GameFamily::Swbf2 => context.world_network_admit_mission(&files, &options, &MissionSelection {
                family, map: map.clone(), era: "gcw".into(), mode: "con".into(), seed: 1,
            }, MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() }).map(drop),
        };
        if let Err(e) = admitted {
            println!("{map} {side}: no battle ({e:?})");
            continue;
        }
        context.owned(|world| {
            let boundary = crate::battle::f4_tail::battlefield_mut_for_test(world).unwrap().boundary.clone();
            let env = world.fleet.flight_env.clone();
            let mut classes = BTreeSet::new();
            let crafts: Vec<_> = world.sim.store.vehicles.vehicles.clone().into_iter().filter(|&r| {
                let v = world.sim.store.vehicle.get(r).unwrap();
                v.alive && v.flying && classes.insert(string_text(world, v.name))
            }).collect();
            for craft in crafts {
                let env = env.as_ref().expect("a battle with aircraft has a flight environment");
                let name = string_text(world, world.sim.store.vehicle.get(craft).unwrap().name);
                let (lo, hi) = env.extent.expect("the bots' extent");
                assert!(env.bounds.is_none(), "{map}: a stock map names no box of its own");
                let outside = |p: &Vector3| boundary.outside(crate::ai::nav::math::Vec3 { x: p.x, y: p.y, z: p.z });
                let start = world.sim.store.vehicle.get(craft).unwrap().position;
                let height = env.ceiling.unwrap_or(env.max_fly_height) - 5.;
                let start = Vector3::new(start[0], height, start[2]);
                let (mut warned, mut turned, mut nearest, mut farthest, mut early) = (0, 0, f64::INFINITY, 0f64, 0);
                for course in 0..COURSES {
                    let yaw = f64::from(course) * std::f64::consts::TAU / f64::from(COURSES);
                    let mut left = 0;
                    let path = fly(world, craft, start, yaw, false, |p| { left += u32::from(left > 0 || outside(p)); left > 600 });
                    let out = path.iter().position(|(p, _)| outside(p));
                    if let Some(out) = out {
                        warned += 1;
                        let far = path[out].0.distance_to(&start);
                        (nearest, farthest) = (js_min(nearest, far), js_max(farthest, far));
                    }
                    // Out to the boundary and through the ten seconds after it, no turn he did not make.
                    let until = out.map_or(path.len(), |out| (out + 600).min(path.len()));
                    if let Some(at) = path[..until].iter().position(|(_, off)| *off > 0.05) {
                        turned += 1;
                        early += usize::from(out.is_none_or(|out| at < out));
                    }
                    // A bot on the same course stays by the map. Forty seconds take every craft across it.
                    let mut ticks = 0;
                    for (p, _) in fly(world, craft, start, yaw, true, |_| { ticks += 1; ticks == 40 * 60 }) {
                        let past = [lo[0] - p.x, p.x - hi[0], lo[2] - p.z, p.z - hi[2]];
                        assert!(past.iter().all(|m| *m < 150.), "{map} {name}: a bot flew {past:?} m past the map");
                    }
                }
                println!("{map} {side} {name}: extent x {:.0}..{:.0} z {:.0}..{:.0}; warned on {warned} of {COURSES} courses, {nearest:.0} to {farthest:.0} m out; turned back on {turned}, {early} of them before the warning",
                    lo[0], hi[0], lo[2], hi[2]);
                if turned != 0 { wrong.push(format!("{map} {name}: turned back on {turned} courses, {early} before the warning")); }
                if !boundary.empty() && warned != COURSES { wrong.push(format!("{map} {name}: warned on {warned} of {COURSES} courses")); }
                flown.insert(format!("{map} {name}"));
            }
        }).unwrap();
    }
    (flown.len(), wrong)
}

fn maps(root: &std::path::Path) -> Vec<String> {
    let mut maps: Vec<String> = std::fs::read_dir(root.join("maps")).unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    maps.sort();
    maps
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn a_2004_pilot_reaches_every_maps_boundary_unturned() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"));
    let battles: Vec<_> = maps(&root).into_iter().flat_map(|map| ["rep", "all"].map(|side| (map.clone(), side.into()))).collect();
    assert!(check(root, GameFamily::Swbf1, &battles) > 0);
}

/// The one 2005 ground map with aircraft: Hoth's snowspeeders.
#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_PREPARED"]
fn a_2005_pilot_reaches_a_ground_maps_boundary_unturned() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    assert!(check(root, GameFamily::Swbf2, &[("hot1".into(), "all".into())]) > 0);
}
