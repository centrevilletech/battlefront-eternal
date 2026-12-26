//! A hailfire's driver of the prepared Battlefront II game marks an enemy soldier
//! with the lock control, keeps him as he comes to stand behind, and lets him go.
//! The hull's own data lets its gun lock on soldiers, never on vehicles.
use crate::abi::context::Context;
use crate::gen::*;
use crate::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options};
use bfe_content::files::DirFiles;
use bfe_family::GameFamily;

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn a_driver_marks_from_his_seat_and_lets_go() {
    let c = Context::new();
    let options = Options {
        family: GameFamily::Swbf2, map: "geo1".into(), side: "cis".into(), mode: "con".into(), seed: 59,
        unit: Some("cis_inf_rocketeer".into()), bots: Bots::default(), ..Default::default()
    };
    let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), GameFamily::Swbf2);
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: options.map.clone(), era: "cw".into(), mode: options.mode.clone(), seed: options.seed,
    };
    let admission = c.world_admit_mission(&files, &options, &selection, MissionPreferences {
        direct_spawn: true, bots_per_team: Some(1), ..Default::default()
    }).unwrap();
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
    const BOARD: i32 = 120;
    const PRESS: i32 = 300;
    const BEHIND: i32 = 500;
    const HOLD: i32 = 800;
    let (mut marked, mut cleared) = (None, None);
    for n in 1..=900 {
        let tick = f64::from(n);
        let at = tick * 1000. / 60.;
        if n == BOARD {
            c.owned(|w| {
                let name = w.sim.strings.intern_str("cis_tread_hailfire");
                let st = &w.sim.store;
                let hull = st.vehicles.vehicles.iter().copied().find(|&r| st.vehicle.get(r).is_some_and(|v| v.alive && v.name == name)).expect("a hailfire");
                let hull_life = st.vehicle.get(hull).unwrap().target_generation;
                let result = crate::vehicles::module::f2::live_seats::command_in(w, F2SeatCommand {
                    op: F2SeatOp::Board, unit: Some(unit), unit_life: life, hull: Some(hull), hull_life, index: 0.0, ..Default::default()
                });
                assert!(result.accepted, "he boards");
            }).unwrap();
        }
        // One enemy stands 15 m ahead of the seat, later behind it.
        let enemy = c.owned(|w| {
            let view = super::seat_view_in(w, unit)?;
            let own = w.sim.store.unit.get(unit).unwrap().team;
            let enemy = w.sim.store.units.list.iter().find_map(|&m| match m {
                Member::Unit(r) => w.sim.store.unit.get(r).filter(|u| u.team != own && u.alive && u.seat.is_none()).map(|_| r),
                _ => None,
            })?;
            let reach = if n < BEHIND { 15. } else { -15. };
            let UnitBody::Soldier(s) = &mut w.sim.store.unit.get_mut(enemy).unwrap().soldier else { panic!("a clone") };
            s.position = [view.eye.x + view.aim.x * reach, view.eye.y, view.eye.z + view.aim.z * reach];
            (s.previous, s.settled) = (s.position, s.position);
            Some(enemy)
        }).unwrap();
        let lock = (PRESS..PRESS + 6).contains(&n) || (HOLD..HOLD + 40).contains(&n);
        c.owned(|w| {
            let codes = lock.then(|| w.sim.strings.intern_str("KeyQ")).into_iter().collect();
            let entry = ImEntry { identity: tick, sequence: tick, tick, generation: life, look_total: Some([0.; 2]), codes, ..Default::default() };
            let result = w.input.mailboxes.get_mut(h.mailbox as usize).unwrap().run(ImInput {
                op: ImOperation::Push, epoch_matches: true, entry: Some(entry), tick: tick - 1., ..Default::default()
            }, &mut w.sim.strings);
            assert!(result.accepted);
        }).unwrap();
        c.players_input(h.player, at, 1., 1).unwrap();
        let result = c.world_tick(WorldTickInput {
            dt: 1. / 60., tick, clock, at, units: c.world_prepare_units().unwrap(),
            live: true, ai: true, mouse_scale: 1., ..Default::default()
        }).unwrap();
        assert!(result.accepted, "tick {n}");
        clock = result.clock;
        if n <= BOARD { continue; }
        c.owned(|w| {
            assert!(w.sim.store.unit.get(unit).unwrap().seat.is_some(), "still seated, tick {n}");
            if let Some((target, _)) = super::marked_in(w, unit.slot, life) {
                marked.get_or_insert(n);
                assert_eq!(Some(target), enemy.map(|r| super::Target::Member(Member::Unit(r))));
            } else if marked.is_some() {
                cleared.get_or_insert(n);
            }
        }).unwrap();
    }
    assert_eq!(marked, Some(PRESS), "a press marks");
    assert!(cleared.is_some_and(|n| (HOLD + 18..HOLD + 21).contains(&n)), "kept until the hold lets go: {cleared:?}");
}
