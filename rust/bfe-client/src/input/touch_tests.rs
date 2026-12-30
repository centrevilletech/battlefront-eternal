//! Fingers as winit reports them, down to the command a battle samples. No window, display or
//! game files: the events are made here, several contacts at a time.
use super::*;
use crate::{
    generated_input::{ClientFlightHeld as FlightHeld, ClientHeld as Held},
    input::{battle::BattleCommands, MouseButton, Swbf2Actions},
};
use bfe_interface::Settings;
use winit::{event::DeviceId, keyboard::KeyCode};
use GameFamily::{Swbf1, Swbf2};

const SIZE: [i32; 2] = [1280, 720];
const FOOT: ControlContext = ControlContext::Infantry;

fn touch(id: u32, phase: TouchPhase, at: [f64; 2]) -> Touch {
    Touch {
        device_id: DeviceId::dummy(),
        phase,
        location: at.into(),
        force: None,
        id: id.into(),
    }
}

/// A battle's input with a touch screen on it.
struct Screen {
    pad: TouchPad,
    input: BattleInput,
    seat: Seat,
    tick: u32,
}

impl Screen {
    fn new(game: GameFamily, context: ControlContext) -> Self {
        let mut input = BattleInput::default();
        input.set_profile(game, &Settings::new());
        input.set_context(context);
        input.device.flight_mode = game == Swbf1 && context == ControlContext::Starfighter;
        let mut screen = Self {
            pad: TouchPad::default(),
            input,
            seat: Some((game, context)),
            tick: 0,
        };
        screen.play(true);
        screen
    }

    fn play(&mut self, playing: bool) {
        self.pad.arrange(Layout::new(SIZE, 1., self.seat), playing);
        self.pad.drive(Act::None, self.seat, &mut self.input);
    }

    fn send(&mut self, id: u32, phase: TouchPhase, at: [f64; 2]) -> Act {
        if self.pad.meet(phase) == Meet::Stale {
            return Act::None;
        }
        let act = self.pad.event(&touch(id, phase, at));
        self.pad.drive(act, self.seat, &mut self.input);
        act
    }

    fn down(&mut self, id: u32, at: [f64; 2]) -> Act {
        self.send(id, TouchPhase::Started, at)
    }

    fn to(&mut self, id: u32, at: [f64; 2]) -> Act {
        self.send(id, TouchPhase::Moved, at)
    }

    fn up(&mut self, id: u32) -> Act {
        self.send(id, TouchPhase::Ended, [0.; 2])
    }

    /// Another device takes over, as the window does it.
    fn leave(&mut self) {
        self.pad.leave();
        self.input.release_touch();
    }

    fn button(&self, key: PadKey) -> [f64; 2] {
        self.pad
            .layout()
            .buttons()
            .find(|b| b.key == key)
            .unwrap_or_else(|| panic!("{key:?} is not shown"))
            .at
    }

    fn sample(&mut self) -> (BattleCommands, Swbf2Actions) {
        self.tick += 1;
        self.input
            .sample_battle(self.tick, 1, true, 16. / 9., 1., false)
    }
}

fn holds(commands: &BattleCommands, flag: Held) -> bool {
    commands.0.held & 1 << flag as u8 != 0
}

fn does(commands: &BattleCommands, action: Action) -> bool {
    commands.0.actions & 1 << action as u8 != 0
}

const STICK: [f64; 2] = [220., 520.];
const OPEN: [f64; 2] = [760., 300.];

#[test]
fn three_fingers_move_turn_and_fire_in_one_command() {
    for game in [Swbf1, Swbf2] {
        let mut s = Screen::new(game, FOOT);
        let fire = s.button(PadKey::Rt);
        s.down(1, STICK);
        s.to(1, [STICK[0], STICK[1] - 300.]);
        s.down(2, OPEN);
        s.to(2, [OPEN[0] + 72., OPEN[1] - 36.]);
        s.down(3, fire);
        let (commands, _) = s.sample();
        let (command, look, ..) = &commands;
        assert!(
            holds(&commands, Held::Forward) && !holds(&commands, Held::Backward),
            "{game:?}"
        );
        assert!(
            !holds(&commands, Held::Left) && !holds(&commands, Held::Right),
            "{game:?}"
        );
        assert!(
            (command.foot_axes[0] - 1.).abs() < 1e-6,
            "a full push runs: {:?}",
            command.foot_axes
        );
        // A tenth of the window's height, and half of that up.
        assert!(
            (look.x - LOOK_COUNTS / 10.).abs() < 1e-6 && (look.y + LOOK_COUNTS / 20.).abs() < 1e-6,
            "{look:?}"
        );
        assert!(
            holds(&commands, Held::Primary) && command.primary_count == 1,
            "{game:?}"
        );

        // Fire goes on without another press; the turn was taken once.
        let (commands, _) = s.sample();
        assert!(holds(&commands, Held::Primary) && commands.0.primary_count == 0);
        assert_eq!((commands.1.x, commands.1.y), (0., 0.));

        // Each finger lets go of its own part.
        s.up(3);
        let (commands, _) = s.sample();
        assert!(!holds(&commands, Held::Primary) && holds(&commands, Held::Forward));
        s.up(1);
        let (commands, _) = s.sample();
        assert_eq!((commands.0.held, commands.0.foot_axes), (0, [0.; 2]));
        s.to(2, OPEN);
        assert!(s.sample().0 .1.x < 0., "the view finger still turns");
    }
}

#[test]
fn a_light_push_walks_and_every_direction_is_the_pads() {
    let mut s = Screen::new(Swbf1, FOOT);
    let r = s.pad.layout().stick_radius();
    s.down(1, STICK);
    s.to(1, [STICK[0] + r * 0.5, STICK[1]]);
    let axes = s.sample().0 .0.foot_axes;
    assert!(axes[1] > 0.1 && axes[1] < 0.9 && axes[0] == 0., "{axes:?}");
    for (by, flag) in [
        ([0., -r], Held::Forward),
        ([0., r], Held::Backward),
        ([-r, 0.], Held::Left),
        ([r, 0.], Held::Right),
    ] {
        s.to(1, [STICK[0] + by[0], STICK[1] + by[1]]);
        assert_eq!(s.sample().0 .0.held, 1 << flag as u8);
    }
    // A resting thumb inside the dead zone stands still.
    s.to(1, [STICK[0] + r * 0.1, STICK[1]]);
    assert_eq!(s.sample().0 .0.held, 0);
}

#[test]
fn a_thumb_at_the_screens_edge_can_push_every_way() {
    let mut s = Screen::new(Swbf1, FOOT);
    s.down(1, [2., 700.]);
    let (commands, _) = s.sample();
    assert!(holds(&commands, Held::Left) && holds(&commands, Held::Backward));
    let [middle, knob] = s.pad.stick();
    let r = s.pad.layout().stick_radius();
    assert!(
        middle[0] >= r && middle[1] <= 720. - r,
        "the stick is whole on the screen"
    );
    assert!(distance(middle, knob) <= r + 1e-9);
}

#[test]
fn a_tap_between_two_ticks_acts_once_in_both_games() {
    for game in [Swbf1, Swbf2] {
        for (key, action) in [
            (PadKey::South, Action::Jump),
            (PadKey::East, Action::Crouch),
            (PadKey::West, Action::Reload),
            (PadKey::North, Action::Use),
            (PadKey::Rb, Action::NextPrimary),
            (PadKey::Lb, Action::NextSecondary),
            (PadKey::Rs, Action::Zoom),
        ] {
            let mut s = Screen::new(game, FOOT);
            let at = s.button(key);
            assert_eq!(s.down(7, at), Act::Press(key));
            s.up(7);
            assert!(does(&s.sample().0, action), "{game:?} {key:?}");
            assert!(!does(&s.sample().0, action), "{game:?} {key:?} again");
        }
        let mut s = Screen::new(game, FOOT);
        let alt = s.button(PadKey::Lt);
        s.down(7, alt);
        s.up(7);
        let (commands, _) = s.sample();
        assert_eq!(
            (commands.0.primary_count, commands.0.secondary_count),
            (0, 1),
            "{game:?}"
        );
    }
}

#[test]
fn the_firing_thumb_aims_and_a_tap_does_not_move_the_view() {
    let mut s = Screen::new(Swbf1, FOOT);
    let [x, y] = s.button(PadKey::Rt);
    s.down(1, [x, y]);
    s.to(1, [x + 4., y]);
    assert_eq!(s.sample().0 .1.x, 0., "a tap's tremble");
    s.to(1, [x + 40., y]);
    s.to(1, [x + 60., y]);
    let (commands, _) = s.sample();
    assert!(
        (commands.1.x - 20. * LOOK_COUNTS / 720.).abs() < 1e-6,
        "no jump by the slop: {:?}",
        commands.1
    );
    assert!(
        holds(&commands, Held::Primary),
        "and it is still firing off the button"
    );
}

#[test]
fn cancelled_touches_let_go_of_everything_and_no_tap_is_left_behind() {
    for game in [Swbf1, Swbf2] {
        let mut s = Screen::new(game, FOOT);
        let (fire, jump) = (s.button(PadKey::Rt), s.button(PadKey::South));
        s.down(1, STICK);
        s.to(1, [STICK[0], 300.]);
        s.down(2, fire);
        s.down(3, jump);
        assert_eq!(s.send(2, TouchPhase::Cancelled, fire), Act::Cancel);
        s.input.release_touch();
        let (commands, _) = s.sample();
        assert_eq!(
            (
                commands.0.held,
                commands.0.actions,
                commands.0.primary_count
            ),
            (0, 0, 0),
            "{game:?}"
        );
        // The others, still on the glass, stay without effect until they are put down again.
        assert_eq!(s.to(1, [STICK[0], 200.]), Act::None);
        assert_eq!(
            (s.up(1), s.up(3), s.sample().0 .0.held),
            (Act::None, Act::None, 0)
        );
        assert_eq!(
            s.send(2, TouchPhase::Cancelled, fire),
            Act::None,
            "one the screen no longer knows"
        );
        s.down(1, fire);
        assert_eq!(s.sample().0 .0.primary_count, 1);
    }
}

#[test]
fn a_menu_releases_play_and_fingers_held_through_it_neither_press_it_nor_come_back() {
    for game in [Swbf1, Swbf2] {
        let mut s = Screen::new(game, FOOT);
        let fire = s.button(PadKey::Rt);
        s.down(1, STICK);
        s.to(1, [STICK[0], 300.]);
        s.down(2, fire);
        s.play(false);
        assert!(s.input.touch.seat.is_none(), "{game:?}");
        assert_eq!((s.to(1, [300., 300.]), s.up(2)), (Act::None, Act::None));
        // A new finger is the pointer.
        assert_eq!(s.down(4, [640., 360.]), Act::PointerDown([640., 360.]));
        assert_eq!(s.to(4, [650., 360.]), Act::PointerMove([650., 360.]));
        // Its press may close the menu (SPAWN does): it still lets go as a pointer.
        s.play(true);
        assert_eq!(
            s.send(4, TouchPhase::Ended, [650., 361.]),
            Act::PointerUp([650., 361.])
        );
        let (commands, _) = s.sample();
        assert_eq!(
            (
                commands.0.held,
                commands.0.actions,
                commands.0.primary_count
            ),
            (0, 0, 0),
            "{game:?}"
        );
        s.to(1, [300., 200.]);
        assert_eq!(s.sample().0 .0.held, 0, "the old thumb stays forgotten");
    }
}

#[test]
fn pause_acts_at_once_and_holds_nothing() {
    let mut s = Screen::new(Swbf2, FOOT);
    let pause = s.button(PadKey::Start);
    assert_eq!(s.down(1, pause), Act::Press(PadKey::Start));
    s.play(false);
    assert_eq!(
        s.up(1),
        Act::None,
        "letting go is no click on the menu that opened"
    );
}

// A Windows window that loses a contact's end keeps no stuck control: the next finger has it.
#[test]
fn a_finger_whose_end_never_came_gives_its_control_to_the_next() {
    let mut s = Screen::new(Swbf1, FOOT);
    let fire = s.button(PadKey::Rt);
    s.down(1, fire);
    s.down(2, STICK);
    s.to(2, [STICK[0], 300.]);
    s.sample();
    s.down(8, fire);
    s.down(9, STICK);
    let (commands, _) = s.sample();
    assert_eq!(commands.0.primary_count, 1, "a press of its own");
    assert!(!holds(&commands, Held::Forward));
    s.up(8);
    s.up(9);
    assert_eq!(s.sample().0 .0.held, 0);
    // The same number again, as the systems reuse them.
    s.down(8, OPEN);
    s.down(8, fire);
    assert_eq!(s.pad.contacts.len(), 1);
}

#[test]
fn a_pilot_steers_by_dragging_and_the_stick_is_throttle_and_roll() {
    for game in [Swbf1, Swbf2] {
        let mut s = Screen::new(game, ControlContext::Starfighter);
        s.down(1, STICK);
        s.to(1, [STICK[0], 100.]);
        s.down(2, OPEN);
        s.to(2, [OPEN[0] + 50., OPEN[1]]);
        let (commands, _) = s.sample();
        let axes = commands.2.pad_axes;
        // With no steering axis the aircraft reads the mouse counts (sim: flight/controls.rs).
        assert_eq!((axes[0], axes[1]), (0., 0.), "{game:?}");
        assert!(
            (axes[3] + 1.).abs() < 1e-6 && axes[2].abs() < 1e-6,
            "{game:?} {axes:?}"
        );
        assert!(commands.1.x > 0., "{game:?}");
        let takeoff = s.button(PadKey::South);
        s.down(3, takeoff);
        assert_ne!(
            s.sample().0 .2.actions & 1 << FlightAction::Takeoff as u8,
            0,
            "{game:?}"
        );
    }
    let mut s = Screen::new(Swbf2, ControlContext::Starfighter);
    let boost = s.button(PadKey::Rs);
    s.down(1, boost);
    assert_ne!(s.sample().0 .2.held & 1 << FlightHeld::Boost as u8, 0);
}

#[test]
fn a_2005_soldier_sprints_and_a_hero_blocks() {
    let mut s = Screen::new(Swbf2, FOOT);
    let sprint = s.button(PadKey::Ls);
    s.down(1, STICK);
    s.to(1, [STICK[0], 300.]);
    s.down(2, sprint);
    assert!(s.sample().1.sprint);
    let mut s = Screen::new(Swbf2, ControlContext::Jedi);
    let block = s.button(PadKey::Lb);
    s.down(1, block);
    assert!(s.sample().1.block);
}

// Leaving a seat with a button held must not fire the next one: as on a pad, it is pressed again.
#[test]
fn a_new_seat_starts_with_nothing_pressed() {
    let mut s = Screen::new(Swbf1, FOOT);
    let fire = s.button(PadKey::Rt);
    s.down(1, fire);
    s.sample();
    s.seat = Some((Swbf1, ControlContext::Vehicle));
    s.play(true);
    assert!(!holds(&s.sample().0, Held::Primary));
    s.up(1);
    s.down(1, fire);
    assert!(holds(&s.sample().0, Held::Primary));
}

// A frame can bring the new seat before any command took the press of the old one.
#[test]
fn a_press_no_command_took_stays_in_the_old_seat() {
    for (game, from, to) in [
        (Swbf1, FOOT, ControlContext::Vehicle),
        (Swbf1, ControlContext::Vehicle, FOOT),
        (Swbf2, FOOT, ControlContext::Vehicle),
    ] {
        for (key, mouse) in [(PadKey::Rt, false), (PadKey::Rt, true), (PadKey::Lt, false)] {
            let mut s = Screen::new(game, from);
            let fire = s.button(key);
            s.down(1, fire);
            if mouse {
                s.input.mouse(MouseButton::Left, true);
            }
            s.seat = Some((game, to));
            s.input.set_context(to);
            s.play(true);
            let (commands, _) = s.sample();
            let what = format!("{game:?} {from:?} to {to:?}, {key:?}, mouse {mouse}");
            // The 2005 seats drop every device's untaken presses themselves.
            let press = mouse && game == Swbf1;
            assert_eq!(commands.0.primary_count, u32::from(press), "{what}");
            assert_eq!(commands.0.secondary_count, 0, "{what}");
            assert_eq!(does(&commands, Action::FirePrimary), press, "{what}");
            assert!(!does(&commands, Action::FireSecondary), "{what}");
            assert_eq!(holds(&commands, Held::Primary), mouse, "{what}");
        }
    }
}

// The fingers read a new seat from the battle at once, the shared input only with its next command.
#[test]
fn a_tap_in_a_new_seat_counts_before_the_next_command_brings_the_seat() {
    for (game, from, to) in [
        (Swbf2, FOOT, ControlContext::Vehicle),
        (Swbf2, ControlContext::Vehicle, FOOT),
        (Swbf2, FOOT, ControlContext::Turret),
        (Swbf1, FOOT, ControlContext::Vehicle),
    ] {
        for (key, primary, secondary) in [(PadKey::Rt, 1u32, 0u32), (PadKey::Lt, 0, 1)] {
            let mut s = Screen::new(game, from);
            s.down(1, STICK);
            s.up(1);
            s.sample();
            // The battle reports the new seat. No frame has run since.
            s.seat = Some((game, to));
            s.pad.arrange(Layout::new(SIZE, 1., s.seat), true);
            let fire = s.button(key);
            assert_eq!(s.down(2, fire), Act::Press(key));
            s.up(2);
            // The next frame: the fingers' step, then the battle's.
            s.play(true);
            s.input.set_context(to);
            let what = format!("{game:?} {from:?} to {to:?}, {key:?}");
            for (primary, secondary) in [(primary, secondary), (0, 0)] {
                let (commands, _) = s.sample();
                assert_eq!(commands.0.primary_count, primary, "{what}");
                assert_eq!(commands.0.secondary_count, secondary, "{what}");
                assert_eq!(does(&commands, Action::FirePrimary), primary > 0, "{what}");
                assert_eq!(
                    does(&commands, Action::FireSecondary),
                    secondary > 0,
                    "{what}"
                );
                assert!(!holds(&commands, Held::Primary), "{what}");
                assert!(!holds(&commands, Held::Secondary), "{what}");
            }
        }
    }
}

// The pad takes over with fingers still on the glass. What those do next is nobody's input.
#[test]
fn a_finger_left_on_the_glass_never_takes_the_pads_sticks() {
    for game in [Swbf1, Swbf2] {
        for last in [TouchPhase::Ended, TouchPhase::Cancelled] {
            let mut s = Screen::new(game, ControlContext::Starfighter);
            s.down(1, STICK);
            s.down(2, OPEN);
            s.sample();
            s.leave();
            s.input.controller.occupy(game, ControlContext::Starfighter);
            s.input.controller.axes = [0.8, -0.6, 0.5, -0.9];
            let flown = s.sample().0 .2.pad_axes;
            assert!(flown.iter().all(|v| *v != 0.), "{flown:?}");
            for (id, phase) in [
                (1, TouchPhase::Moved),
                (2, TouchPhase::Moved),
                (1, last),
                (2, last),
            ] {
                assert_eq!(s.send(id, phase, [STICK[0], 200.]), Act::None);
                s.play(true);
                assert!(s.input.touch.seat.is_none(), "{game:?} {phase:?}");
                for _ in 0..3 {
                    let (commands, _) = s.sample();
                    assert_eq!(commands.2.pad_axes, flown, "{game:?} {phase:?}");
                    assert_eq!(commands.1.x, 0.);
                }
            }
            // A new finger is touch in use again.
            s.input.release_controller();
            s.down(3, STICK);
            s.to(3, [STICK[0], 100.]);
            assert!(s.pad.active() && s.sample().0 .2.pad_axes[3] < -0.9);
        }
    }
}

// The window drops the finger that ends an X11 mouse grab. The server may end it and begin it
// again, number and all, or say no more than its end.
#[test]
fn the_finger_that_ends_a_mouse_grab_fires_at_most_once() {
    for again in [true, false] {
        let mut s = Screen::new(Swbf1, FOOT);
        let fire = s.button(PadKey::Rt);
        assert_eq!(s.pad.meet(TouchPhase::Started), Meet::First);
        s.play(true);
        assert_eq!((s.to(1, fire), s.up(1)), (Act::None, Act::None));
        if again {
            s.down(1, fire);
            assert!(holds(&s.sample().0, Held::Primary));
            s.up(1);
        } else {
            assert_eq!(s.sample().0 .0.primary_count, 0);
        }
        assert!(!holds(&s.sample().0, Held::Primary));
        s.down(2, fire);
        assert_eq!(s.sample().0 .0.primary_count, 1, "the next touch plays");
    }
}

// Death opens a menu only after a moment, and a new life in the same seat may come without one.
// A dead player has no touch seat, even before the spawn screen appears.
#[test]
fn fingers_from_a_previous_life_cannot_move_or_fire_after_respawn() {
    for game in [Swbf1, Swbf2] {
        for menu in [false, true] {
            let mut s = Screen::new(game, FOOT);
            let fire = s.button(PadKey::Rt);
            s.down(1, STICK);
            s.to(1, [STICK[0], 300.]);
            s.down(2, fire);
            assert_eq!(s.sample().0 .0.primary_count, 1);
            s.seat = None;
            s.play(true);
            assert_eq!(s.sample().0 .0.primary_count, 0);
            if menu {
                s.play(false);
            }
            s.seat = Some((game, FOOT));
            s.play(true);
            let (commands, _) = s.sample();
            let what = format!("{game:?} menu {menu}");
            assert_eq!(commands.0.primary_count, 0, "{what}");
            assert!(!holds(&commands, Held::Primary), "{what}");
            assert!(!holds(&commands, Held::Forward), "{what}");
            s.up(1);
            s.up(2);
            assert_eq!(s.sample().0 .0.held, 0, "{what}");
        }
    }
}

#[test]
fn watching_leaves_only_the_pause_button() {
    let mut s = Screen::new(Swbf1, FOOT);
    s.seat = None;
    s.play(true);
    assert_eq!(
        s.pad
            .layout()
            .buttons()
            .map(|b| b.label)
            .collect::<Vec<_>>(),
        ["PAUSE"]
    );
    assert_eq!((s.down(1, STICK), s.down(2, OPEN)), (Act::None, Act::None));
    assert!(s.pad.contacts.is_empty() && s.input.touch.seat.is_none());
    let pause = s.button(PadKey::Start);
    assert_eq!(s.down(3, pause), Act::Press(PadKey::Start));
}

// Keys, mouse and pad sample what they did: beside an unused touch screen, and after a used one.
#[test]
fn other_devices_are_as_they_were() {
    for game in [Swbf1, Swbf2] {
        let mut plain = Screen::new(game, FOOT);
        let mut touched = Screen::new(game, FOOT);
        let fire = touched.button(PadKey::Rt);
        touched.down(1, fire);
        touched.down(2, STICK);
        touched.pad.clear();
        touched.input.release_touch();
        plain.input.release_touch();
        for s in [&mut plain, &mut touched] {
            s.input.controller.occupy(game, FOOT);
            s.input.controller.axes = [0.4, -0.7, 0.3, 0.1];
            s.input.pad_button(PadKey::South, true);
            s.input.key(KeyCode::KeyW, true);
            s.input.mouse(MouseButton::Left, true);
            s.input.motion(12., -3.);
        }
        for _ in 0..3 {
            let (mut a, b) = (plain.sample(), touched.sample());
            // The running number of a press is only ever compared with itself.
            (a.0 .0.primary_id, a.0 .0.secondary_id) = (b.0 .0.primary_id, b.0 .0.secondary_id);
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "{game:?}");
        }
    }
}

#[test]
fn a_key_and_a_finger_on_fire_are_each_let_go_alone() {
    let mut s = Screen::new(Swbf1, FOOT);
    let fire = s.button(PadKey::Rt);
    s.input.mouse(MouseButton::Left, true);
    s.down(1, fire);
    s.input.release_touch();
    s.pad.clear();
    let (commands, _) = s.sample();
    assert!(
        holds(&commands, Held::Primary) && commands.0.primary_count == 1,
        "the mouse's own press stays"
    );
}

#[test]
fn every_control_fits_and_none_overlap_in_any_window() {
    let mut fewest = usize::MAX;
    for size in [
        [1280, 720],
        [1280, 800],
        [1024, 768],
        [800, 600],
        [3440, 1440],
        [3840, 2160],
        [900, 1200],
        [640, 360],
    ] {
        for scale in [1., 1.5, 2.] {
            for game in [Swbf1, Swbf2] {
                for seat in ControlContext::ALL {
                    // The 2004 game has no hero or turret seat of its own.
                    if game == Swbf1
                        && matches!(seat, ControlContext::Jedi | ControlContext::Turret)
                    {
                        continue;
                    }
                    let layout = Layout::new(size, scale, Some((game, seat)));
                    let what = format!("{size:?} x{scale} {game:?} {seat:?}");
                    let buttons: Vec<_> = layout.buttons().collect();
                    fewest = fewest.min(buttons.len());
                    for (i, a) in buttons.iter().enumerate() {
                        for (at, side) in a.at.iter().zip(size) {
                            assert!(
                                at - a.radius >= 0. && at + a.radius <= f64::from(side),
                                "{what}: {a:?}"
                            );
                        }
                        assert!(
                            !layout.on_stick([a.at[0] - a.radius, a.at[1]]),
                            "{what}: {a:?} in the stick's area"
                        );
                        assert_eq!(layout.button_at(a.at), Some(a.key), "{what}");
                        for b in &buttons[i + 1..] {
                            assert!(
                                distance(a.at, b.at) > a.radius + b.radius,
                                "{what}: {a:?} over {b:?}"
                            );
                        }
                    }
                    assert!(
                        buttons.iter().any(|b| b.key == PadKey::Rt)
                            && buttons.iter().any(|b| b.key == PadKey::Start),
                        "{what}"
                    );
                }
            }
        }
    }
    assert!(fewest >= 5, "{fewest}");
    // A phone-sized window's buttons are a share of it; a large monitor's stop growing.
    let radius = |size, scale| Layout::new(size, scale, Some((Swbf1, FOOT))).unit;
    assert!(radius([640, 360], 1.) < 22. && radius([3840, 2160], 1.) == UNIT_POINTS);
}

#[test]
fn a_repeated_begin_for_the_same_contact_is_not_another_shot() {
    let mut s = Screen::new(Swbf2, FOOT);
    let fire = s.button(PadKey::Rt);
    s.down(1, fire);
    s.down(1, fire);
    assert_eq!(s.sample().0 .0.primary_count, 1);
    s.up(1);
    assert!(!holds(&s.sample().0, Held::Primary));
}

#[test]
fn changing_seats_does_not_turn_a_run_into_full_throttle() {
    let mut s = Screen::new(Swbf2, FOOT);
    s.down(1, STICK);
    s.to(1, [STICK[0], 100.]);
    assert!(holds(&s.sample().0, Held::Forward));
    s.seat = Some((Swbf2, ControlContext::Starfighter));
    s.play(true);
    assert_eq!(s.sample().0 .2.pad_axes, [0.; 4]);
    s.to(1, STICK);
    assert_eq!(s.sample().0 .2.pad_axes, [0.; 4]);
}

#[test]
fn many_fingers_share_one_fire_button_and_the_mouse_press_limit() {
    let mut s = Screen::new(Swbf1, FOOT);
    let fire = s.button(PadKey::Rt);
    for id in 1..=100 {
        s.down(id, fire);
    }
    assert_eq!(s.pad.contacts.len(), 1);
    for id in 1..100 {
        s.up(id);
    }
    let (commands, _) = s.sample();
    assert_eq!(commands.0.primary_count, crate::input::MAX_FIRE);
    assert!(holds(&commands, Held::Primary));
    s.up(100);
    let (commands, _) = s.sample();
    assert!(!holds(&commands, Held::Primary));
    assert_eq!(commands.0.primary_count, 0);
}

// Bounds of the two infantry HUDs, including the 2005 weapon hint at the bottom.
#[test]
fn idle_controls_leave_the_radar_health_and_weapon_displays_clear() {
    for [w, h] in [[640, 360], [1280, 800], [1920, 1080]] {
        for game in [Swbf1, Swbf2] {
            let mut s = Screen::new(game, FOOT);
            s.pad.arrange(Layout::new([w, h], 1., s.seat), true);
            let layout = s.pad.layout();
            let [w, h] = [w, h].map(f64::from);
            let [[x, y], _] = s.pad.stick();
            assert!(x - layout.stick_radius() > w * 0.22);
            assert!(y + layout.stick_radius() < h * 0.93);
            for b in layout.buttons() {
                if b.key == PadKey::Start {
                    assert!(b.at[0] - b.radius > w * 0.68 && b.at[0] + b.radius < w * 0.84);
                } else if b.at[0] - b.radius < w * 0.7 {
                    assert!(b.at[1] + b.radius < h * 0.93);
                }
            }
        }
    }
}
