//! What the connections' bodies hand the unit and hull phases each tick:
//! their intent rows and network shot facts (preparePhase's
//! rows for network humans) and the network pilots' flight keys
//! (prepareStep's flight rows). The host still writes rows
//! for bodies it drives itself; these are written beside them.
use super::owner::{Flight, Players, Shot, UnitShadow};
use crate::flight::model::FlightInput;
use crate::gen::*;
use crate::world::owner::World;

fn edge(shot: &Shot, button: f64) -> CbEdge {
    CbEdge { button, id: Some(shot.draw.unwrap_or(shot.id)), late: Some(shot.late), aim_yaw: shot.aim_yaw, aim_pitch: shot.aim_pitch }
}

/// preparePhase's row loop for the bodies the connections own: every body
/// that is a network human's or still carries a player's network facts,
/// except a bot whose intent is native and has nothing network to say.
pub fn write(w: &mut World, players: &mut Players) {
    players.scratch.clear();
    players.scratch.extend_from_slice(crate::units::f3::built_in(&w.units));
    players.rows.clear();
    players.tails.clear();
    let mut networks = 0u32;
    for i in 0..players.scratch.len() {
        let r = players.scratch[i];
        let slot = r.slot as usize;
        players.reserve_shadows(slot + 1);
        let context = crate::recon::module::context_in(w, r);
        let remote_first_person = context.and_then(|c| w.sim.store.recon_context.get(c)).is_some_and(|c| c.first_person);
        let native = crate::units::f3::native_intent_owned_in(&w.units, r);
        let Some(u) = w.sim.store.unit.get(r) else { continue };
        if u.removed { continue; }
        let shadow = &mut players.shadows[slot];
        // The connection left this body (its life ended, or a bot took the
        // slot): what the controls kept on it goes with it, so the bot gets
        // no connection row and the row list stays within its 65.
        if u.network_human != Some(true) { if shadow.network.is_some() || shadow.intent.is_some() || !matches!(shadow.flight, Flight::Absent) { *shadow = UnitShadow::default(); } continue; }
        let has_network = shadow.network.is_some();
        let fresh = std::mem::replace(&mut shadow.fresh, false);
        if native && !has_network && !remote_first_person { continue; }
        // The host's unit object kept what the controls wrote until the
        // next publication; the row carries that, else the published intent.
        let intent = if native { None } else { Some(if fresh { shadow.intent.clone().unwrap_or_else(|| u.intent.clone()) } else { u.intent.clone() }) };
        let network_index = if has_network { networks += 1; networks - 1 } else { 0 };
        players.rows.push(F3PhaseInput { key: F3UnitKey::of(r, u), bot_target: None, bot_target_set: false, intent, remote_first_person, has_network, network_index });
    }
    // networkShotFor consumes this sparse tail after all intent rows, in
    // the bodies' order, first press a button.
    for i in 0..players.scratch.len() {
        let r = players.scratch[i];
        let Some(u) = w.sim.store.unit.get(r) else { continue };
        if u.removed || u.network_human != Some(true) { continue; }
        let Some(facts) = players.shadows.get(r.slot as usize).and_then(|s| s.network) else { continue };
        let [first, second] = facts.shots;
        players.tails.push(F3PhaseNetwork {
            network: F3NetworkView { view: facts.view, lead: facts.lead, playout: facts.playout,
                fire0: first.map_or(0.0, |s| s.id), fire1: second.map_or(0.0, |s| s.id),
                view0: first.and_then(|s| s.view_tick), view1: second.and_then(|s| s.view_tick) },
            edge_list: true, edge0: first.as_ref().map(|s| edge(s, 0.0)), edge1: second.as_ref().map(|s| edge(s, 1.0)), edge: None,
        });
    }
    let dropped = crate::units::f3::connection_rows_in(&mut w.units, &players.rows, &players.tails);
    if dropped > 0 { players.faults = players.faults.wrapping_add(1); }
}

/// flightKeys of `{}`: every key undefined.
fn no_keys() -> FlightInput {
    let nan = f64::NAN;
    FlightInput { forward: nan, right: nan, turn: nan, pitch: nan, up: nan, down: nan, takeoff: nan, stick_x: None, stick_y: None,
        boost: nan, trick: nan, immelmann: nan, roll_lock: nan, target_lock: nan, bot: nan, response_curve: nan, no_assist: false }
}

/// prepareStep's flight rows: only network pilot keys remain foreign. A
/// flying hull whose pilot seat holds a network human with flight keys
/// gets them; any other flying hull gets none.
pub fn flights(w: &mut World, players: &Players) {
    for i in 0..w.sim.store.vehicles.vehicles.len() {
        let hull = w.sim.store.vehicles.vehicles[i];
        let Some(v) = w.sim.store.vehicle.get(hull) else { continue };
        // A 2005 ground hull's driver keys carry his boost request (seat_keys); a 2004 ground hull has none.
        if !v.flying && w.movement.family() != bfe_family::GameFamily::Swbf2 { continue; }
        let pilot = v.seats.first().and_then(|s| s.lease).and_then(|l| w.sim.store.seat_lease.get(l)).and_then(|l| l.unit);
        let keys = pilot.and_then(|u| {
            if w.sim.store.unit.get(u)?.network_human != Some(true) { return None; }
            match players.shadows.get(u.slot as usize).map(|s| s.flight) {
                Some(Flight::Keys(keys)) => Some(keys),
                Some(Flight::Empty) => Some(no_keys()),
                _ => None,
            }
        });
        crate::vehicles::module::network_flight_in(w, hull, keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::owner::NetworkFacts;

    // A network human's body gets a connection row with its facts; when the
    // connection leaves and a bot's life reuses the slot, the facts go and
    // the bot gets no row.
    #[test]
    fn a_bot_reusing_a_connections_slot_gets_no_connection_row() {
        let mut w = World::new();
        crate::units::f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        let r = w.sim.store.unit.insert(Unit { alive: true, generation: 1.0, network_human: Some(true), ..Default::default() });
        crate::units::f3::adopt_for_test_in(&mut w, r);
        let mut players = Players::new();
        players.shadow(r.slot).network = Some(NetworkFacts { shots: [None, None], view: Some(3.0), lead: Some(1.0), playout: Some(10.0) });
        write(&mut w, &mut players);
        assert_eq!(crate::units::f3::connection_rows_written_in(&w.units), (1, 1));
        assert_eq!(players.faults, 0);
        // His life ends and a bot takes the slot.
        { let u = w.sim.store.unit.get_mut(r).unwrap(); u.generation = 2.0; u.network_human = Some(false); }
        write(&mut w, &mut players);
        assert_eq!(crate::units::f3::connection_rows_written_in(&w.units), (0, 0));
        assert!(players.shadows[r.slot as usize].network.is_none());
        // Another connection's life in the slot starts from blank facts.
        { let u = w.sim.store.unit.get_mut(r).unwrap(); u.generation = 3.0; u.network_human = Some(true); }
        write(&mut w, &mut players);
        assert_eq!(crate::units::f3::connection_rows_written_in(&w.units), (1, 0));
    }
}

#[cfg(test)]
mod ground_controls {
    use crate::abi::context::Context;
    use crate::gen::*;
    use crate::players::owner::Flight;
    use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Options};
    use bfe_family::GameFamily;

    #[test]
    #[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
    fn drive_ground_hulls_through_the_player_mailbox() {
        // Give the bots time to crew the walkers. The Hailfire starts empty.
        drive("uta1", "rep_walk_oneman_atst", 240, 16);
        drive("geo1", "rep_walk_atte", 600, 32);
        drive("geo1", "cis_tread_hailfire", 35, 0);
    }

    fn drive(map: &str, class: &str, board: u32, bots: u32) {
        let root = std::env::var_os("BFE_SWBF2_PREPARED").unwrap();
        let files = bfe_content::files::DirFiles::from_resolved_root(root, GameFamily::Swbf2);
        let selection = MissionSelection { family: GameFamily::Swbf2, map: map.into(), era: "cw".into(), mode: "con".into(), seed: 59 };
        let options = Options { family: selection.family, map: map.into(), mode: selection.mode.clone(),
            seed: selection.seed, side: "rep".into(), ..Default::default() };
        let c = Context::new();
        let (admission, journal) = c.world_mission_content(&files, &options, &selection, MissionPreferences {
            direct_spawn: true, bots_per_team: Some(bots), ..Default::default()
        }).unwrap();
        let h = admission.handles;
        let resources = &journal.resources;
        let definitions = resources.definitions.registry.definitions().cloned().collect::<Vec<_>>();
        let (explosions, host) = crate::host::mission_content_tables(&c, h.store_source, &resources.registry,
            &definitions, &resources.building_sources).unwrap();
        c.world_step_init(admission.setup).unwrap();
        c.world_host_start(Some(crate::host::Capture {
            combat: h.combat, presentation: h.presentation, store_source: h.store_source, explosions,
        }), host).unwrap();
        c.world_host_client(h.player, h.edges).unwrap();
        let (unit, life) = c.owned(|w| {
            let player = w.input.players.pool.get(h.player as usize).unwrap();
            let view = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, player.character.as_ref().unwrap()).unwrap();
            let unit = view.unit.unwrap();
            (unit, w.sim.store.unit.get(unit).unwrap().generation)
        }).unwrap();
        let mut clock = WorldClockState { hz: 60., dt: 1. / 60., max_steps: 8., budget: 0.035, max_debt: 8., ..Default::default() };
        let mut target = None;
        for n in 1..=board + 140 {
            let tick = f64::from(n);
            let at = tick * 1000. / 60.;
            let age = n.checked_sub(board);
            if age == Some(0) {
                // Only place the soldier in reach. Use, seat changes, steering
                // and exit all go through the connection and the live world.
                target = Some(c.owned(|w| {
                    let name = w.sim.strings.intern_str(class);
                    let st = &mut w.sim.store;
                    let hull = st.vehicles.vehicles.iter().copied().find(|&r| {
                        let v = st.vehicle.get(r).unwrap();
                        v.alive && v.name == name && v.seats[0].lease.is_some() == (bots > 0)
                    }).expect(class);
                    let v = st.vehicle.get(hull).unwrap();
                    let [x, y, z] = v.item_center;
                    let UnitBody::Soldier(s) = &mut st.unit.get_mut(unit).unwrap().soldier else { panic!() };
                    s.air = None;
                    s.aim_yaw = 0.;
                    s.aim_pitch = 0.;
                    s.position = [x, y - 1.7, z - v.radius - 0.5];
                    s.previous = s.position;
                    s.settled = s.position;
                    (hull, v.position, v.seats.len() > 1)
                }).unwrap());
            }
            let gun = target.is_some_and(|(_, _, multiple)| multiple);
            let codes: &[&str] = match age {
                Some(0) => &["KeyW", "ShiftLeft"],
                Some(1..=60) | Some(120..=139) => &["KeyW"],
                Some(61..=80) => &["KeyD"],
                Some(81..=99) => &["KeyS"],
                Some(100..=119) if gun => &["KeyW", "NumpadMultiply"],
                _ => &[],
            };
            let action = match age {
                Some(0 | 140) => Some("use"),
                Some(100) if gun => Some("nextPrimary"),
                Some(120) if gun => Some("previousPrimary"),
                _ => None,
            };
            c.owned(|w| {
                let entry = ImEntry { identity: tick, sequence: tick, tick, generation: life,
                    codes: codes.iter().map(|s| w.sim.strings.intern_str(s)).collect(),
                    look_total: Some([if age >= Some(75) { 400. } else { 0. }, 0.]), ..Default::default() };
                let result = w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(ImInput {
                    op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
                }, &mut w.sim.strings);
                assert!(result.accepted);
            }).unwrap();
            c.players_input(h.player, at, 1., 1).unwrap();
            if let Some(action) = action {
                let id = c.owned(|w| w.sim.strings.intern_str(action)).unwrap();
                let result = c.players_actions(h.player, &PlayerActions { same_epoch: true, payload_valid: true,
                    human_valid: true, tick: tick - 1., at, entry: IaEntry {
                        id: tick, tick, generation: life, actions: vec![id], ..Default::default()
                    }, ..Default::default() }).unwrap().unwrap();
                assert!(result.accepted);
            }
            let result = c.world_tick(WorldTickInput { dt: 1. / 60., tick, clock: clock.clone(), at,
                units: c.world_prepare_units().unwrap(), live: true, ai: true, mouse_scale: 1., ..Default::default() }).unwrap();
            assert!(result.accepted, "{class} tick {n}");
            clock = result.clock;
            let Some((hull, start, _)) = target else { continue };
            c.owned(|w| {
                let st = &w.sim.store;
                let u = st.unit.get(unit).unwrap();
                let v = st.vehicle.get(hull).unwrap();
                if age == Some(140) {
                    assert!(u.seat.is_none(), "{class} exit");
                    return;
                }
                let index = usize::from(gun && matches!(age, Some(100..=119)));
                assert_eq!(u.seat, v.seats[index].lease, "{class} tick {n}");
                let seat = st.seat_lease.get(u.seat.unwrap()).unwrap();
                assert_eq!((seat.unit, seat.generation), (Some(unit), life));
                let input = &seat.input;
                match age {
                    Some(0) => assert!(matches!(w.input.players.shadows[unit.slot as usize].flight, Flight::Keys(k) if k.boost == 1.)),
                    Some(60) => assert!(v8math::hypot(v.position[0] - start[0], v.position[2] - start[2]) > 0.5),
                    Some(65) => assert_eq!(input.right, 1.),
                    Some(85) => assert_eq!(input.forward, -1.),
                    Some(100..=119) if gun => {
                        assert_eq!((input.forward, input.turn), (0., 1.));
                        assert_eq!(v.seats[0].look_yaw, None);
                    }
                    Some(120) => assert_eq!(input.forward, 1.),
                    _ => {}
                }
            }).unwrap();
        }
    }
}
