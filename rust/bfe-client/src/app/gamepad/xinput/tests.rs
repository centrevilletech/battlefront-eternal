use super::*;
use super::super::PadKeys;
use Input::{Attached, Button, Detached, Stick};

const VADER: Ids = (0x37d7, 0x2401);
const APEX: Ids = (0x37d7, 0x2501);

fn pad(ids: Ids, buttons: u16) -> Option<Sample> {
    Some(Sample {
        ids: Some(ids),
        state: reading(buttons, [0; 2], [0; 4]),
    })
}

#[test]
fn flydigi_in_any_slot_can_answer_before_a_silent_raw_device() {
    for (ids, model) in [(VADER, "Flydigi Vader 5 Pro"), (APEX, "Flydigi Apex 5")] {
        for slot in 0..SLOTS {
            let now = Instant::now();
            let mut slots = Slots::default();
            let mut out = VecDeque::new();
            for i in 0..SLOTS {
                slots.update(i, pad(ids, 0), true, now, &mut out);
            }
            assert_eq!(slots.claim(true, true, now, &mut out), None);
            slots.update(slot, pad(ids, 0x1000), true, now, &mut out);
            assert_eq!(slots.claim(true, true, now, &mut out), Some(model));
            assert_eq!(slots.active, Some(slot));
            assert_eq!(out, [Detached, Attached, Button(Key::South, true)]);
            assert_eq!(Key::South.menu(), Some("Enter"));
            out.clear();
            slots.update((slot + 1) % SLOTS, pad(ids, 0x1000), true, now, &mut out);
            slots.update(slot, pad(ids, 0x1000), true, now, &mut out);
            slots.update(slot, pad(ids, 0), true, now, &mut out);
            assert_eq!(out, [Button(Key::South, false)]);
        }
    }
}

#[test]
fn an_idle_second_slot_cannot_interrupt_a_slow_look() {
    use crate::input::BattleInput;
    use bfe_family::GameFamily::Swbf2;
    use bfe_interface::hotkeys::ControlContext::Infantry;

    let now = Instant::now();
    let mut slots = Slots::default();
    let mut out = VecDeque::new();
    let idle = pad((0x045e, 0x028e), 0);
    slots.update(0, idle, true, now, &mut out);
    slots.update(1, pad(VADER, 0x1000), true, now, &mut out);
    slots.claim(true, false, now, &mut out);
    assert_eq!(out, [Attached, Button(Key::South, true)]);
    out.clear();
    let slow = Some(Sample {
        ids: Some(VADER),
        state: reading(0, [0; 2], [0, 0, 10000, 0]),
    });
    let mut input = BattleInput::default();
    input.controller.occupy(Swbf2, Infantry);
    let mut counts = None;
    for tick in 1..=8 {
        slots.update(1, slow, true, now, &mut out);
        slots.update(0, idle, true, now, &mut out);
        for event in out.drain(..) {
            match event {
                Stick(i, value) => input.controller.axes[i] = value,
                Button(Key::South, false) => (),
                _ => panic!("unexpected event from idle pad"),
            }
        }
        let ((_, look, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert!(look.x > 0. && look.x < 1.);
        assert_eq!(look.x, *counts.get_or_insert(look.x));
        assert_eq!(input.controller.mouse_before_stick, Some([0.; 2]));
    }
    assert_eq!(slots.active, Some(1));
}

#[test]
fn a_standard_press_cancels_its_xinput_copy_but_a_missed_tap_survives() {
    let now = Instant::now();
    for answered in [true, false] {
        let mut slots = Slots::default();
        let mut out = VecDeque::new();
        let xbox = (0x045e, 0x028e);
        slots.update(2, pad(xbox, 0x0002), true, now, &mut out);
        assert_eq!(slots.claim(true, true, now, &mut out), None);
        slots.update(2, pad(xbox, 0), !answered, now, &mut out);
        slots.update(2, pad(xbox, 0x1000), !answered, now, &mut out);
        slots.update(2, pad(xbox, 0), !answered, now, &mut out);
        slots.claim(!answered, true, now + Duration::from_millis(50), &mut out);
        if answered {
            assert!(out.is_empty());
            assert_eq!(slots.active, None);
            assert_eq!(slots.claim(true, false, now, &mut out), None);
        } else {
            assert_eq!(
                out,
                [
                    Detached,
                    Attached,
                    Button(Key::Down, true),
                    Button(Key::Down, false),
                    Button(Key::South, true),
                    Button(Key::South, false),
                ]
            );
        }
    }
}

#[test]
fn a_disappearing_candidate_cannot_leave_a_press_on_the_next_pad() {
    let mut slots = Slots::default();
    let now = Instant::now();
    let mut out = VecDeque::new();
    let first = Sample {
        ids: None,
        state: reading(0x4000, [255, 0], [0; 4]),
    };
    slots.update(0, Some(first), true, now, &mut out);
    assert_eq!(slots.claim(true, true, now, &mut out), None);
    slots.update(0, None, true, now, &mut out);
    let stick = Sample {
        ids: Some(VADER),
        state: reading(0, [0; 2], [0, 32767, 0, 0]),
    };
    slots.update(3, Some(stick), true, now, &mut out);
    assert_eq!(
        slots.claim(true, true, now, &mut out),
        Some("Flydigi Vader 5 Pro")
    );
    assert_eq!(out, [Detached, Attached, Stick(1, -1.)]);
}

#[test]
fn an_inactive_window_or_an_occupied_seat_cannot_queue_a_press_for_later() {
    let mut slots = Slots::default();
    let now = Instant::now();
    let mut out = VecDeque::new();
    slots.update(1, pad(APEX, 0x1000), false, now, &mut out);
    slots.update(1, pad(APEX, 0x1000), true, now, &mut out);
    slots.update(1, pad(APEX, 0), true, now, &mut out);
    let drift = Sample {
        ids: None,
        state: reading(0, [0, 3], [2014, -1353, 90, 0]),
    };
    slots.update(3, Some(drift), true, now, &mut out);
    assert_eq!(slots.claim(true, false, now, &mut out), None);
    assert!(out.is_empty());
}

#[test]
fn disconnect_releases_everything_before_reconnecting_on_a_different_slot() {
    let mut slots = Slots::default();
    let mut out = VecDeque::new();
    let now = Instant::now();
    let held = Sample {
        ids: Some(APEX),
        state: reading(0x2000, [128, 255], [0, 32767, -32768, 0]),
    };
    slots.update(3, Some(held), true, now, &mut out);
    slots.claim(true, false, now, &mut out);
    assert_eq!(
        out,
        [
            Attached,
            Button(Key::East, true),
            Button(Key::Lt, true),
            Button(Key::Rt, true),
            Stick(1, -1.),
            Stick(2, -1.),
        ]
    );
    out.clear();
    slots.update(3, None, true, now, &mut out);
    assert_eq!(
        out,
        [
            Button(Key::East, false),
            Button(Key::Lt, false),
            Button(Key::Rt, false),
            Stick(1, 0.),
            Stick(2, 0.),
            Detached,
        ]
    );
    assert_eq!(slots.active, None);
    out.clear();
    slots.update(1, pad(VADER, 0x0010), true, now, &mut out);
    slots.claim(true, false, now, &mut out);
    assert_eq!(out, [Attached, Button(Key::Start, true)]);
    assert_eq!(slots.active, Some(1));
}

#[test]
fn the_standard_layout_includes_every_control_and_both_y_extremes() {
    let keys = [
        Key::Up,
        Key::Down,
        Key::Left,
        Key::Right,
        Key::Start,
        Key::Back,
        Key::Ls,
        Key::Rs,
        Key::Lb,
        Key::Rb,
        Key::South,
        Key::East,
        Key::West,
        Key::North,
    ];
    for (index, key) in keys.into_iter().enumerate() {
        let bit = if index < 10 { index } else { index + 2 };
        assert_eq!(reading(1 << bit, [0; 2], [0; 4]).held, 1 << key as u8);
    }
    let axes = reading(0x0c00, [0, 255], [i16::MIN, i16::MAX, i16::MAX, i16::MIN]);
    assert_eq!(axes.held, 0);
    assert_eq!(axes.sticks, [-1., -1., 1., 1.]);
    assert_eq!(axes.triggers, [0., 1.]);
}

#[test]
fn steam_can_exclude_hardware_even_if_xinput_recognises_it() {
    let list = Some("0x37d7/0x2401,0x37d7/0x2501");
    for ids in [Some(VADER), Some(APEX)] {
        assert!(!permitted(ids, list, None));
        assert!(permitted(ids, None, list));
        assert!(!permitted(ids, None, Some("0x045e/0x028e")));
    }
    assert!(permitted(Some((0x045e, 0x028e)), list, None));
    assert!(!permitted(None, list, None));
    assert!(!permitted(None, None, list));
    assert!(permitted(None, Some(""), None));
}

#[test]
fn xinput_reaches_infantry_in_both_games_and_unplug_stops_fire() {
    use crate::generated_input::ClientHeld;
    use crate::input::BattleInput;
    use bfe_family::GameFamily::{Swbf1, Swbf2};
    use bfe_interface::hotkeys::ControlContext::Infantry;

    for game in [Swbf1, Swbf2] {
        let mut input = BattleInput::default();
        let mut slots = Slots::default();
        let mut out = VecDeque::new();
        let now = Instant::now();
        let action = Sample {
            ids: Some(APEX),
            state: reading(0, [0, 128], [0, 32767, 20000, 0]),
        };
        slots.update(2, Some(action), true, now, &mut out);
        slots.claim(true, true, now, &mut out);
        slots.update(2, Some(action), true, now, &mut out);
        for tick in 1..=2 {
            for event in out.drain(..) {
                match event {
                    Attached => input.controller.occupy(game, Infantry),
                    Detached => input.release_controller(),
                    Button(key, down) => input.pad_button(key, down),
                    Stick(i, value) => input.controller.axes[i] = value,
                }
            }
            let ((cmd, look, ..), _) = input.sample_battle(tick, 1, true, 1., 0.5, false);
            if tick == 1 {
                assert_eq!(cmd.primary_count, 1);
                assert_ne!(cmd.held & (1 << ClientHeld::Forward as u8), 0);
                assert_ne!(cmd.held & (1 << ClientHeld::Primary as u8), 0);
                assert!(look.x > 0.);
                slots.update(2, None, true, now, &mut out);
            } else {
                assert_eq!((cmd.primary_count, cmd.held, look.x), (0, 0, 0.));
            }
        }
    }
}
