//! How a camera's authored field of view becomes the drawn picture.
//!
//! Both games give every field of view as the horizontal angle of a 4:3
//! picture, and both keep that horizontal angle on any window: a wider window
//! loses the top and bottom of the 4:3 picture. [`Lens::RELEASED`] is that rule;
//! the world's own camera keeps it.
//!
//! The player's lens ([`Lens::player`]) keeps the 4:3 picture's vertical angle
//! instead, so a wider window shows more at the sides and never less above and
//! below. A window narrower than 4:3 keeps the horizontal angle and gains
//! height. Wider than 12:5, which every 21:9 screen is not, the sides keep
//! widening at the square root of the extra width, so a 32:9 screen does not
//! stretch its edges.
//!
//! The player's scales then widen or narrow each group of cameras by one
//! factor on the tangent of the half angle. A zoom divides that same tangent,
//! so every zoom keeps its magnification at any setting.
use super::math::{Math, DEG, PI};

/// The window shape the games' angles describe.
pub const REFERENCE_ASPECT: f64 = 4.0 / 3.0;
/// A 4:3 picture's height over its width.
const REFERENCE_HEIGHT: f64 = 0.75;
/// Up to this width over height a wider window keeps the 4:3 picture's whole
/// height (12:5, a little wider than any 21:9 screen).
pub const FULL_WIDENING_ASPECT: f64 = 2.4;

/// The player's on-foot slider: the horizontal angle, in degrees, that a 16:9
/// window shows of a soldier's chase view. Both games' soldiers are 65 degrees
/// across at 4:3, which the player's lens shows as 80.7 degrees at 16:9: the
/// default, written 81.
pub const FOOT_DEFAULT: f64 = 81.0;
/// The narrowest on-foot setting: the soldier's 65 degrees across at 16:9 too,
/// the picture both games show on a 16:9 window.
pub const FOOT_MIN: f64 = 65.0;
/// The widest on-foot setting. Wider, the edges of a 16:9 picture stretch and
/// a chase view's soldier becomes small; 120 is about 88 degrees high.
pub const FOOT_MAX: f64 = 120.0;
/// The soldiers' chase view across at 4:3, in degrees.
const FOOT_REFERENCE: f64 = 65.0;
/// The vehicle and starfighter sliders scale the game's own angle of each
/// craft (they differ, a speeder bike's view being wider than a tank's) by a
/// factor from 0.75 (the picture the games show on a 16:9 window) to 1.5
/// (about 120 degrees across for the widest craft at 16:9).
pub const GROUP_MIN: f64 = 0.75;
pub const GROUP_MAX: f64 = 1.5;

/// Which of the player's scales a camera takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// A soldier's views (chase, eyes, zoom), a remote droid's and the death camera.
    Foot,
    /// Ground vehicle seats and turrets.
    Vehicle,
    /// Flying craft, every seat.
    Flight,
}

/// How first-person arms and their weapon are projected, against the drawn camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arms {
    /// The factor on the projection: the one that undoes the on-foot scale
    /// while the arms keep their class's own angle.
    pub scale: f64,
    /// Draw all of the model in view. Both games cut it 0.3 m before the eye,
    /// which their own picture mostly hides.
    pub whole: bool,
    /// Close the arms' open ends. Only a field of view the player chose can
    /// bring them into the picture, so the default angle draws no sleeves.
    pub sleeves: bool,
}

impl Default for Arms {
    fn default() -> Self {
        Self::OWN
    }
}

impl Arms {
    /// The games' own picture.
    pub const OWN: Self = Self { scale: 1.0, whole: false, sleeves: false };

    pub fn near(&self) -> f64 {
        if self.whole { 0.03 } else { 0.3 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    /// Keep the 4:3 picture's height on a wider window (false: the released rule).
    pub widen: bool,
    pub foot: f64,
    pub vehicle: f64,
    pub flight: f64,
}

impl Default for Lens {
    fn default() -> Self {
        Self::RELEASED
    }
}

impl Lens {
    /// The games' own rule: the authored horizontal angle on any window.
    pub const RELEASED: Self = Self { widen: false, foot: 1.0, vehicle: 1.0, flight: 1.0 };

    /// The player's lens with the three scales on the half angle's tangent.
    pub const fn player(foot: f64, vehicle: f64, flight: f64) -> Self {
        Self { widen: true, foot, vehicle, flight }
    }

    /// The player's lens from the settings' numbers: the on-foot angle at
    /// 16:9 in degrees and the two craft scales.
    pub fn from_settings(foot_degrees: f64, vehicle: f64, flight: f64) -> Self {
        Self::player(foot_scale(foot_degrees), group_scale(vehicle), group_scale(flight))
    }

    /// The group's scale (1 for a nonpositive or non-finite one).
    pub fn scale(&self, group: Group) -> f64 {
        let s = match group {
            Group::Foot => self.foot,
            Group::Vehicle => self.vehicle,
            Group::Flight => self.flight,
        };
        if s.is_finite() && s > 0.0 {
            s
        } else {
            1.0
        }
    }

    /// The arms' projection for the player's on-foot setting. `follow`: he lets
    /// the weapon follow it. `closed`: the arms' open ends can be closed. The
    /// models end just outside the games' own picture, so others only follow
    /// a narrower one. `bazooka`: the drawn weapon is held like a launcher.
    /// On a wide window the games' own cut takes its rear at the default
    /// angle too, so it is drawn whole there; every other weapon at the
    /// default keeps the games' own picture.
    pub fn arms(&self, follow: bool, closed: bool, bazooka: bool) -> Arms {
        let scale = self.scale(Group::Foot);
        Arms {
            scale: if follow && (scale <= 1.0 || closed) { 1.0 } else { scale },
            whole: scale != 1.0 || bazooka,
            sleeves: scale != 1.0,
        }
    }

    /// The tangent of half the drawn vertical angle, for an authored horizontal
    /// angle whose half has the tangent `across`, on a window `aspect` wide for
    /// its height. `released` is the width over height the released rule
    /// divides by: the window's own, or the narrower 4:3 that the 2005 game's
    /// ground vehicle seats keep. A window no wider than 4:3 draws as released,
    /// scaled.
    pub fn half_tan(&self, across: f64, aspect: f64, released: f64, group: Group) -> f64 {
        if !self.widen {
            return across / released;
        }
        let height = if wide(aspect) {
            across * REFERENCE_HEIGHT * gentle(aspect)
        } else {
            across / released
        };
        height * self.scale(group)
    }

    /// The tangent of half the authored horizontal angle a drawn vertical one
    /// came from: `half_tan` undone.
    pub fn across_tan(&self, height: f64, aspect: f64, released: f64, group: Group) -> f64 {
        if !self.widen {
            return height * released;
        }
        let height = height / self.scale(group);
        if wide(aspect) {
            height / gentle(aspect) / REFERENCE_HEIGHT
        } else {
            height * released
        }
    }

    /// The renderer's vertical field of view in degrees for an authored
    /// horizontal angle in radians.
    pub fn vertical<M: Math>(&self, across: f64, aspect: f64, released: f64, group: Group) -> f64 {
        2.0 * M::atan(self.half_tan(M::tan(across / 2.0), aspect, released, group)) * (180.0 / PI)
    }

    /// The authored horizontal angle in radians a drawn vertical field of view
    /// in degrees came from.
    pub fn across<M: Math>(&self, vertical: f64, aspect: f64, released: f64, group: Group) -> f64 {
        2.0 * M::atan(self.across_tan(M::tan(vertical * DEG / 2.0), aspect, released, group))
    }
}

fn wide(aspect: f64) -> bool {
    aspect > REFERENCE_ASPECT * (1.0 + 1e-9)
}

fn gentle(aspect: f64) -> f64 {
    if aspect > FULL_WIDENING_ASPECT {
        (FULL_WIDENING_ASPECT / aspect).sqrt()
    } else {
        1.0
    }
}

/// The on-foot scale for the slider's angle (degrees across at 16:9). The
/// default is exactly 1, so a profile at the default draws the default.
pub fn foot_scale(degrees: f64) -> f64 {
    if !degrees.is_finite() || degrees == FOOT_DEFAULT {
        return 1.0;
    }
    let degrees = degrees.clamp(FOOT_MIN, FOOT_MAX);
    let reference = (FOOT_REFERENCE.to_radians() / 2.0).tan() * REFERENCE_HEIGHT * (16.0 / 9.0);
    (degrees.to_radians() / 2.0).tan() / reference
}

/// A craft scale from its setting, inside the slider's range (1 when unset).
pub fn group_scale(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(GROUP_MIN, GROUP_MAX)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cameras::math::V8;

    const SHAPES: [f64; 6] = [5.0 / 4.0, 4.0 / 3.0, 16.0 / 10.0, 16.0 / 9.0, 64.0 / 27.0, 32.0 / 9.0];

    fn across_at(lens: &Lens, authored: f64, aspect: f64) -> f64 {
        let v = lens.vertical::<V8>(authored, aspect, aspect, Group::Foot);
        2.0 * ((v * DEG / 2.0).tan() * aspect).atan()
    }

    #[test]
    fn the_released_rule_keeps_the_horizontal_angle_bit_for_bit() {
        let lens = Lens::RELEASED;
        for aspect in SHAPES {
            for authored in [0.5, 1.1, 1.4] {
                let old = 2.0 * V8::atan(V8::tan(authored / 2.0) / aspect) * (180.0 / PI);
                let new = lens.vertical::<V8>(authored, aspect, aspect, Group::Vehicle);
                assert_eq!(old.to_bits(), new.to_bits());
                let back = lens.across::<V8>(new, aspect, aspect, Group::Vehicle);
                let old_back = 2.0 * V8::atan(V8::tan(new * DEG / 2.0) * aspect);
                assert_eq!(back.to_bits(), old_back.to_bits());
            }
        }
    }

    #[test]
    fn a_window_up_to_four_by_three_draws_as_released_at_the_default() {
        let lens = Lens::player(1.0, 1.0, 1.0);
        for aspect in [1.0, 5.0 / 4.0, 4.0 / 3.0, 960.0 / 720.0] {
            for authored in [0.4, 1.2] {
                let old = Lens::RELEASED.vertical::<V8>(authored, aspect, aspect, Group::Foot);
                let new = lens.vertical::<V8>(authored, aspect, aspect, Group::Foot);
                assert_eq!(old.to_bits(), new.to_bits());
            }
        }
    }

    #[test]
    fn wider_windows_keep_the_four_by_three_height_and_widen() {
        let lens = Lens::player(1.0, 1.0, 1.0);
        let authored = 1.2;
        let height = lens.vertical::<V8>(authored, 4.0 / 3.0, 4.0 / 3.0, Group::Foot);
        let mut last = authored;
        for aspect in [16.0 / 10.0, 16.0 / 9.0, 64.0 / 27.0] {
            let v = lens.vertical::<V8>(authored, aspect, aspect, Group::Foot);
            assert!((v - height).abs() < 1e-9, "{aspect}: {v} against {height}");
            let across = across_at(&lens, authored, aspect);
            assert!(across > last);
            last = across;
        }
    }

    #[test]
    fn narrower_windows_keep_the_horizontal_angle() {
        let lens = Lens::player(1.0, 1.0, 1.0);
        for aspect in [0.75, 1.0, 5.0 / 4.0] {
            let across = across_at(&lens, 1.0, aspect);
            assert!((across - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn past_twelve_by_five_the_sides_widen_gently() {
        let lens = Lens::player(1.0, 1.0, 1.0);
        let authored = 1.2;
        let at_limit = across_at(&lens, authored, FULL_WIDENING_ASPECT);
        let wide = across_at(&lens, authored, 32.0 / 9.0);
        let full = 2.0 * ((authored / 2.0).tan() * REFERENCE_HEIGHT * 32.0 / 9.0).atan();
        assert!(wide > at_limit && wide < full);
        // The tangent grows with the square root of the window's extra width.
        let ratio = (wide / 2.0).tan() / (at_limit / 2.0).tan();
        assert!((ratio - (32.0 / 9.0 / FULL_WIDENING_ASPECT).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn a_zoom_keeps_its_magnification_at_any_scale_and_shape() {
        for scale in [0.75, 1.0, 1.3] {
            let lens = Lens::player(scale, 1.0, 1.0);
            for aspect in SHAPES {
                for zoom in [2.0, 2.5, 8.0] {
                    let authored: f64 = 1.2;
                    let zoomed = 2.0 * ((authored / 2.0).tan() / zoom).atan();
                    let wide = lens.half_tan((authored / 2.0).tan(), aspect, aspect, Group::Foot);
                    let near = lens.half_tan((zoomed / 2.0).tan(), aspect, aspect, Group::Foot);
                    assert!((wide / near - zoom).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn each_group_takes_its_own_scale() {
        let lens = Lens::player(1.2, 0.8, 1.5);
        let t = 0.5;
        let base = Lens::player(1.0, 1.0, 1.0);
        for (group, s) in [(Group::Foot, 1.2), (Group::Vehicle, 0.8), (Group::Flight, 1.5)] {
            let a = lens.half_tan(t, 16.0 / 9.0, 16.0 / 9.0, group);
            let b = base.half_tan(t, 16.0 / 9.0, 16.0 / 9.0, group);
            assert!((a / b - s).abs() < 1e-12);
            assert!((lens.across_tan(a, 16.0 / 9.0, 16.0 / 9.0, group) - t).abs() < 1e-12);
        }
        assert_eq!(Lens::player(f64::NAN, -1.0, 0.0).scale(Group::Foot), 1.0);
        assert_eq!(Lens::player(f64::NAN, -1.0, 0.0).scale(Group::Vehicle), 1.0);
    }

    #[test]
    fn the_on_foot_slider_names_the_angle_a_sixteen_by_nine_window_shows() {
        assert_eq!(foot_scale(FOOT_DEFAULT), 1.0);
        assert_eq!(foot_scale(f64::NAN), 1.0);
        let lens = |d: f64| Lens::from_settings(d, 1.0, 1.0);
        let reference = FOOT_REFERENCE.to_radians();
        for degrees in [FOOT_MIN, 90.0, 100.0, FOOT_MAX] {
            let across = across_at(&lens(degrees), reference, 16.0 / 9.0);
            assert!((across.to_degrees() - degrees).abs() < 1e-6, "{degrees}: {}", across.to_degrees());
        }
        // The narrowest setting is the games' own 16:9 picture.
        let narrow = lens(FOOT_MIN).vertical::<V8>(reference, 16.0 / 9.0, 16.0 / 9.0, Group::Foot);
        let stock = Lens::RELEASED.vertical::<V8>(reference, 16.0 / 9.0, 16.0 / 9.0, Group::Foot);
        assert!((narrow - stock).abs() < 1e-9);
        // Out of range numbers are held at the ends.
        assert_eq!(foot_scale(200.0), foot_scale(FOOT_MAX));
        assert_eq!(foot_scale(10.0), foot_scale(FOOT_MIN));
        // The default's picture: 80.7 degrees across at 16:9.
        let default = across_at(&lens(FOOT_DEFAULT), reference, 16.0 / 9.0).to_degrees();
        assert!((default - 80.69).abs() < 0.01, "{default}");
    }

    #[test]
    fn arms_follow_a_wider_view_only_when_their_ends_can_be_closed() {
        let arms = |degrees, follow, closed| Lens::from_settings(degrees, 1.5, 1.5).arms(follow, closed, false);
        for (follow, closed) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(arms(FOOT_DEFAULT, follow, closed), Arms::OWN);
        }
        // A launcher held to the shoulder is whole at the default too, but
        // draws no sleeves there; other weapons keep the games' picture.
        let launcher = Lens::from_settings(FOOT_DEFAULT, 1.5, 1.5).arms(false, false, true);
        assert_eq!(launcher, Arms { scale: 1.0, whole: true, sleeves: false });
        assert_eq!(launcher.near(), 0.03);
        let wide = foot_scale(FOOT_MAX);
        assert_eq!(arms(FOOT_MAX, true, true), Arms { scale: 1.0, whole: true, sleeves: true });
        for (follow, closed) in [(false, false), (false, true), (true, false)] {
            assert_eq!(arms(FOOT_MAX, follow, closed), Arms { scale: wide, whole: true, sleeves: true });
        }
        assert_eq!(arms(FOOT_MIN, true, false).scale, 1.0);
        assert_eq!(arms(FOOT_MIN, false, false).scale, foot_scale(FOOT_MIN));
        assert_eq!((Arms::OWN.near(), arms(FOOT_MAX, true, true).near()), (0.3, 0.03));
        // The default's neighbours draw the weapon whole at any setting, so
        // a launcher does not change as the slider crosses the default.
        for degrees in [FOOT_DEFAULT - 1.0, FOOT_DEFAULT + 1.0] {
            assert_eq!(arms(degrees, true, true).near(), 0.03);
            assert_eq!(arms(degrees, false, false).near(), 0.03);
            assert!(arms(degrees, false, false).sleeves);
        }
    }

    #[test]
    fn craft_scales_stay_in_the_sliders_range() {
        assert_eq!(group_scale(1.0), 1.0);
        assert_eq!(group_scale(f64::INFINITY), 1.0);
        assert_eq!(group_scale(0.1), GROUP_MIN);
        assert_eq!(group_scale(9.0), GROUP_MAX);
    }
}
