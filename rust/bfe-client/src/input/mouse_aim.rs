//! The modern flight mouse style (`flightMouseStyle`): the mouse moves a cursor held in a circle
//! about the reticle, and the craft turns toward it, faster the farther out it is.
//! The cursor stays where it is left. It is sent on the two axes a gamepad's stick
//! steers with, so the battle and the network see an ordinary stick.

use super::{ClientFlightCommand, ClientLook};

/// Mouse counts from the centre of the standard circle to its edge, at a flight sensitivity of 1.
const COUNTS_TO_EDGE: f64 = 252.0;
/// A gamepad stick past this on either steering axis is the one steering (the flight model's dead zone).
const PAD_DEAD_ZONE: f64 = 0.12;
/// The response curve the cursor steers through: `flightResponseCurve`'s default. The player's own
/// curve is a classic setting, off the menu in this style, so it does not shape the cursor.
const RESPONSE_CURVE: f64 = 1.35;

#[derive(Debug, Default)]
pub struct MouseAim {
    /// The cursor's offset from the centre as a share of the circle's radius: right and down on the screen.
    cursor: [f64; 2],
    /// The pilot's life the cursor belongs to (epoch, unit, generation); `None` out of a pilot's seat.
    life: Option<[f64; 3]>,
    pad_steers: bool,
    /// The circle's radius as a multiple of the standard one (`flightCursorBounds`).
    bounds: f64,
}

impl MouseAim {
    /// Takes one input step. `life` names the pilot flying in this style. `active` is false
    /// while a menu or another window has the input: the cursor then stays and nothing is sent.
    pub fn step(&mut self, life: Option<[f64; 3]>, active: bool, bounds: f64, flight: &mut ClientFlightCommand, look: &mut ClientLook) {
        if self.life != life {
            *self = Self { life, ..Self::default() };
        }
        self.bounds = if bounds.is_finite() { bounds.clamp(1.0, 3.0) } else { 1.0 };
        if life.is_none() || !active {
            return;
        }
        let sensitivity = if flight.scale.is_finite() && flight.scale > 0.0 { flight.scale } else { 1.0 };
        // `flight.invert` is on unless the player inverts: a mouse moved up then raises the nose.
        let vertical = if flight.invert { 1.0 } else { -1.0 };
        let moved = [look.x, look.y * vertical].map(|counts| if counts.is_finite() { counts * sensitivity / (COUNTS_TO_EDGE * self.bounds) } else { 0.0 });
        let x = self.cursor[0] + moved[0];
        let y = self.cursor[1] + moved[1];
        let length = x.hypot(y).max(1.0);
        self.cursor = [x / length, y / length];
        // The mouse steers by the cursor alone, not by the stick that springs back to the centre.
        *look = ClientLook::default();
        self.pad_steers = flight.pad_axes[..2].iter().any(|axis| axis.abs() > PAD_DEAD_ZONE);
        if !self.pad_steers {
            flight.pad_axes[0] = self.cursor[0];
            flight.pad_axes[1] = self.cursor[1];
            flight.curve = RESPONSE_CURVE;
        }
    }

    /// Whether the mouse moves the cursor rather than anything else.
    pub fn holds_mouse(&self) -> bool {
        self.life.is_some()
    }

    /// The cursor to draw, in radii of the standard circle: none out of a pilot's seat or while a
    /// gamepad steers.
    pub fn cursor(&self) -> Option<[f64; 2]> {
        (self.life.is_some() && !self.pad_steers).then(|| self.cursor.map(|share| share * self.bounds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFE: Option<[f64; 3]> = Some([1.0, 2.0, 3.0]);

    fn step(aim: &mut MouseAim, x: f64, y: f64) -> ([f64; 4], [f64; 2]) {
        let mut flight = ClientFlightCommand { scale: 1.0, invert: true, ..Default::default() };
        let mut look = ClientLook { x, y };
        aim.step(LIFE, true, 1.0, &mut flight, &mut look);
        (flight.pad_axes, [look.x, look.y])
    }

    #[test]
    fn the_cursor_stays_where_the_mouse_left_it_and_takes_the_mouse() {
        let mut aim = MouseAim::default();
        assert_eq!(step(&mut aim, 126.0, 0.0), ([0.5, 0.0, 0.0, 0.0], [0.0; 2]));
        assert_eq!(step(&mut aim, 0.0, 0.0).0, [0.5, 0.0, 0.0, 0.0]);
        assert_eq!(aim.cursor(), Some([0.5, 0.0]));
    }

    #[test]
    fn the_cursor_is_held_in_the_circle() {
        let mut aim = MouseAim::default();
        let axes = step(&mut aim, 3000.0, 4000.0).0;
        assert!((axes[0] - 0.6).abs() < 1e-12 && (axes[1] - 0.8).abs() < 1e-12, "{axes:?}");
    }

    #[test]
    fn a_mouse_moved_up_pitches_as_it_does_without_the_option() {
        for invert in [true, false] {
            let mut aim = MouseAim::default();
            let mut flight = ClientFlightCommand { scale: 1.0, invert, ..Default::default() };
            let mut look = ClientLook { x: 0.0, y: -126.0 };
            aim.step(LIFE, true, 1.0, &mut flight, &mut look);
            // The battle negates axis 1 into the stick; the mouse's own stick gains `invert ? -y : y`.
            let stick = -flight.pad_axes[1];
            assert_eq!(stick.signum(), if invert { 1.0 } else { -1.0 });
        }
    }

    #[test]
    fn a_menu_keeps_the_cursor_and_another_life_centres_it() {
        let mut aim = MouseAim::default();
        step(&mut aim, 126.0, 0.0);
        let mut flight = ClientFlightCommand { scale: 1.0, ..Default::default() };
        let mut look = ClientLook { x: 50.0, y: 0.0 };
        aim.step(LIFE, false, 1.0, &mut flight, &mut look);
        assert_eq!((flight.pad_axes, look.x, aim.cursor()), ([0.0; 4], 50.0, Some([0.5, 0.0])));
        aim.step(None, true, 1.0, &mut flight, &mut look);
        assert_eq!((aim.cursor(), aim.holds_mouse(), look.x), (None, false, 50.0));
        assert_eq!(step(&mut aim, 0.0, 0.0).0, [0.0; 4]);
    }

    #[test]
    fn wider_bounds_take_more_travel_and_draw_farther_out() {
        for (bounds, share, drawn) in [(1.0, 0.5, 0.5), (2.0, 0.25, 0.5), (3.0, 1.0 / 6.0, 0.5)] {
            let mut aim = MouseAim::default();
            let mut flight = ClientFlightCommand { scale: 1.0, invert: true, curve: 3.0, ..Default::default() };
            let mut look = ClientLook { x: 126.0, y: 0.0 };
            aim.step(LIFE, true, bounds, &mut flight, &mut look);
            assert_eq!((flight.pad_axes[0], flight.curve, aim.cursor()), (share, RESPONSE_CURVE, Some([drawn, 0.0])));
        }
    }

    #[test]
    fn a_gamepad_stick_past_its_dead_zone_wins() {
        let mut aim = MouseAim::default();
        let mut flight = ClientFlightCommand { scale: 1.0, invert: true, pad_axes: [0.0, -0.9, 0.3, 0.4], ..Default::default() };
        let mut look = ClientLook { x: 252.0, y: 0.0 };
        aim.step(LIFE, true, 1.0, &mut flight, &mut look);
        assert_eq!((flight.pad_axes, aim.cursor()), ([0.0, -0.9, 0.3, 0.4], None));
    }
}
