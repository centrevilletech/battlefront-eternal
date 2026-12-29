//! Moving between menu screens: one timeline for every screen, as the earlier
//! client's page theme moved them.
//!
//! The screen manager tells [`ScreenMotion`] which screen is up on every
//! frame, with the time of that frame. A change of screen is a move: it gets a
//! number, a direction (forward when the screen left is still on the stack under
//! the new one, back otherwise) and a start time. The screen left keeps being
//! drawn while it leaves; the new one enters at once and takes input from its
//! first frame. [`Curves`] turns the time since the move into the progress of
//! each kind of element, eased as the earlier client eased it:
//!
//! | element | leaving | entering |
//! | --- | --- | --- |
//! | title block | 0.2 s ease-in, fades and rises 1.2vh | from 0.1 s, 0.5 s, fades in from 1.6vh higher |
//! | title letters | - | from 0.12 s, 0.55 s, tracking closes from 0.32em |
//! | menu rows | row i from i x 18 ms (i <= 8), 0.24 s, out 5vw against the move | row i from 0.12 s + i x 38 ms (i <= 10), 0.42 s, in from 6vw |
//! | chosen row (forward) | 0.36 s: swells to 1.06 and brightens by 30 %, then fades to 1.10 | - |
//! | screen body (not rows) | 0.22 s ease-in, fades, shrinks to 0.97 | from 0.08 s, 0.5 s, fades in from 2vh lower at 0.97 |
//! | option rows | - | row i from 0.2 s + i x 22 ms (i <= 14), 0.34 s, in from 1.4vw right |
//! | bottom buttons, corner text | 0.2 s ease-in, fade, sink 1.6vh | from 0.22 s, 0.4 s, rise from 2.4vh lower |
//! | big logo, main menu <-> other | 0.62 s flight to the corner | 0.62 s flight from the corner |
//!
//! Entrances use cubic-bezier(.2, .8, .2, 1), the menu rows' exit
//! cubic-bezier(.55, 0, .75, .2), the logo cubic-bezier(.7, 0, .25, 1).
//! Everything is a function of wall time, so the motion is the same at any
//! frame rate and after a long frame; nothing here allocates after
//! construction.

use crate::page::motion::ease;
use crate::screens::{OptionsPageId, ScreenId, ShellApp};

/// Entrance easing: cubic-bezier(.2, .8, .2, 1).
const OUT: [f64; 4] = [0.2, 0.8, 0.2, 1.];
/// CSS `ease-in`.
const EASE_IN: [f64; 4] = [0.42, 0., 1., 1.];
/// CSS `ease-out`.
const EASE_OUT: [f64; 4] = [0., 0., 0.58, 1.];
/// The menu rows' exit.
const ROW_OUT: [f64; 4] = [0.55, 0., 0.75, 0.2];
/// The logo's flight.
const FLIGHT_EASE: [f64; 4] = [0.7, 0., 0.25, 1.];
/// A popup's box: it overshoots a little.
const POP: [f64; 4] = [0.2, 0.8, 0.2, 1.1];
/// CSS `ease`.
const EASE: [f64; 4] = [0.25, 0.1, 0.25, 1.];

/// Seconds a popup's box takes to pop up.
pub const POPUP: f64 = 0.26;
/// Seconds a popup takes to go.
pub const POPUP_OUT: f64 = 0.22;
/// Seconds a page of menus over a battle takes to fade in or out.
pub const PAGE_FADE: f64 = 0.25;

/// Seconds the logo takes between the main menu's middle and the corner.
pub const FLIGHT: f64 = 0.62;
/// Seconds after a move when every entrance has ended (the last menu row).
pub const ENTER_END: f64 = 0.12 + 10. * 0.038 + 0.42;
/// Seconds after a move when every exit has ended (the last menu row).
pub const LEAVE_END: f64 = 8. * 0.018 + 0.24;

/// Menu rows that get a step of their own on the way in (later rows share the last).
pub const ITEMS_IN: usize = 11;
/// Menu rows that get a step of their own on the way out.
pub const ITEMS_OUT: usize = 9;
/// Option rows that get a step of their own on the way in.
pub const ROWS_IN: usize = 15;

/// A move's number; elements remember the one they were made in. No move yet is 0.
pub type MoveNumber = i32;
/// "No screen is leaving": every element was made before it.
pub const NO_MOVE: MoveNumber = i32::MAX;

/// The screen the manager shows: `key` tells moves apart (a change of key is a
/// move), `instance` names what draws it (two keys can share one drawing, as
/// the option hub and its pages do: then only that drawing's new parts enter
/// and nothing leaves; an empty name draws nothing, as a battle with its pause
/// menu closed, so nothing of it leaves), `home` marks the screens with the big
/// logo (the gate and the main menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionScreen {
    pub key: &'static str,
    pub instance: &'static str,
    pub home: bool,
}

/// What a move was, for the sound that comes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub forward: bool,
    pub from: &'static str,
    pub to: &'static str,
}

/// How far each kind of element is through the current move, 0 (start) to 1
/// (done). Entrances run from the current move's start, exits from the start
/// of the move that made the leaving screen leave.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curves {
    pub head_in: f32,
    pub title_in: f32,
    pub body_in: f32,
    pub foot_in: f32,
    pub flight_in: f32,
    pub items_in: [f32; ITEMS_IN],
    pub rows_in: [f32; ROWS_IN],
    pub head_out: f32,
    pub body_out: f32,
    pub foot_out: f32,
    pub flight_out: f32,
    pub items_out: [f32; ITEMS_OUT],
    /// The chosen row's swell (1 = its size), brightening (0..0.7) and opacity.
    pub chosen_scale: f32,
    pub chosen_glow: f32,
    pub chosen_opacity: f32,
    /// A whole page of menus coming up over a battle, and going (0.25 s each).
    pub page_in: f32,
    pub page_out: f32,
    /// A popup coming up over the screen: its box (0.94 to full size, overshooting a little;
    /// 0.26 s) and the blur and dim behind it (0.2 s).
    pub popup_in: f32,
    pub popup_fade: f32,
    /// A popup going: it fades and shrinks back to 0.94, the blur and dim with it (0.22 s ease-in).
    pub popup_out: f32,
}

impl Curves {
    /// Everything at rest: entered, and nothing leaving.
    pub const DONE: Curves = Curves {
        head_in: 1.,
        title_in: 1.,
        body_in: 1.,
        foot_in: 1.,
        flight_in: 1.,
        items_in: [1.; ITEMS_IN],
        rows_in: [1.; ROWS_IN],
        head_out: 1.,
        body_out: 1.,
        foot_out: 1.,
        flight_out: 1.,
        items_out: [1.; ITEMS_OUT],
        chosen_scale: 1.10,
        chosen_glow: 0.,
        chosen_opacity: 0.,
        page_in: 1.,
        page_out: 1.,
        popup_in: 1.,
        popup_fade: 1.,
        popup_out: 1.,
    };

    fn eased(t: f64, delay: f64, duration: f64, curve: [f64; 4]) -> f32 {
        let x = (t - delay) / duration;
        if x <= 0. {
            0.
        } else if x >= 1. {
            1.
        } else {
            ease(x, curve[0], curve[1], curve[2], curve[3]) as f32
        }
    }

    /// The entrances `t` seconds after a move.
    pub fn enter(&mut self, t: f64) {
        self.head_in = Self::eased(t, 0.1, 0.5, OUT);
        self.title_in = Self::eased(t, 0.12, 0.55, OUT);
        self.body_in = Self::eased(t, 0.08, 0.5, OUT);
        self.foot_in = Self::eased(t, 0.22, 0.4, OUT);
        self.flight_in = Self::eased(t, 0., FLIGHT, FLIGHT_EASE);
        self.page_in = Self::eased(t, 0., PAGE_FADE, EASE);
        for (i, p) in self.items_in.iter_mut().enumerate() {
            *p = Self::eased(t, 0.12 + i as f64 * 0.038, 0.42, OUT);
        }
        for (i, p) in self.rows_in.iter_mut().enumerate() {
            *p = Self::eased(t, 0.2 + i as f64 * 0.022, 0.34, OUT);
        }
    }

    /// The exits `t` seconds after the move that started them.
    pub fn leave(&mut self, t: f64) {
        self.page_out = Self::eased(t, 0., PAGE_FADE, EASE);
        self.head_out = Self::eased(t, 0., 0.2, EASE_IN);
        self.body_out = Self::eased(t, 0., 0.22, EASE_IN);
        self.foot_out = Self::eased(t, 0., 0.2, EASE_IN);
        self.flight_out = Self::eased(t, 0., FLIGHT, FLIGHT_EASE);
        for (i, p) in self.items_out.iter_mut().enumerate() {
            *p = Self::eased(t, i as f64 * 0.018, 0.24, ROW_OUT);
        }
        // Two key frames with the timing applied to each (CSS): to 30 % the row
        // swells to 1.06 and brightens by 70 %, then it fades out growing to 1.10.
        let u = (t / 0.36).clamp(0., 1.);
        if u < 0.3 {
            let k = Self::eased(u, 0., 0.3, EASE_OUT) as f64;
            self.chosen_scale = (1. + 0.06 * k) as f32;
            self.chosen_glow = (0.7 * k) as f32;
            self.chosen_opacity = 1.;
        } else {
            let k = Self::eased(u, 0.3, 0.7, EASE_OUT) as f64;
            self.chosen_scale = (1.06 + 0.04 * k) as f32;
            self.chosen_glow = (0.7 * (1. - k)) as f32;
            self.chosen_opacity = (1. - k) as f32;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Shown {
    screen: MotionScreen,
    /// The move that made its drawing.
    made: MoveNumber,
}

#[derive(Clone, Copy, Debug)]
struct Leaving {
    instance: &'static str,
    home: bool,
    /// The moves whose elements belong to it: `from..until`.
    from: MoveNumber,
    until: MoveNumber,
    started: f64,
    back: bool,
}

/// A panel of one drawing giving way to another (the option hub to a page).
#[derive(Clone, Copy, Debug)]
struct PanelLeaving {
    key: &'static str,
    started: f64,
    back: bool,
}

/// The timeline of screen moves (see the module's notes).
#[derive(Clone, Debug)]
pub struct ScreenMotion {
    moves: MoveNumber,
    started: f64,
    back: bool,
    entering_from: MoveNumber,
    from_home: bool,
    current: Option<Shown>,
    leaving: Option<Leaving>,
    panel: Option<PanelLeaving>,
    /// The screen shown before any move comes up as it is, without an entrance.
    still: bool,
    /// Every screen comes up as it is (moves are still numbered and timed, for measuring).
    instant: bool,
    /// The next move's number is already taken (a screen made before it is shown carries it).
    reserved: bool,
    /// Popups opened so far, and when the open one came up.
    popups: MoveNumber,
    popup_opened: Option<f64>,
    popup_closed: Option<f64>,
    curves: Curves,
}

impl Default for ScreenMotion {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenMotion {
    pub fn new() -> Self {
        Self {
            moves: 0,
            started: 0.,
            back: false,
            entering_from: 0,
            from_home: false,
            current: None,
            leaving: None,
            panel: None,
            still: true,
            instant: false,
            reserved: false,
            popups: 0,
            popup_opened: None,
            popup_closed: None,
            curves: Curves::DONE,
        }
    }

    /// Whether a popup (a notice, a question, a key to press) is over the screen at `now`.
    /// A popup that was not open before comes up with its own small motion.
    pub fn observe_popup(&mut self, now: f64, open: bool) {
        match (open, self.popup_opened) {
            (true, None) => {
                self.popups = self.popups.saturating_add(1).min(NO_MOVE - 1);
                self.popup_opened = Some(now);
                self.popup_closed = None;
            }
            (false, Some(_)) => {
                self.popup_opened = None;
                self.popup_closed = (!self.instant).then_some(now);
            }
            _ => {}
        }
        if self.popup_closed.is_some_and(|closed| now - closed > POPUP_OUT) {
            self.popup_closed = None;
        }
        let t = match self.popup_opened {
            Some(opened) if !self.instant => now - opened,
            _ => f64::INFINITY,
        };
        self.curves.popup_in = Curves::eased(t, 0., POPUP, POP);
        self.curves.popup_fade = Curves::eased(t, 0., 0.2, EASE);
        let gone = self.popup_closed.map_or(f64::INFINITY, |closed| now - closed);
        self.curves.popup_out = Curves::eased(gone, 0., POPUP_OUT, EASE_IN);
    }

    /// Whether the popup that was open is still going: it stays drawn, taking no input.
    pub fn popup_closing(&self) -> bool {
        self.popup_closed.is_some()
    }

    /// Take the next move's number now: a screen made while the screen up is idle, before it is
    /// shown, remembers it, so its parts enter when the move to it comes (whatever the move).
    pub fn reserve(&mut self) -> MoveNumber {
        if !self.reserved {
            self.moves = self.moves.saturating_add(1).min(NO_MOVE - 1);
            self.reserved = true;
        }
        self.moves
    }

    /// The popups opened so far: a popup's box remembers the number it came up as.
    pub fn popups(&self) -> MoveNumber {
        self.popups
    }

    /// Screens change at once, with nothing entering or leaving: the menus as they were
    /// before moves had motion, for comparing frame times.
    pub fn set_instant(&mut self, instant: bool) {
        self.instant = instant;
    }

    /// The menus went away (a battle, a loading screen): the next screen shown
    /// comes up as it is.
    pub fn reset(&mut self) {
        self.reserved = false;
        self.popup_opened = None;
        self.popup_closed = None;
        self.current = None;
        self.leaving = None;
        self.panel = None;
        self.still = true;
        self.curves = Curves::DONE;
    }

    /// The screen up at `now` (seconds on any steady clock), and whether the
    /// move to it, if it is a new one, goes forward. Returns the move when this
    /// frame starts one.
    pub fn observe(&mut self, now: f64, screen: MotionScreen, forward: bool) -> Option<Move> {
        let previous = match self.current {
            Some(shown) if shown.screen.key == screen.key => {
                self.advance(now);
                return None;
            }
            previous => previous,
        };
        if !std::mem::take(&mut self.reserved) {
            self.moves = self.moves.saturating_add(1).min(NO_MOVE - 1);
        }
        self.started = now;
        self.back = !forward;
        let Some(old) = previous else {
            self.current = Some(Shown { screen, made: self.moves });
            self.entering_from = self.moves;
            self.from_home = screen.home;
            self.leaving = None;
            self.curves = Curves::DONE;
            return None;
        };
        self.still = false;
        self.from_home = old.screen.home;
        if self.instant {
            self.current = Some(Shown { screen, made: self.moves });
            self.entering_from = self.moves;
            self.leaving = None;
            self.curves = Curves::DONE;
            return Some(Move { forward, from: old.screen.key, to: screen.key });
        }
        let made = if old.screen.instance == screen.instance {
            // The same drawing: its own parts stay, only what it makes now enters; the panel it
            // showed may stay a moment to leave (the drawing keeps it while `leaving_panel` names it).
            self.entering_from = self.moves;
            self.panel = Some(PanelLeaving { key: old.screen.key, started: now, back: !forward });
            old.made
        } else {
            // Back onto the drawing that was still leaving: all of it enters again.
            let made = match self.leaving {
                Some(leaving) if leaving.instance == screen.instance => leaving.from,
                _ => self.moves,
            };
            // A screen that draws nothing (a battle with its menus closed) has nothing to enter.
            self.entering_from = if screen.instance.is_empty() { NO_MOVE } else { made };
            self.leaving = (!old.screen.instance.is_empty()).then_some(Leaving {
                instance: old.screen.instance,
                home: old.screen.home,
                from: old.made,
                until: self.moves,
                started: now,
                back: !forward,
            });
            made
        };
        self.current = Some(Shown { screen, made });
        self.advance(now);
        Some(Move { forward, from: old.screen.key, to: screen.key })
    }

    /// Step the curves to `now`, and let the leaving screen go once its exit is over.
    pub fn advance(&mut self, now: f64) {
        if self.still || self.instant {
            return;
        }
        self.curves.enter(now - self.started);
        if let Some(leaving) = self.leaving {
            let t = now - leaving.started;
            let to_home = self.current.is_some_and(|shown| shown.screen.home);
            let flies = leaving.home != to_home;
            if t > if flies { FLIGHT } else { LEAVE_END } {
                self.leaving = None;
            } else {
                self.curves.leave(t);
            }
        }
        if let Some(panel) = self.panel {
            let t = now - panel.started;
            if t > LEAVE_END {
                self.panel = None;
            } else if self.leaving.is_none() {
                self.curves.leave(t);
            }
        }
        if self.leaving.is_none() && self.panel.is_none() {
            self.curves.leave(f64::INFINITY);
        }
    }

    /// Whether anything still moves: the window must be drawn every frame until it stops.
    pub fn playing(&self, now: f64) -> bool {
        let popping = self.popup_opened.is_some_and(|opened| now - opened <= POPUP) || self.popup_closed.is_some();
        popping
            || (!self.still
                && (self.leaving.is_some() || self.panel.is_some() || now - self.started <= ENTER_END.max(FLIGHT)))
    }

    pub fn curves(&self) -> &Curves {
        &self.curves
    }
    /// The key of the screen shown, once one is.
    pub fn key(&self) -> Option<&'static str> {
        self.current.map(|shown| shown.screen.key)
    }
    /// The current move's number.
    pub fn moves(&self) -> MoveNumber {
        self.moves
    }
    /// Elements made in this move or later are entering.
    pub fn entering_from(&self) -> MoveNumber {
        self.entering_from
    }
    /// The moves whose elements are leaving (`from..until`); none: `NO_MOVE..NO_MOVE`.
    pub fn leaving_moves(&self) -> (MoveNumber, MoveNumber) {
        self.leaving.map_or((NO_MOVE, NO_MOVE), |leaving| (leaving.from, leaving.until))
    }
    /// The drawing that is leaving, if any.
    pub fn leaving_instance(&self) -> Option<&'static str> {
        self.leaving.map(|leaving| leaving.instance)
    }
    /// Whether the current move goes back.
    pub fn back(&self) -> bool {
        self.back
    }
    /// Whether the leaving screen (or panel) left going back.
    pub fn leave_back(&self) -> bool {
        match (self.leaving, self.panel) {
            (Some(leaving), _) => leaving.back,
            (None, Some(panel)) => panel.back,
            _ => false,
        }
    }
    /// The panel of the drawing still up that is leaving, by its key, if any.
    pub fn leaving_panel(&self) -> Option<&'static str> {
        self.panel.map(|panel| panel.key)
    }
    /// Whether the screen left by the current move had the big logo.
    pub fn from_home(&self) -> bool {
        self.from_home
    }
    /// Whether the screen up has the big logo.
    pub fn to_home(&self) -> bool {
        self.current.is_some_and(|shown| shown.screen.home)
    }
    /// Seconds since the current move began.
    pub fn since(&self, now: f64) -> f64 {
        now - self.started
    }
}

/// The screen the menus show, as moves see it: a popup or a dialog over a screen
/// (a notice, direct connection) is not a move, so the screen under it is the one
/// shown. The host page is a screen of its own. Returns that screen and how moves name it.
pub fn shown(app: &ShellApp) -> (ScreenId, MotionScreen) {
    let id = app
        .stack
        .iter()
        .rev()
        .copied()
        .find(|id| !matches!(id, ScreenId::Popup | ScreenId::DirectConnect))
        .unwrap_or(ScreenId::Main);
    let screen = |key, instance| MotionScreen { key, instance, home: false };
    let motion = match id {
        ScreenId::Gate => MotionScreen { key: "gate", instance: "gate", home: true },
        ScreenId::Main => MotionScreen { key: "main", instance: "main", home: true },
        ScreenId::Profile => screen("profile", "profile"),
        ScreenId::Singleplayer => screen("sp", "sp"),
        ScreenId::InstantAction => screen("ia", "ia"),
        ScreenId::Options => screen("options", "options"),
        // The option pages are screens of their own, drawn by the options screen.
        ScreenId::OptionsPage(page) => screen(
            match page {
                OptionsPageId::Game => "options:game",
                OptionsPageId::Video => "options:video",
                OptionsPageId::Audio => "options:audio",
                OptionsPageId::Controls => "options:controls",
            },
            "options",
        ),
        // The browser is one screen whichever list it shows.
        ScreenId::Multiplayer | ScreenId::MultiplayerList(_) => screen("mp", "mp"),
        ScreenId::HostDialog => screen("host", "host"),
        ScreenId::Mods => screen("mods", "mods"),
        ScreenId::Popup | ScreenId::DirectConnect => screen("main", "main"),
    };
    (id, motion)
}

/// Whether the move from `left` to the screen up goes forward: the screen left is
/// still on the stack under it (the gate gives way to the main menu forward).
pub fn forward(app: &ShellApp, left: ScreenId) -> bool {
    left == ScreenId::Gate || app.stack.contains(&left)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: MotionScreen = MotionScreen { key: "main", instance: "main", home: true };
    const GATE: MotionScreen = MotionScreen { key: "gate", instance: "gate", home: true };
    const SP: MotionScreen = MotionScreen { key: "sp", instance: "sp", home: false };
    const IA: MotionScreen = MotionScreen { key: "ia", instance: "ia", home: false };
    const HUB: MotionScreen = MotionScreen { key: "options", instance: "options", home: false };
    const VIDEO: MotionScreen = MotionScreen { key: "options:video", instance: "options", home: false };

    #[test]
    fn the_first_screen_comes_up_without_a_move() {
        let mut motion = ScreenMotion::new();
        assert_eq!(motion.observe(0.0, GATE, true), None);
        assert_eq!(*motion.curves(), Curves::DONE);
        assert!(!motion.playing(0.0));
        assert_eq!(motion.leaving_instance(), None);
    }

    #[test]
    fn a_move_numbers_itself_and_keeps_the_screen_left_while_it_leaves() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, GATE, true);
        let made = motion.moves();
        let step = motion.observe(1.0, MAIN, true).unwrap();
        assert_eq!(step, Move { forward: true, from: "gate", to: "main" });
        assert_eq!(motion.leaving_instance(), Some("gate"));
        assert_eq!(motion.leaving_moves(), (made, motion.moves()));
        assert_eq!(motion.entering_from(), motion.moves());
        // Gate to main: both have the big logo, nothing flies; the gate goes with its rows' exit.
        motion.observe(1.0 + LEAVE_END - 0.01, MAIN, true);
        assert_eq!(motion.leaving_instance(), Some("gate"));
        motion.observe(1.0 + LEAVE_END + 0.01, MAIN, true);
        assert_eq!(motion.leaving_instance(), None);
        assert_eq!(motion.leaving_moves(), (NO_MOVE, NO_MOVE));
    }

    #[test]
    fn the_logo_flight_holds_the_main_menu_until_it_lands() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, SP, true);
        assert!(motion.from_home() && !motion.to_home());
        motion.observe(1.0 + FLIGHT - 0.01, SP, true);
        assert_eq!(motion.leaving_instance(), Some("main"));
        assert!(motion.curves().flight_out > 0.99 && motion.curves().flight_out < 1.0);
        motion.observe(1.0 + FLIGHT + 0.01, SP, true);
        assert_eq!(motion.leaving_instance(), None);
    }

    #[test]
    fn entrances_follow_the_earlier_timings() {
        let mut c = Curves::DONE;
        c.enter(0.0);
        assert_eq!((c.head_in, c.items_in[0], c.rows_in[0], c.foot_in), (0., 0., 0., 0.));
        // Nothing moves before its delay.
        c.enter(0.119);
        assert_eq!(c.items_in[0], 0.);
        assert!(c.head_in > 0.);
        // Row 3 starts 3 x 38 ms after row 0.
        c.enter(0.12 + 3. * 0.038 + 0.001);
        assert!(c.items_in[3] > 0. && c.items_in[3] < 0.05);
        assert!(c.items_in[4] == 0.);
        c.enter(ENTER_END);
        assert!(c.items_in.iter().chain(c.rows_in.iter()).all(|p| *p > 0.999));
        assert!(c.head_in == 1. && c.body_in == 1. && c.foot_in == 1. && c.title_in == 1.);
    }

    #[test]
    fn the_chosen_row_swells_then_fades() {
        let mut c = Curves::DONE;
        c.leave(0.0);
        assert_eq!((c.chosen_scale, c.chosen_opacity), (1., 1.));
        assert_eq!((c.popup_in, c.popup_fade), (1., 1.));
        c.leave(0.36 * 0.3);
        assert!((c.chosen_scale - 1.06).abs() < 1e-4 && (c.chosen_glow - 0.7).abs() < 1e-4);
        assert_eq!(c.chosen_opacity, 1.);
        c.leave(0.36);
        assert!((c.chosen_scale - 1.10).abs() < 1e-4 && c.chosen_opacity < 1e-4);
        // The rows leave in order, 18 ms apart, the ninth and later together.
        c.leave(0.1);
        assert!(c.items_out[0] > c.items_out[1] && c.items_out[1] > c.items_out[2]);
    }

    #[test]
    fn the_same_wall_time_gives_the_same_picture_at_any_frame_rate() {
        // 60, 144 and an uncapped 1000 frames a second, and one long frame, all to 0.5 s.
        let at = |frames: &[f64]| {
            let mut motion = ScreenMotion::new();
            motion.observe(10.0, MAIN, true);
            motion.observe(20.0, SP, true);
            for t in frames {
                motion.observe(20.0 + t, SP, true);
            }
            *motion.curves()
        };
        let steps = |hz: f64| (1..=(0.5 * hz) as i32).map(|i| i as f64 / hz).collect::<Vec<_>>();
        let reference = at(&steps(60.));
        assert_eq!(at(&steps(144.)), reference);
        assert_eq!(at(&steps(1000.)), reference);
        assert_eq!(at(&[0.5]), reference);
        // And a frame longer than the whole move ends it.
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, SP, true);
        motion.observe(3.0, SP, true);
        assert_eq!(motion.leaving_instance(), None);
        assert!(!motion.playing(3.0));
        assert_eq!(motion.curves().items_in, [1.; ITEMS_IN]);
    }

    #[test]
    fn direction_is_the_callers_and_back_reverses_the_rows() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, SP, true);
        assert!(!motion.back());
        let step = motion.observe(3.0, MAIN, false).unwrap();
        assert!(!step.forward && motion.back() && motion.leave_back());
    }

    #[test]
    fn going_back_mid_move_brings_the_leaving_drawing_in_again() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        let main_made = motion.moves();
        motion.observe(1.0, SP, true);
        let sp_made = motion.moves();
        // Escape 0.1 s later: the main menu is still being drawn, leaving.
        motion.observe(1.1, MAIN, false);
        assert_eq!(motion.entering_from(), main_made);
        assert_eq!(motion.leaving_instance(), Some("sp"));
        assert_eq!(motion.leaving_moves(), (sp_made, motion.moves()));
        // Its entrance starts over from this move.
        assert_eq!(motion.curves().items_in[0], 0.);
    }

    #[test]
    fn a_page_of_the_same_drawing_leaves_nothing_and_enters_only_its_new_parts() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, HUB, true);
        motion.observe(3.0, HUB, true);
        let hub_moves = motion.moves();
        assert!(motion.observe(3.0, VIDEO, true).is_some());
        assert_eq!(motion.leaving_instance(), None);
        assert_eq!(motion.entering_from(), hub_moves + 1);
        // The hub's panel leaves on its own clock, forward, then is let go.
        assert_eq!(motion.leaving_panel(), Some("options"));
        assert!(!motion.leave_back() && motion.curves().items_out[0] == 0.);
        motion.observe(3.0 + LEAVE_END / 2., VIDEO, true);
        assert!(motion.curves().items_out[0] > 0. && motion.curves().items_out[0] < 1.);
        motion.observe(3.0 + LEAVE_END + 0.01, VIDEO, true);
        assert_eq!(motion.leaving_panel(), None);
        assert_eq!(motion.curves().items_out[0], 1.);
        // Back to the main menu: the whole options drawing (made at the hub's move) leaves.
        motion.observe(5.0, MAIN, false);
        assert_eq!(motion.leaving_moves(), (hub_moves, hub_moves + 2));
        assert_eq!(motion.leaving_instance(), Some("options"));
    }

    #[test]
    fn popups_and_dialogs_over_a_screen_are_not_moves() {
        let mut app = ShellApp::new(Default::default(), None);
        app.stack = vec![ScreenId::Main, ScreenId::Multiplayer, ScreenId::Popup];
        assert_eq!(shown(&app), (ScreenId::Multiplayer, MotionScreen { key: "mp", instance: "mp", home: false }));
        // The host page is a screen of its own, entered forward from the browser.
        app.stack = vec![ScreenId::Main, ScreenId::Multiplayer, ScreenId::HostDialog];
        assert_eq!(shown(&app), (ScreenId::HostDialog, MotionScreen { key: "host", instance: "host", home: false }));
        assert!(forward(&app, ScreenId::Multiplayer));
        app.stack = vec![ScreenId::Main, ScreenId::MultiplayerList(crate::screens::MultiplayerKind::Lan), ScreenId::DirectConnect];
        assert_eq!(shown(&app).1.key, "mp");
        app.stack = vec![ScreenId::Main, ScreenId::Options, ScreenId::OptionsPage(OptionsPageId::Video)];
        assert_eq!(shown(&app).1, MotionScreen { key: "options:video", instance: "options", home: false });
        assert!(forward(&app, ScreenId::Options));
        assert!(!forward(&app, ScreenId::Singleplayer));
        app.stack = vec![ScreenId::Main];
        assert!(forward(&app, ScreenId::Gate));
        assert!(shown(&app).1.home);
    }

    #[test]
    fn a_popup_pops_up_once_with_a_little_overshoot() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe_popup(1.0, false);
        assert_eq!(motion.popups(), 0);
        motion.observe_popup(2.0, true);
        assert_eq!(motion.popups(), 1);
        assert_eq!((motion.curves().popup_in, motion.curves().popup_fade), (0., 0.));
        assert!(motion.playing(2.1));
        // It passes its full size before settling.
        let peak = (1..26).map(|i| {
            motion.observe_popup(2.0 + i as f64 * 0.01, true);
            motion.curves().popup_in
        });
        assert!(peak.fold(0., f32::max) > 1.0);
        motion.observe_popup(2.0 + POPUP, true);
        assert_eq!((motion.curves().popup_in, motion.curves().popup_fade), (1., 1.));
        assert!(!motion.playing(2.0 + POPUP + 0.01));
        // Staying open is the same popup; closing and opening again is the next one.
        motion.observe_popup(3.0, true);
        motion.observe_popup(3.1, false);
        motion.observe_popup(3.2, true);
        assert_eq!(motion.popups(), 2);
    }

    #[test]
    fn a_closed_popup_fades_out_before_it_goes() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe_popup(1.0, true);
        motion.observe_popup(2.0, true);
        motion.observe_popup(3.0, false);
        assert!(motion.popup_closing() && motion.playing(3.0));
        assert_eq!(motion.curves().popup_out, 0.);
        motion.observe_popup(3.0 + POPUP_OUT / 2., false);
        let half = motion.curves().popup_out;
        assert!(half > 0. && half < 0.5, "ease-in starts slowly: {half}");
        motion.observe_popup(3.0 + POPUP_OUT + 0.01, false);
        assert!(!motion.popup_closing() && !motion.playing(3.3));
        assert_eq!(motion.curves().popup_out, 1.);
        // Opening again while one is going is a new popup, shown at once.
        motion.observe_popup(4.0, true);
        motion.observe_popup(4.05, false);
        motion.observe_popup(4.1, true);
        assert!(!motion.popup_closing() && motion.popups() == 3);
    }

    #[test]
    fn a_screen_that_draws_nothing_leaves_nothing() {
        let play = MotionScreen { key: "play", instance: "", home: false };
        let pause = MotionScreen { key: "pause:main", instance: "pause", home: false };
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, play, true);
        assert!(motion.observe(1.0, pause, true).is_some());
        assert_eq!(motion.leaving_instance(), None);
        assert_eq!(motion.leaving_moves(), (NO_MOVE, NO_MOVE));
        assert_eq!(motion.curves().page_in, 0.);
        motion.observe(1.25, pause, true);
        assert_eq!(motion.curves().page_in, 1.);
        // Closing: the menus leave and fade out; nothing of the battle enters.
        let made = motion.entering_from();
        motion.observe(3.0, play, false);
        assert_eq!(motion.leaving_instance(), Some("pause"));
        assert_eq!(motion.leaving_moves(), (made, motion.moves()));
        assert_eq!(motion.entering_from(), NO_MOVE);
        assert_eq!(motion.curves().page_out, 0.);
        motion.observe(3.0 + PAGE_FADE, play, false);
        assert_eq!(motion.curves().page_out, 1.);
        motion.observe(3.0 + LEAVE_END + 0.01, play, false);
        assert_eq!(motion.leaving_instance(), None);
    }

    #[test]
    fn a_screen_made_before_it_is_shown_enters_with_the_move() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, SP, true);
        let sp_made = motion.entering_from();
        motion.observe(3.0, SP, true);
        // Instant Action made while SINGLEPLAYER is idle: its parts carry the next move's number.
        let made = motion.reserve();
        assert_eq!(motion.reserve(), made);
        assert!(made > sp_made);
        motion.observe(4.0, IA, true);
        assert_eq!(motion.moves(), made);
        assert_eq!(motion.entering_from(), made);
        assert_eq!(motion.leaving_moves(), (sp_made, made));
        // The next move takes a new number again.
        motion.observe(6.0, SP, false);
        assert_eq!(motion.moves(), made + 1);
    }

    #[test]
    fn instant_moves_change_screens_at_once_but_still_count() {
        let mut motion = ScreenMotion::new();
        motion.set_instant(true);
        motion.observe(0.0, MAIN, true);
        assert!(motion.observe(1.0, SP, true).is_some());
        assert_eq!(*motion.curves(), Curves::DONE);
        assert_eq!(motion.leaving_instance(), None);
        assert_eq!(motion.entering_from(), motion.moves());
        assert!(motion.playing(1.5) && !motion.playing(3.0));
    }

    #[test]
    fn a_reset_shows_the_next_screen_as_it_is() {
        let mut motion = ScreenMotion::new();
        motion.observe(0.0, MAIN, true);
        motion.observe(1.0, IA, true);
        motion.reset();
        assert_eq!(motion.observe(1.2, IA, true), None);
        assert_eq!(*motion.curves(), Curves::DONE);
        assert_eq!(motion.leaving_instance(), None);
    }
}
