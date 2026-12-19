//! The standard path's events (gilrs, every system) turned into the seat's input, with the
//! same guards as the PlayStation report reader: a trigger is measured from its own rest,
//! a stick that has rested off centre since the pad arrived counts as centred, and only
//! the four stick axes and a qualified pair of triggers are used. So a pad whose layout is wrong or
//! unknown cannot fire, look or open anything by itself.
use super::sony::TriggerGate;
use super::{Input, Key};
use gilrs::{Axis, Button};

/// One standard-path event, already named by gilrs.
#[derive(Clone, Copy, Debug)]
pub(super) enum Raw {
    Button(Button, bool),
    /// A trigger's value, 0 (rest) to 1 (pulled): left 0, right 1.
    Trigger(usize, f32),
    Axis(Axis, f32),
}

/// A stick axis as the pad first showed it. An axis whose first report sits at the end of
/// its travel (a trigger read as a stick rests at -1) counts as centred while it stays near
/// that rest; it counts as a stick from the moment it reads centred.
#[derive(Clone, Copy, Debug, Default)]
struct StickRest {
    rest: Option<f32>,
    live: bool,
}

impl StickRest {
    fn feed(&mut self, value: f32) -> f32 {
        if self.live || value.abs() < 0.1 {
            self.live = true;
            return value;
        }
        let rest = *self.rest.get_or_insert(value);
        // Only a rest at the very end of travel is suspect: a stick's first report after a
        // quick push can be large, a trigger read as a stick rests at -1 or +1.
        if rest.abs() < 0.9 {
            self.live = true;
            value
        } else if (value - rest).abs() < 0.25 {
            0.
        } else {
            value
        }
    }
}

/// The seated pad's guards; a new pad starts afresh.
#[derive(Default)]
pub(super) struct Calibration {
    triggers: [TriggerGate; 2],
    pub(super) paired_triggers: bool,
    sticks: [StickRest; 4],
}

impl Calibration {
    pub fn input(&mut self, raw: Raw) -> Option<Input> {
        match raw {
            // The triggers' own on/off: their value decides (below).
            Raw::Button(Button::LeftTrigger2 | Button::RightTrigger2, _) => None,
            Raw::Button(button, down) => Key::button(button).map(|key| Input::Button(key, down)),
            Raw::Trigger(i, value) => {
                let down = self.triggers.get_mut(i)?.feed(value)?;
                Some(Input::Button([Key::Lt, Key::Rt][i], down))
            }
            Raw::Axis(axis @ (Axis::LeftZ | Axis::RightZ), value) if self.paired_triggers => {
                // gilrs normalizes raw axes to -1..1, button values to 0..1.
                self.input(Raw::Trigger(usize::from(axis == Axis::RightZ), (value + 1.) * 0.5))
            }
            Raw::Axis(axis, value) => {
                let index = match axis {
                    Axis::LeftStickX => 0,
                    Axis::LeftStickY => 1,
                    Axis::RightStickX => 2,
                    Axis::RightStickY => 3,
                    // Not a stick in the layout (Z axes, d-pad axes, unknown): never look or fire.
                    _ => return None,
                };
                // gilrs counts up as positive; the seat's sticks count down as positive.
                let value = if index % 2 == 1 { -value } else { value };
                Some(Input::Stick(index, self.sticks[index].feed(value.clamp(-1., 1.))))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(cal: &mut Calibration, raws: impl IntoIterator<Item = Raw>) -> Vec<String> {
        let mut out = Vec::new();
        for raw in raws {
            match cal.input(raw) {
                Some(Input::Button(key, down)) => out.push(format!("{key:?} {down}")),
                Some(Input::Stick(i, v)) if v.abs() > 0.05 => out.push(format!("stick {i} {v:.2}")),
                _ => {}
            }
        }
        out
    }

    #[test]
    fn paired_z_axes_fire_independently_only_on_a_triggerless_layout() {
        let mut cal = Calibration::default();
        let events = [
            Raw::Axis(Axis::LeftZ, -1.), Raw::Axis(Axis::RightZ, -1.),
            Raw::Axis(Axis::RightZ, 1.), Raw::Axis(Axis::LeftZ, 1.),
            Raw::Axis(Axis::LeftZ, -1.), Raw::Axis(Axis::RightZ, -1.),
        ];
        assert!(feed(&mut cal, events).is_empty());
        cal.paired_triggers = true;
        assert_eq!(feed(&mut cal, events), ["Rt true", "Lt true", "Lt false", "Rt false"]);
    }

    // A raw pad whose layout reads a centred stick axis (0.502 on Linux's 0 to 255, 0.500008
    // on Windows' raw controller) as a trigger, and a trigger axis resting at -1 as a stick
    // (and as a trigger): ten seconds of noise at rest press nothing and look nowhere.
    #[test]
    fn a_wrong_layout_at_rest_fires_and_looks_nowhere() {
        let mut cal = Calibration::default();
        let mut rest = Vec::new();
        for i in 0..1250 {
            let n = [0., 0.004, -0.004][i % 3];
            rest.push(Raw::Trigger(1, 0.502 + n));
            rest.push(Raw::Trigger(0, 0.500_008 + n));
            rest.push(Raw::Axis(Axis::RightStickX, -1. + n.abs()));
            rest.push(Raw::Axis(Axis::RightStickY, -1.));
            rest.push(Raw::Axis(Axis::LeftZ, -1. + n.abs()));
            rest.push(Raw::Axis(Axis::Unknown, 0.7));
            rest.push(Raw::Axis(Axis::LeftStickX, n));
        }
        assert_eq!(feed(&mut cal, rest), Vec::<String>::new());
        // The same pad still works when the player uses it.
        assert_eq!(feed(&mut cal, [Raw::Trigger(1, 1.), Raw::Trigger(1, 0.5)]), ["Rt true", "Rt false"]);
        assert_eq!(feed(&mut cal, [Raw::Axis(Axis::LeftStickX, 0.9)]), ["stick 0 0.90"]);
        assert_eq!(feed(&mut cal, [Raw::Button(Button::South, true)]), ["South true"]);
    }

    // A pad with a right layout: triggers rest at 0, sticks at the centre. Everything lands.
    #[test]
    fn a_right_layout_works_from_the_first_report() {
        let mut cal = Calibration::default();
        let got = feed(
            &mut cal,
            [
                Raw::Axis(Axis::RightStickX, 0.),
                Raw::Trigger(0, 1.),
                Raw::Button(Button::RightTrigger2, true),
                Raw::Trigger(0, 0.),
                Raw::Axis(Axis::RightStickY, 0.8),
                Raw::Axis(Axis::RightStickX, -1.),
                Raw::Button(Button::East, true),
                Raw::Button(Button::Mode, true),
            ],
        );
        assert_eq!(got, ["Lt true", "Lt false", "stick 3 -0.80", "stick 2 -1.00", "East true"]);
        // A stick held over as the pad arrives is centred until it comes back, then whole.
        let mut cal = Calibration::default();
        let got = feed(&mut cal, [0.98, 1., 0.3, 0.0, 1.].map(|v| Raw::Axis(Axis::LeftStickX, v)));
        assert_eq!(got, ["stick 0 0.30", "stick 0 1.00"]);
    }
}
