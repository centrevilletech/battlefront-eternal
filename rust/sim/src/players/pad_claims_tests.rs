//! Online fairness for controller players. A command's gamepad field is read only by a
//! flown seat, as its stick; nothing on the wire asks for aim help. A client that claims
//! a controller on foot, with any axes and every button down, therefore gets exactly what
//! the same keys, look counts and trigger edges give a keyboard and mouse player.
use crate::gen::{IfEdge, Unit};
use crate::players::commands::{apply, Command};
use crate::players::owner::{Player, Players, Swbf2Names};
use bfe_family::GameFamily;

/// A soldier's state and shadow after four ticks of one invented command stream.
fn soldier_after(family: GameFamily, gamepad: Option<([f64; 4], u32)>) -> Vec<(Unit, String)> {
    let mut world = crate::world::owner::World::new();
    world.movement.select_family(family).unwrap();
    crate::units::f3::f3_init_in(&mut world, 0, 0., 0);
    let unit = world.sim.store.unit.insert(Unit { generation: 1., alive: true, network_human: Some(true), ..Default::default() });
    crate::units::f3::adopt_for_test_in(&mut world, unit);
    let mut players = Players::new();
    players.activate(&mut world.sim.strings, 1);
    if family == GameFamily::Swbf2 {
        players.names.as_mut().unwrap().swbf2 = Some(Swbf2Names::new(&mut world.sim.strings));
    }
    let key = players.admit(Player::new(0, 0., 4)).unwrap();
    players.pool.get_mut(key).unwrap().reliable_fire = true;
    let down = ["KeyW", "KeyD", "ShiftLeft", "Mouse0"].map(|code| world.sim.strings.intern_str(code));
    let presses = ["reload", "crouch", "targetLock"].map(|action| world.sim.strings.intern_str(action));
    let looks = [[37., -12.], [-5., 3.]];
    let mut states = Vec::new();
    for tick in 1..=4u32 {
        let tick = f64::from(tick);
        let p = players.pool.get_mut(key).unwrap();
        assert!(p.controls.accept(1., tick, 1., &down, if tick == 1. { &presses } else { &[] }));
        let edge = IfEdge { id: tick, tick, button: 0., pressed: tick != 2., generation: 1., ..Default::default() };
        assert!(crate::input::fire::push(&mut p.fire.state, Some(edge), true, true, true, tick));
        let command = Command { mouse_scale: Some(1.), first_person: Some(true), view_tick: Some(tick - 1.), gamepad, ..Default::default() };
        apply(&mut world, &mut players, key, unit, &command, &looks, tick, 1., 0.);
        let body = world.sim.store.unit.get(unit).unwrap().clone();
        states.push((body, format!("{:?}", players.shadows[unit.slot as usize])));
    }
    states
}

#[test]
fn a_claimed_controller_changes_nothing_for_a_soldier_in_either_game() {
    for family in GameFamily::ALL {
        let mouse = soldier_after(family, None);
        assert!(mouse.iter().any(|(_, shadow)| shadow.contains("forward: 1.0")), "the stream moves the soldier");
        for claim in [([0.; 4], 0), ([1., -1., 1., -1.], 0xffff), ([-0.3, 0.9, 0.2, -1.], 1)] {
            assert!(soldier_after(family, Some(claim)) == mouse, "{family:?} {claim:?}");
        }
    }
}
