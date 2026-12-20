//! Exercise the actual gunner rig and ordnance in both prepared Geonosis battles.
use crate::abi::context::Context;
use crate::gen::*;
use crate::host::journal::Event;
use crate::vehicles::pose::aim_vector;
use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
use bfe_content::files::DirFiles;
use bfe_family::GameFamily;

#[test]
#[ignore = "requires prepared Battlefront content in BFE_CONTENT_DIR"]
fn atte_main_gun_2004() {
    exercise(GameFamily::Swbf1);
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn atte_main_gun_2005() {
    exercise(GameFamily::Swbf2);
}

fn exercise(family: GameFamily) {
    let c = Context::new();
    let options = Options {
        family, map: "geo1".into(), side: "rep".into(), mode: "con".into(), seed: 59,
        bots: Bots { fielded: false, ..Default::default() }, ..Default::default()
    };
    let admission = match family {
        GameFamily::Swbf1 => {
            let files = DirFiles::new(std::env::var_os("BFE_CONTENT_DIR").unwrap(), family);
            c.world_admit(&files, &options).unwrap()
        }
        GameFamily::Swbf2 => {
            let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), family);
            let selection = MissionSelection {
                family, map: options.map.clone(), era: "cw".into(), mode: options.mode.clone(), seed: options.seed,
            };
            c.world_admit_mission(&files, &options, &selection, MissionPreferences {
                direct_spawn: true, bots_per_team: Some(0), ..Default::default()
            }).unwrap()
        }
    };
    let h = admission.handles;
    c.world_step_init(admission.setup).unwrap();
    c.world_host_start(None, Default::default()).unwrap();
    c.world_host_client(h.player, h.edges).unwrap();
    let (unit, life) = c.owned(|w| {
        let player = w.input.players.pool.get(h.player as usize).unwrap();
        let view = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap();
        let unit = view.unit.unwrap();
        (unit, w.sim.store.unit.get(unit).unwrap().generation)
    }).unwrap();
    let mut clock = WorldClockState {
        hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default()
    };
    let mut target = None;
    let mut cursor = 0;
    let mut shots = Vec::new();
    let mut fire_at = 120;
    let mut held = false;
    let mut edge = 0.;
    for n in 1..=480 {
        let tick = f64::from(n);
        let at = tick * 1000. / 60.;
        if n == 35 {
            // Put the soldier in reach. Boarding, walking, changing seats, looking and
            // firing all use the player's normal connection to the running battle.
            target = Some(c.owned(|w| {
                let name = w.sim.strings.intern_str("rep_walk_atte");
                let st = &mut w.sim.store;
                let hull = st.vehicles.vehicles.iter().copied().find(|&r| {
                    let v = st.vehicle.get(r).unwrap();
                    v.alive && v.name == name && v.seats[0].lease.is_none()
                }).expect("unoccupied AT-TE");
                let v = st.vehicle.get(hull).unwrap();
                let [x, y, z] = v.item_center;
                let UnitBody::Soldier(s) = &mut st.unit.get_mut(unit).unwrap().soldier else { panic!() };
                s.air = None;
                s.aim_yaw = 0.;
                s.aim_pitch = 0.;
                s.position = [x, y - 1.7, z - v.radius - 0.5];
                s.previous = s.position;
                s.settled = s.position;
                (hull, v.position)
            }).unwrap());
        }
        let key = match n {
            36..=80 => Some("KeyW"),
            _ if n >= fire_at && n % 12 < 6 => Some("Mouse0"),
            _ => None,
        };
        // Cumulative mouse counts. Clear the 2004 seat's initial depression
        // on the first aim, then swing across the hull and below level.
        let look = match n {
            ..=81 => [0.; 2],
            _ if shots.is_empty() => [-640., -480.],
            _ => [640., 256.],
        };
        c.owned(|w| {
            let entry = ImEntry {
                identity: tick, sequence: tick, tick, generation: life, look_total: Some(look),
                codes: key.into_iter().map(|k| w.sim.strings.intern_str(k)).collect(), ..Default::default()
            };
            let result = w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(ImInput {
                op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
            }, &mut w.sim.strings);
            assert!(result.accepted);
        }).unwrap();
        c.players_input(h.player, at, 1., 1).unwrap();
        if held != (key == Some("Mouse0")) {
            held = !held;
            edge += 1.;
            let accepted = c.players_fire(h.player, &PlayerFire {
                epoch_one: true, pressed_valid: true, tick: tick - 1., at,
                edge: IfEdge { id: edge, tick, generation: life, button: 0., pressed: held, ..Default::default() },
            }).unwrap();
            assert_ne!(accepted, 0, "fire edge {edge}");
        }
        if n == 35 || n == 81 {
            let action = if n == 35 { "use" } else { "nextPrimary" };
            let id = c.owned(|w| w.sim.strings.intern_str(action)).unwrap();
            let result = c.players_actions(h.player, &PlayerActions {
                same_epoch: true, payload_valid: true, human_valid: true, tick: tick - 1., at,
                entry: IaEntry { id: tick, tick, generation: life, actions: vec![id], ..Default::default() },
                ..Default::default()
            }).unwrap().unwrap();
            assert!(result.accepted);
        }
        let result = c.world_tick(WorldTickInput {
            dt: 1. / 60., tick, clock, at, units: c.world_prepare_units().unwrap(),
            live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {n}");
        clock = result.clock;
        let Some((hull, start)) = target else { continue };
        let mut shot = None;
        c.world_host_journal(|journal| journal.capture(&mut cursor, |record| {
            if let Event::MountedShot { source: Some(source), seat, position, direction, .. } = &record.event {
                assert_eq!((source.id, source.generation), (unit.slot, life));
                assert_eq!(*seat, 1.);
                shot = Some((*position, *direction));
            }
        })).unwrap();
        c.owned(|w| {
            let st = &w.sim.store;
            let v = st.vehicle.get(hull).unwrap();
            let seat = st.unit.get(unit).unwrap().seat.expect("aboard");
            assert_eq!(Some(seat), v.seats[usize::from(n >= 81)].lease, "tick {n}");
            if n == 81 {
                assert!(v8math::hypot(v.position[0] - start[0], v.position[2] - start[2]) > 0.1, "walk");
            }
            let Some((origin, direction)) = shot else { return };
            let gun = &v.seats[1];
            let pose = &w.fleet.poses[hull.slot as usize].as_ref().unwrap().pose;
            let weapon = &pose.rig.seats[1].weapons[0];
            assert!(weapon.muzzles.iter().any(|m| {
                let world = &pose.rig.tree.node(m.fire_node).matrix_world.elements;
                (0..3).all(|i| (world[12 + i] - origin[i]).abs() < 1e-6)
            }), "origin {origin:?} missed the gun muzzle");
            let matches = |owner, from: [f64; 3], dir: [f64; 3]| {
                matches!(owner, OrdnanceOwner::Unit(who) if who == unit)
                    && (0..3).all(|i| (from[i] - origin[i]).abs() < 1e-6 && (dir[i] - direction[i]).abs() < 1e-6)
            };
            assert!(st.round.iter().any(|(_, r)| matches(r.owner, r.launch_position, r.desired))
                || st.bolt.iter().any(|(_, b)| {
                    let from = std::array::from_fn(|i| b.position[i] - b.flown * b.direction[i]);
                    matches(b.owner, from, b.direction)
                }), "missing projectile from {origin:?} along {direction:?}");
            let aimed = aim_vector(gun.aim_yaw, gun.pitch);
            let [x, y, z] = direction;
            assert!(aimed.x * x + aimed.y * y + aimed.z * z > 0.998, "shot {direction:?} vs aim {aimed:?}");
            let sign = if shots.is_empty() { 1. } else { -1. };
            assert!(sign * y > 0.05, "tick {n} pitch {} fired {direction:?}", gun.pitch);
            shots.push((origin, direction));
        }).unwrap();
        if shot.is_some() {
            if shots.len() == 2 { break; }
            fire_at = n + 40;
        }
    }
    assert_eq!(shots.len(), 2);
    let [(a, up), (b, down)] = [shots[0], shots[1]];
    assert!(up[0] * down[2] - down[0] * up[2] > 0.3, "yaw");
    assert!(v8math::hypot(a[0] - b[0], a[2] - b[2]) > 0.5, "muzzle did not move with the gun");
}
