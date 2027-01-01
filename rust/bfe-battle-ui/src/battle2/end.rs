//! The 2005 game's end of a battle, as its end display runs it: the moment the battle is decided
//! the player's result shows over the battle in the middle of the screen (the VICTORY or DEFEAT
//! half of the game's `ig_victory_defeat` picture, 256 by 64, blue for a victory and red for a
//! defeat) while the battle goes on; 7.6 s later the screen fades to black over 1 s and stays
//! black under the statistics that follow. A battle that ends in a draw has neither picture nor
//! fade: its statistics come at once.
use super::paint::Painter;
use bfe_render::interface::Color;

/// Seconds the result shows before the fade begins.
pub const SHOWN: f32 = 7.6;
/// Seconds of the fade to black.
pub const FADE: f32 = 1.0;
/// The same two where the next battle comes too soon for them ([`EndShow::short`]).
pub const SHORT: [f32; 2] = [3.0, 0.5];
/// The result picture's size on the interface plane, centred on it.
const SIZE: [f64; 2] = [256., 64.];
/// The picture's colour for the player's victory and defeat.
const VICTORY: Color = [1. / 255., 86. / 255., 213. / 255., 1.];
const DEFEAT: Color = [192. / 255., 64. / 255., 64. / 255., 1.];

/// What the end display shows this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndShow {
    /// The player's team won (`Some(true)`), lost, or the battle was a draw (`None`).
    pub won: Option<bool>,
    /// Seconds since the battle was decided.
    pub age: f32,
    /// The next battle follows soon: the result shows [`SHORT`] so the statistics can be read.
    pub short: bool,
}

impl EndShow {
    /// Seconds the result shows, and of its fade.
    fn times(self) -> [f32; 2] {
        if self.short { SHORT } else { [SHOWN, FADE] }
    }

    /// The statistics are due: the fade has ended, or a draw shows none.
    pub fn stats_due(self) -> bool {
        let [shown, fade] = self.times();
        self.won.is_none() || self.age >= shown + fade
    }

    /// How black the screen is: 0 while the result shows, 1 once the fade has ended.
    pub fn darkness(self) -> f32 {
        if self.won.is_none() {
            return 1.;
        }
        let [shown, fade] = self.times();
        ((self.age - shown) / fade).clamp(0., 1.)
    }
}

/// The whole window, as a rectangle of the interface plane.
pub(super) fn window(p: &Painter<'_>) -> [f64; 4] {
    let [l, t] = p.viewport_point([0., 0.]);
    let [r, b] = p.viewport_point([1., 1.]);
    [l, t, r - l, b - t]
}

/// Black over the whole window at `alpha`.
pub(super) fn black(p: &mut Painter<'_>, alpha: f32) {
    if alpha > 0. {
        // The plane centred again: what was drawn before may have pinned it to an edge.
        p.place([0.5, 0.5]);
        let r = window(p);
        p.solid(r, [0., 0., 0., f64::from(alpha.min(1.))]);
    }
}

/// The result picture and the fade over everything drawn before.
pub(super) fn draw(p: &mut Painter<'_>, end: EndShow) {
    let Some(won) = end.won else { return };
    p.place([0.5, 0.5]);
    // A fallback language table may have artwork in a different language.
    // Use a picture only if its lettering matches the display preference.
    let texture = match bfe_render::hud_model2::language::active().code() {
        "fr" => p.art("_localize_french_ig_victory_defeat"),
        "de" => p.art("_localize_german_ig_victory_defeat"),
        "it" => p.art("_localize_italian_ig_victory_defeat"),
        "es" => p.art("_localize_spanish_ig_victory_defeat"),
        "en" => p.art("_localize_english_ig_victory_defeat"),
        _ => 0,
    };
    if texture != 0 {
        // The picture's upper half says VICTORY, its lower half DEFEAT.
        let uv = if won { [0., 0., 1., 0.5] } else { [0., 0.5, 1., 1.] };
        let at = [512. - SIZE[0] / 2., 384. - SIZE[1] / 2., SIZE[0], SIZE[1]];
        p.image(at, texture, uv, if won { VICTORY } else { DEFEAT }, 0);
    } else {
        let word = bfe_render::hud_model2::captions::caption(if won { "VICTORY" } else { "DEFEAT" });
        let setting = super::paint::Setting { font: "gamefont_large", align: 2, valign: 2, shadow: true, scale: 1.5, spacing: 1. };
        p.set_line(setting, [512., 384.], [0., 0.], if won { VICTORY } else { DEFEAT }, format_args!("{word}"));
    }
    black(p, end.darkness());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_shows_then_fades_to_black_before_the_statistics() {
        let at = |age| EndShow { won: Some(true), age, short: false };
        assert_eq!(at(0.).darkness(), 0.);
        assert_eq!(at(7.5).darkness(), 0.);
        assert!((at(8.1).darkness() - 0.5).abs() < 1e-5);
        assert!(!at(8.5).stats_due());
        assert_eq!(at(8.6).darkness(), 1.);
        assert!(at(8.6).stats_due());
        let draw = EndShow { won: None, age: 0., short: false };
        assert!(draw.stats_due());
        // With the next battle ten seconds away the statistics come after three and a half.
        let soon = |age| EndShow { short: true, ..at(age) };
        assert_eq!(soon(3.).darkness(), 0.);
        assert!((soon(3.25).darkness() - 0.5).abs() < 1e-5);
        assert!(!soon(3.4).stats_due() && soon(3.5).stats_due());
    }
}
