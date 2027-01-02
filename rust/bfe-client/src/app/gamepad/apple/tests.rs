use super::*;
use super::super::PadKeys;
use super::super::direction;
use Input::{Attached, Button, Detached, Stick};

const MODELS: [(&str, Face); 2] = [("Xbox One", Face::Xbox), ("DualSense", Face::PlayStation)];

fn press(index: usize) -> State {
    let mut buttons = [0.; 14];
    buttons[index] = 1.;
    reading(buttons, [0.; 4], [0.; 2])
}

#[test]
fn an_extended_pad_can_answer_first_in_menus_even_when_hid_is_silent() {
    for (category, face) in MODELS {
        for after_launch in [false, true] {
            let mut pads = Pads::new();
            let mut out = VecDeque::new();
            if after_launch {
                pads.update(vec![], true, false, &mut out);
            }
            let sample = |state| vec![(0, Face::Generic, State::default()), (1, Face::of(None, category), state)];
            pads.update(sample(State::default()), true, true, &mut out);
            assert!(out.is_empty());
            assert_eq!(pads.update(sample(press(11)), true, true, &mut out), Some(face));
            assert_eq!(out, [Detached, Attached, Button(Key::Down, true)]);
            out.clear();
            for (index, code) in [(11, "ArrowDown"), (0, "Enter"), (1, "Escape")] {
                let mut held = sample(press(index));
                held[0].2 = press(0);
                held.reverse();
                pads.update(held, true, false, &mut out);
                if index == 11 {
                    assert!(out.is_empty());
                } else {
                    let Some(Button(key, true)) = out.pop_front() else { panic!() };
                    assert_eq!(key.menu(), Some(code));
                }
                pads.update(sample(State::default()), true, false, &mut out);
                let Some(Button(key, false)) = out.pop_front() else { panic!() };
                assert_eq!(key.menu(), Some(code));
                assert!(out.is_empty());
            }
            let up = reading([0.; 14], [0., 1., 0., 0.], [0.; 2]);
            pads.update(sample(up), true, false, &mut out);
            let Some(Stick(1, y)) = out.pop_front() else { panic!() };
            assert_eq!(direction(0., y), Some(Key::Up));
        }
    }
}

#[test]
fn unfocused_presses_drift_and_the_copy_of_a_claimed_hid_pad_cannot_take_the_seat() {
    let mut pads = Pads::new();
    let mut out = VecDeque::new();
    let mut update = |available, state| {
        pads.update(vec![(1, Face::Xbox, state)], available, true, &mut out)
    };
    assert_eq!(update(false, press(0)), None);
    assert_eq!(update(true, press(0)), None);
    assert_eq!(update(true, reading([0.; 14], [0.1; 4], [0.1; 2])), None);
    assert_eq!(update(false, press(1)), None);
    assert!(out.is_empty());
    assert!(!pads.active());
}

#[test]
fn both_games_receive_one_jump_and_shot_per_press_and_unplug_stops_movement_and_fire() {
    use crate::generated_input::{ClientAction, ClientHeld};
    use crate::input::BattleInput;
    use bfe_family::GameFamily::{Swbf1, Swbf2};
    use bfe_interface::hotkeys::ControlContext::Infantry;

    for (_, face) in MODELS {
        for game in [Swbf1, Swbf2] {
            let mut input = BattleInput::default();
            let mut pads = Pads::new();
            let mut out = VecDeque::new();
            let mut action = reading([0.; 14], [0., 1., 0.7, -0.5], [0., 0.6]);
            action.held = press(0).held;
            for id in [1, 2] {
                assert_eq!(pads.update(vec![(id, face, action)], true, false, &mut out), Some(face));
                for step in 0..3 {
                    if step == 1 {
                        pads.update(vec![(id, face, action)], true, false, &mut out);
                        assert!(out.is_empty());
                    } else if step == 2 {
                        pads.update(vec![], true, false, &mut out);
                        assert_eq!(out.back(), Some(&Detached));
                        for key in [Key::South, Key::Rt] {
                            assert!(out.contains(&Button(key, false)), "{key:?} stays held");
                        }
                    }
                    for event in out.drain(..) {
                        match event {
                            Attached => input.controller.occupy(game, Infantry),
                            Detached => input.release_controller(),
                            Button(key, down) => input.pad_button(key, down),
                            Stick(i, v) => input.controller.axes[i] = v,
                        }
                    }
                    let ((cmd, look, ..), _) = input.sample_battle(id * 3 + step, 1, true, 1., 0.5, false);
                    assert_eq!(cmd.primary_count, if step == 0 { 1 } else { 0 });
                    assert_eq!(cmd.actions & (1 << ClientAction::Jump as u8) != 0, step == 0);
                    for key in [ClientHeld::Forward, ClientHeld::Primary] {
                        assert_eq!(cmd.held & (1 << key as u8) != 0, step < 2);
                    }
                    assert_eq!(look.x > 0., step < 2);
                }
            }
        }
    }
}

#[test]
fn either_stick_or_trigger_can_take_over_without_a_face_button() {
    for (_, face) in MODELS {
        for (state, change) in [
            (reading([0.; 14], [-0.7, 0., 0., 0.], [0.; 2]), Stick(0, -0.7)),
            (reading([0.; 14], [0., 0., 0., 1.], [0.; 2]), Stick(3, -1.)),
            (reading([0.; 14], [0.; 4], [0.5, 0.]), Button(Key::Lt, true)),
            (reading([0.; 14], [0.; 4], [0., 0.5]), Button(Key::Rt, true)),
        ] {
            let mut pads = Pads::new();
            let mut out = VecDeque::new();
            assert_eq!(pads.update(vec![(1, face, state)], true, true, &mut out), Some(face));
            assert_eq!(out, [Detached, Attached, change]);
        }
    }
}
