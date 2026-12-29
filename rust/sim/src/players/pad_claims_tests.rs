//! On foot a gamepad may refine travel. A client that claims every button
//! down and both sticks deflected gets no change to aim, actions or fire.
use crate::gen::{IfEdge, Unit};
use crate::players::commands::{apply, Command};
use crate::players::owner::{Player, Players, Swbf2Names};
use bfe_family::GameFamily;

/// A soldier's state and shadow after four ticks of one invented command stream.
fn soldier_after(family: GameFamily, gamepad: Option<([f64; 4], u32)>, expected: [f64; 2]) -> Vec<(Unit, String)> {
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
        let mut shadow = players.shadows[unit.slot as usize].clone();
        let intent = shadow.intent.as_mut().unwrap();
        assert!((intent.forward - expected[0]).abs() < 1e-12 && (intent.right - expected[1]).abs() < 1e-12);
        // Compare every other field against the keyboard stream.
        (intent.forward, intent.right) = (0., 0.);
        states.push((body, format!("{shadow:?}")));
    }
    states
}

#[test]
fn a_claimed_controller_changes_only_bounded_foot_movement_in_either_game() {
    for family in GameFamily::ALL {
        let mouse = soldier_after(family, None, [1., 1.]);
        for (claim, expected) in [
            (([0.; 4], 0), [1., 1.]),
            (([1., -1., 1., -1.], 0xffff), [std::f64::consts::FRAC_1_SQRT_2; 2]),
            (([-0.3, 0.9, 0.2, -0.5], 1), [0.5, 0.2]),
            (([0., 0., 0.03, -0.25], 0), [0.25, 0.03]),
        ] {
            assert!(soldier_after(family, Some(claim), expected) == mouse, "{family:?} {claim:?}");
        }
    }
}

#[test]
fn foot_stick_never_revives_cleared_holds_or_accepts_invalid_axes() {
    use crate::players::commands::foot_movement;
    assert_eq!(foot_movement([0.; 2], [1., 0.]), [0.; 2]);
    let keys = [1., -1.];
    for axis in [f64::NAN, f64::INFINITY, -1.01, 1.01] {
        assert_eq!(foot_movement(keys, [axis, 0.1]), keys);
        assert_eq!(foot_movement(keys, [0.1, axis]), keys);
    }
}
