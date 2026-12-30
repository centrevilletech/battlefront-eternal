//! PlayStation pads (DualShock 4, DualSense, DualSense Edge) read from their own input
//! reports. On Windows such a pad is not an Xbox-style gamepad to the system: it arrives as
//! a raw controller whose axis and button order the system does not promise, so a mapping
//! written for another interface reads its triggers as sticks and its face buttons as
//! others. The pad's own reports have one documented layout per model and connection.
// Read from the device on Windows only; the parsing is tested everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use super::Key;

/// Sony's USB maker number.
pub(super) const VENDOR: u16 = 0x054c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Model {
    DualShock4,
    DualSense,
}

/// The pads read this way: DualShock 4 (both versions and the wireless adapter), DualSense
/// and DualSense Edge.
pub(super) fn model(vendor: u16, product: u16) -> Option<Model> {
    match (vendor, product) {
        (VENDOR, 0x05c4 | 0x09cc | 0x0ba0) => Some(Model::DualShock4),
        (VENDOR, 0x0ce6 | 0x0df2) => Some(Model::DualSense),
        _ => None,
    }
}

/// One reading from a PlayStation report, XInput or Game Controller: buttons held, sticks (-1 to 1,
/// right and down positive) and triggers (0 to 1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct State {
    pub held: u32,
    pub sticks: [f32; 4],
    pub triggers: [f32; 2],
}

fn bit(key: Key) -> u32 {
    1 << key as u8
}

impl State {
    /// An idle receiver or a stick drifting at rest must never decide which pad
    /// owns the seat. A first press, trigger pull or deliberate stick push can.
    pub fn deliberate(self, old: State) -> bool {
        self.held & !old.held != 0
            || self
                .triggers
                .into_iter()
                .zip(old.triggers)
                .any(|(v, prev)| v >= 0.5 && prev < 0.5)
            || self
                .sticks
                .into_iter()
                .zip(old.sticks)
                .any(|(v, prev)| v.abs() > 0.55 && prev.abs() <= 0.55)
    }

    pub fn pressed(&self, key: Key) -> bool {
        self.held & bit(key) != 0
    }
}

/// Where a report's fields start: `sticks` (four bytes), `triggers` (two bytes), and the
/// three button bytes (hat and face, shoulders and middle, the PlayStation button).
struct Layout {
    sticks: usize,
    triggers: usize,
    buttons: usize,
    len: usize,
}

/// The layout of `report` (report number first, as the system hands it over), or None for a
/// report that carries no controls (battery, audio, a short read).
fn layout(model: Model, report: &[u8]) -> Option<Layout> {
    let at = |sticks, triggers, buttons, len| Some(Layout { sticks, triggers, buttons, len });
    match (model, report.first()?, report.len()) {
        // The short report both pads send over Bluetooth until asked for the full one, and
        // the DualShock 4's USB report: sticks, buttons, then triggers.
        (Model::DualShock4, 0x01, _) | (Model::DualSense, 0x01, 10..=63) => at(1, 8, 5, 10),
        // DualShock 4 over Bluetooth: two bytes of link data before the USB layout.
        (Model::DualShock4, 0x11, _) => at(3, 10, 7, 12),
        // DualSense over USB: sticks, triggers, a counter, then buttons.
        (Model::DualSense, 0x01, _) => at(1, 5, 8, 11),
        // DualSense over Bluetooth: one byte of link data before the USB layout.
        (Model::DualSense, 0x31, _) => at(2, 6, 9, 12),
        _ => None,
    }
    .filter(|l| report.len() >= l.len)
}

/// The controls in one input report.
pub(super) fn parse(model: Model, report: &[u8]) -> Option<State> {
    let l = layout(model, report)?;
    let byte = |i: usize| report[i];
    let axis = |b: u8| ((f32::from(b) - 128.) / 127.).clamp(-1., 1.);
    let [face, middle, system] = [byte(l.buttons), byte(l.buttons + 1), byte(l.buttons + 2)];
    let mut held = 0;
    let mut set = |key, on: bool| {
        if on {
            held |= bit(key);
        }
    };
    // The hat: 0 is up, then clockwise in eighths; 8 and above is centred.
    let hat = face & 0x0f;
    set(Key::Up, matches!(hat, 7 | 0 | 1));
    set(Key::Right, matches!(hat, 1..=3));
    set(Key::Down, matches!(hat, 3..=5));
    set(Key::Left, matches!(hat, 5..=7));
    set(Key::West, face & 0x10 != 0);
    set(Key::South, face & 0x20 != 0);
    set(Key::East, face & 0x40 != 0);
    set(Key::North, face & 0x80 != 0);
    set(Key::Lb, middle & 0x01 != 0);
    set(Key::Rb, middle & 0x02 != 0);
    // Bits 2 and 3 are the triggers' own on/off: the analog values below decide instead.
    set(Key::Back, middle & 0x10 != 0);
    set(Key::Start, middle & 0x20 != 0);
    set(Key::Ls, middle & 0x40 != 0);
    set(Key::Rs, middle & 0x80 != 0);
    // The PlayStation button, touch pad click and microphone button take no action.
    let _ = system;
    Some(State {
        held,
        sticks: [axis(byte(l.sticks)), axis(byte(l.sticks + 1)), axis(byte(l.sticks + 2)), axis(byte(l.sticks + 3))],
        triggers: [f32::from(byte(l.triggers)) / 255., f32::from(byte(l.triggers + 1)) / 255.],
    })
}

/// A trigger read as a button: pressed from half travel, let go below a quarter, measured
/// from where the trigger rests. A trigger that has never moved is released whatever it
/// reads at rest (a resting value at or under half travel is taken as its rest).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TriggerGate {
    rest: Option<f32>,
    pressed: bool,
}

impl TriggerGate {
    /// A new value (0 to 1); Some(pressed) when the button state changes.
    pub fn feed(&mut self, value: f32) -> Option<bool> {
        let value = value.clamp(0., 1.);
        let rest = self.rest.map_or(value.min(0.5), |r| r.min(value));
        self.rest = Some(rest);
        let travel = (value - rest) / (1. - rest).max(0.01);
        let pressed = if self.pressed { travel > 0.25 } else { travel >= 0.5 };
        (pressed != self.pressed).then(|| {
            self.pressed = pressed;
            pressed
        })
    }

    #[cfg(test)]
    fn pressed(&self) -> bool {
        self.pressed
    }
}

/// A pad's successive readings turned into the seat's button and stick changes.
#[derive(Default)]
pub(super) struct Reader {
    held: u32,
    sticks: [f32; 4],
    triggers: [TriggerGate; 2],
}

/// A change the seat acts on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Change {
    Button(Key, bool),
    Stick(usize, f32),
}

impl Reader {
    /// The changes since the last report, in a fixed order: buttons, triggers, sticks.
    pub fn feed(&mut self, state: &State, out: &mut Vec<Change>) {
        for key in Key::BINDABLE.into_iter().chain([Key::Start]) {
            if matches!(key, Key::Lt | Key::Rt) {
                continue;
            }
            let (was, now) = (self.held & bit(key) != 0, state.pressed(key));
            if was != now {
                out.push(Change::Button(key, now));
            }
        }
        self.held = state.held;
        for (i, key) in [Key::Lt, Key::Rt].into_iter().enumerate() {
            if let Some(pressed) = self.triggers[i].feed(state.triggers[i]) {
                out.push(Change::Button(key, pressed));
            }
        }
        for (i, value) in state.sticks.into_iter().enumerate() {
            if value != self.sticks[i] {
                self.sticks[i] = value;
                out.push(Change::Stick(i, value));
            }
        }
    }

    /// Everything let go (the pad left): releases for what was held.
    pub fn release(&mut self, out: &mut Vec<Change>) {
        self.feed(&State::default(), out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DualSense USB report (64 bytes, report 1): sticks, triggers, counter, buttons.
    fn dualsense_usb(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&sticks);
        r[5..7].copy_from_slice(&triggers);
        r[7] = 0x2a; // the report counter
        r[8..11].copy_from_slice(&buttons);
        // Motion and touch data after the buttons: never read as controls.
        for (i, b) in r[16..64].iter_mut().enumerate() {
            *b = (i * 37 % 251) as u8;
        }
        r
    }

    /// A DualSense Bluetooth report (78 bytes, report 0x31): one link byte, then the USB layout.
    fn dualsense_bt(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let usb = dualsense_usb(sticks, triggers, buttons);
        let mut r = vec![0x31, 0x10];
        r.extend_from_slice(&usb[1..]);
        r.resize(78, 0x55);
        r
    }

    /// The short layout (report 1): DualShock 4 over USB (64 bytes) and both pads' first
    /// Bluetooth reports (10 bytes): sticks, buttons, then triggers.
    fn short(len: usize, sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let mut r = vec![0u8; len];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&sticks);
        r[5..8].copy_from_slice(&buttons);
        r[8..10].copy_from_slice(&triggers);
        r
    }

    /// DualShock 4 over Bluetooth (report 0x11): two link bytes, then the USB layout.
    fn ds4_bt(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let usb = short(64, sticks, triggers, buttons);
        let mut r = vec![0x11, 0xc0, 0x00];
        r.extend_from_slice(&usb[1..]);
        r.resize(78, 0);
        r
    }

    type Build = fn([u8; 4], [u8; 2], [u8; 3]) -> Vec<u8>;

    fn families() -> Vec<(&'static str, Model, Build)> {
        vec![
            ("DualSense USB", Model::DualSense, dualsense_usb as Build),
            ("DualSense Bluetooth", Model::DualSense, dualsense_bt),
            ("DualSense Bluetooth short", Model::DualSense, |s, t, b| short(10, s, t, b)),
            ("DualShock 4 USB", Model::DualShock4, |s, t, b| short(64, s, t, b)),
            ("DualShock 4 Bluetooth", Model::DualShock4, ds4_bt),
            ("DualShock 4 Bluetooth short", Model::DualShock4, |s, t, b| short(10, s, t, b)),
        ]
    }

    const REST: ([u8; 4], [u8; 2], [u8; 3]) = ([128, 128, 128, 128], [0, 0], [0x08, 0, 0]);

    fn changes(reader: &mut Reader, model: Model, report: &[u8]) -> Vec<Change> {
        let mut out = Vec::new();
        reader.feed(&parse(model, report).expect("a controls report"), &mut out);
        out
    }

    // A resting pad, read for ten seconds of reports with stick noise of one step, presses
    // nothing and leaves the sticks inside any dead zone: no fire, no look, no map.
    #[test]
    fn a_resting_pad_presses_nothing_on_every_layout() {
        for (name, model, build) in families() {
            let mut reader = Reader::default();
            for i in 0..2500u32 {
                let n = (i % 3) as u8; // 127, 128, 129
                let report = build([127 + n, 129 - n, 128, 127 + n], [0, (i % 2) as u8], [0x08, 0, (i % 4) as u8 * 0x04]);
                for change in changes(&mut reader, model, &report) {
                    match change {
                        Change::Button(key, _) => panic!("{name}: {key:?} changed at rest"),
                        Change::Stick(_, v) => assert!(v.abs() < 0.02, "{name}: stick {v}"),
                    }
                }
            }
        }
    }

    #[test]
    fn dualsense_moves_in_eight_directions_and_stops_at_the_highest_threshold() {
        use crate::generated_input::ClientHeld as Held;
        use crate::input::{controller::MAX_MOVEMENT_THRESHOLD, BattleInput};
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        use bfe_interface::hotkeys::ControlContext::{Infantry, Jedi};

        let [up, down, left, right] = [Held::Forward, Held::Backward, Held::Left, Held::Right]
            .map(|key| 1u32 << key as u8);
        for (name, model, build) in families().into_iter().filter(|(_, model, _)| *model == Model::DualSense) {
            for (game, seat) in [(Swbf1, Infantry), (Swbf2, Infantry), (Swbf2, Jedi)] {
                let mut input = BattleInput::default();
                input.controller.occupy(game, seat);
                let mut reader = Reader::default();
                let mut sample = |input: &mut BattleInput, x, y| {
                    for event in changes(&mut reader, model, &build([x, y, 128, 128], REST.1, REST.2)) {
                        if let Change::Stick(i, value) = event {
                            input.controller.axes[i] = value;
                        }
                    }
                    input.sample_battle(1, 1, true, 1., 1., false).0 .0.held
                };
                assert_eq!(sample(&mut input, 170, 128), right);
                input.controller.tuning.movement_threshold = MAX_MOVEMENT_THRESHOLD;
                assert_eq!(sample(&mut input, 170, 128), 0);
                // About 93% travel on a circular gate, even with the largest shared dead zone.
                input.controller.tuning.dead_zone = 50;
                for (x, y, held) in [
                    (128, 10, up), (212, 44, up | right), (246, 128, right), (212, 212, down | right),
                    (128, 246, down), (44, 212, down | left), (10, 128, left), (44, 44, up | left),
                ] {
                    assert_eq!(sample(&mut input, x, y), held, "{name} {game:?} {seat:?} {x},{y}");
                    assert_eq!(sample(&mut input, 128, 128), 0);
                }
            }
        }
    }

    // Each control lands on its own key or stick, in every layout.
    #[test]
    fn each_control_lands_on_its_own_key() {
        // Button byte, bit, key (None: the PlayStation button, touch pad click and
        // microphone button, which take no action).
        let cases: [(u8, u8, Option<Key>); 13] = [
            (0, 0x20, Some(Key::South)),
            (0, 0x40, Some(Key::East)),
            (0, 0x10, Some(Key::West)),
            (0, 0x80, Some(Key::North)),
            (1, 0x01, Some(Key::Lb)),
            (1, 0x02, Some(Key::Rb)),
            (1, 0x10, Some(Key::Back)),
            (1, 0x20, Some(Key::Start)),
            (1, 0x40, Some(Key::Ls)),
            (1, 0x80, Some(Key::Rs)),
            (2, 0x01, None),
            (2, 0x02, None),
            (2, 0x04, None),
        ];
        for (name, model, build) in families() {
            for (byte, mask, key) in cases {
                let mut reader = Reader::default();
                let (s, t, mut b) = REST;
                changes(&mut reader, model, &build(s, t, b));
                b[usize::from(byte)] |= mask;
                let got = changes(&mut reader, model, &build(s, t, b));
                let want: Vec<Change> = key.map(|k| Change::Button(k, true)).into_iter().collect();
                assert_eq!(got, want, "{name} byte {byte} mask {mask:#x}");
                // The triggers' own on/off bits press nothing by themselves.
                let mut b = REST.2;
                b[1] = 0x0c;
                let want: Vec<Change> = key.map(|k| Change::Button(k, false)).into_iter().collect();
                assert_eq!(changes(&mut reader, model, &build(s, t, b)), want, "{name}");
            }
            let hats = [(0, vec![Key::Up]), (1, vec![Key::Up, Key::Right]), (2, vec![Key::Right]), (4, vec![Key::Down]), (6, vec![Key::Left]), (7, vec![Key::Up, Key::Left])];
            for (hat, keys) in hats {
                let mut reader = Reader::default();
                changes(&mut reader, model, &build(REST.0, REST.1, REST.2));
                let got = changes(&mut reader, model, &build(REST.0, REST.1, [hat, 0, 0]));
                let mut want: Vec<Change> = keys.iter().map(|&k| Change::Button(k, true)).collect();
                want.sort_by_key(|c| match c { Change::Button(k, _) => Key::BINDABLE.iter().position(|b| b == k), _ => None });
                assert_eq!(got, want, "{name} hat {hat}");
            }
            // Sticks: left stick right, left stick up, right stick left, right stick down.
            let mut reader = Reader::default();
            changes(&mut reader, model, &build(REST.0, REST.1, REST.2));
            let got = changes(&mut reader, model, &build([255, 0, 0, 255], [0, 0], REST.2));
            assert_eq!(got, vec![Change::Stick(0, 1.), Change::Stick(1, -1.), Change::Stick(2, -1.), Change::Stick(3, 1.)], "{name}");
            // Triggers: each on its own key from half travel, let go under a quarter.
            let mut reader = Reader::default();
            changes(&mut reader, model, &build(REST.0, REST.1, REST.2));
            assert_eq!(changes(&mut reader, model, &build(REST.0, [100, 0], REST.2)), vec![], "{name}");
            assert_eq!(changes(&mut reader, model, &build(REST.0, [140, 0], REST.2)), vec![Change::Button(Key::Lt, true)], "{name}");
            assert_eq!(changes(&mut reader, model, &build(REST.0, [140, 255], REST.2)), vec![Change::Button(Key::Rt, true)], "{name}");
            assert_eq!(changes(&mut reader, model, &build(REST.0, [70, 255], REST.2)), vec![], "{name}");
            assert_eq!(changes(&mut reader, model, &build(REST.0, [60, 0], REST.2)), vec![Change::Button(Key::Lt, false), Change::Button(Key::Rt, false)], "{name}");
        }
    }

    // Reports that carry no controls are skipped, never read as a pad at rest or pressed.
    #[test]
    fn other_reports_are_not_controls() {
        assert_eq!(parse(Model::DualSense, &[]), None);
        assert_eq!(parse(Model::DualSense, &[0x31, 0, 1]), None);
        assert_eq!(parse(Model::DualSense, &[0x05; 41]), None);
        assert_eq!(parse(Model::DualShock4, &[0x11, 0, 0, 128]), None);
        assert_eq!(model(0x054c, 0x0ce6), Some(Model::DualSense));
        assert_eq!(model(0x054c, 0x0df2), Some(Model::DualSense));
        assert_eq!(model(0x054c, 0x09cc), Some(Model::DualShock4));
        assert_eq!(model(0x045e, 0x0b13), None);
    }

    // A trigger read through an axis that rests at half travel or full travel, as a raw
    // controller read with another interface's mapping gives, is released until it moves
    // past its own rest: the player's endless fire.
    #[test]
    fn a_trigger_that_never_moved_is_released() {
        for rest in [0., 0.25, 0.500_008, 0.5] {
            let mut gate = TriggerGate::default();
            for i in 0..600 {
                let noise = if i % 2 == 0 { 0.004 } else { 0. };
                assert_eq!(gate.feed(rest + noise), None, "rest {rest}");
            }
            assert_eq!(gate.feed(1.), Some(true));
            assert_eq!(gate.feed(rest), Some(false));
        }
        // A digital trigger (on or off only) still presses on its first report.
        let mut gate = TriggerGate::default();
        assert_eq!(gate.feed(1.), Some(true));
        assert_eq!(gate.feed(0.), Some(false));
        assert_eq!(gate.feed(1.), Some(true));
        assert!(gate.pressed());
    }
}
