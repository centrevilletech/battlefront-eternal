//! The console layouts use physical button positions, independent of the player's keyboard map.
pub mod assist;
use super::{Action, BattleCommands, ClientLook, FlightAction, FlightHeld, Held, Swbf2Actions};
use bfe_family::GameFamily;
use bfe_interface::hotkeys::ControlContext;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PadKey {
    South,
    East,
    West,
    North,
    Back,
    Start,
    Lb,
    Rb,
    Lt,
    Rt,
    Ls,
    Rs,
    Up,
    Down,
    Left,
    Right,
}

impl PadKey {
    pub const BINDABLE: [Self; 15] = [
        Self::South,
        Self::East,
        Self::West,
        Self::North,
        Self::Back,
        Self::Lb,
        Self::Rb,
        Self::Lt,
        Self::Rt,
        Self::Ls,
        Self::Rs,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
    ];
    fn bit(self) -> u32 {
        1 << self as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    Press(Action),
    Flight(FlightAction),
    Fire(usize),
    Sprint,
    Brake,
    Boost,
    Block,
    Lock,
    Squad,
    MapScoreboard,
    Perspective,
    Accept,
    Decline,
    Unbound,
}

impl Binding {
    /// The label in the game's own terms where the games differ (crouch, then prone or roll).
    pub fn label_in(self, game: GameFamily) -> &'static str {
        match (self, game) {
            (Self::Press(Action::Crouch), GameFamily::Swbf1) => "Crouch (tap twice: prone)",
            (Self::Press(Action::Crouch), GameFamily::Swbf2) => "Crouch (while running: roll)",
            _ => self.label(),
        }
    }

    pub fn label(self) -> &'static str {
        use Action::*;
        match self {
            Self::Press(action) => match action {
                Jump => "Jump",
                Crouch => "Crouch / evade",
                Prone => "Prone",
                Use => "Use / enter",
                Reload => "Reload",
                NextPrimary => "Next weapon / position",
                NextSecondary => "Next secondary",
                Zoom => "Zoom",
                SquadMoveOut => "Move out",
                SquadAtEase => "At ease",
                SquadFollow => "Follow",
                SquadHold => "Hold",
                _ => "Action",
            },
            Self::Flight(FlightAction::Takeoff) => "Take off / land",
            Self::Flight(FlightAction::Trick) => "Evade",
            Self::Flight(FlightAction::TargetLock) | Self::Lock => "Track target",
            Self::Flight(FlightAction::Immelmann) => "Loop",
            Self::Fire(0) => "Primary attack",
            Self::Fire(_) => "Secondary attack",
            Self::Sprint => "Sprint",
            Self::Brake => "Brake",
            Self::Boost => "Boost",
            Self::Block => "Saber block",
            Self::Squad => "Squad command",
            Self::MapScoreboard => "Map (hold: scoreboard)",
            Self::Perspective => "Change view",
            Self::Accept => "Accept offer",
            Self::Decline => "Decline offer",
            Self::Unbound => "Unassigned",
        }
    }
}

/// One row of a game's default pad layout: a physical button, the seats it acts in, what it does.
#[derive(Clone, Copy)]
pub struct Entry {
    pub key: PadKey,
    pub seats: u8,
    pub binding: Binding,
}

const fn seats(list: &[ControlContext]) -> u8 {
    let mut bits = 0;
    let mut i = 0;
    while i < list.len() {
        bits |= 1 << list[i] as u8;
        i += 1;
    }
    bits
}

const fn row(key: PadKey, on: &[ControlContext], binding: Binding) -> Entry {
    Entry { key, seats: seats(on), binding }
}

use ControlContext::{Infantry as FOOT, Jedi as HERO, Starfighter as FLY, Turret as GUN, Vehicle as DRIVE};

/// The 2004 game's console layout (its Xbox manual, pages 3 and 4). The original's black and
/// white buttons sit on the right and left shoulders: black switches the primary weapon and
/// the position inside a vehicle, white the secondary weapon. The 2004 game has no hero or
/// turret seat of its own (a gunner's seat is a vehicle seat there).
pub const SWBF1: &[Entry] = &[
    row(PadKey::Rt, &[FOOT, DRIVE, FLY], Binding::Fire(0)),
    row(PadKey::Lt, &[FOOT, DRIVE, FLY], Binding::Fire(1)),
    row(PadKey::North, &[FOOT, DRIVE, FLY], Binding::Press(Action::Use)),
    row(PadKey::Back, &[FOOT, DRIVE, FLY], Binding::MapScoreboard),
    row(PadKey::South, &[FOOT], Binding::Press(Action::Jump)),
    row(PadKey::South, &[FLY], Binding::Flight(FlightAction::Takeoff)),
    // A tap crouches; two quick taps go prone (sampled below).
    row(PadKey::East, &[FOOT], Binding::Press(Action::Crouch)),
    row(PadKey::West, &[FOOT], Binding::Press(Action::Reload)),
    row(PadKey::Lb, &[FOOT], Binding::Press(Action::NextSecondary)),
    row(PadKey::Rb, &[FOOT, DRIVE, FLY], Binding::Press(Action::NextPrimary)),
    row(PadKey::Rs, &[FOOT, DRIVE, FLY], Binding::Press(Action::Zoom)),
    row(PadKey::Up, &[FOOT, DRIVE, FLY], Binding::Press(Action::SquadMoveOut)),
    row(PadKey::Down, &[FOOT, DRIVE, FLY], Binding::Press(Action::SquadHold)),
    row(PadKey::Left, &[FOOT, DRIVE, FLY], Binding::Press(Action::SquadAtEase)),
    row(PadKey::Right, &[FOOT, DRIVE, FLY], Binding::Press(Action::SquadFollow)),
];

/// The 2005 game's console layout (its Xbox manual, pages 3 to 5, and PS2 controls). On foot,
/// right shoulder switches the primary weapon and left shoulder switches the secondary weapon
/// (matching the 2004 layout, the 2005 PS2 layout, and the right/left fire triggers), while
/// West reloads and D-pad down tracks a target (matching 2004 and modern shooters; Hero,
/// Vehicle, Starfighter, and Turret keep West on track/lock-on where there is no reload).
/// On Hero, left shoulder blocks and right shoulder cycles Force powers; inside vehicles and
/// turrets, right shoulder switches position; in starfighters, left shoulder loops.
pub const SWBF2: &[Entry] = &[
    row(PadKey::Rt, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::Fire(0)),
    row(PadKey::Lt, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::Fire(1)),
    row(PadKey::North, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::Press(Action::Use)),
    row(PadKey::Back, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::MapScoreboard),
    row(PadKey::South, &[FOOT, HERO], Binding::Press(Action::Jump)),
    // A hull reads the jump key as its brake.
    row(PadKey::South, &[DRIVE], Binding::Brake),
    row(PadKey::South, &[FLY], Binding::Flight(FlightAction::Takeoff)),
    // A tap crouches; while running it rolls (sampled below).
    row(PadKey::East, &[FOOT, HERO], Binding::Press(Action::Crouch)),
    row(PadKey::East, &[FLY], Binding::Flight(FlightAction::Trick)),
    row(PadKey::West, &[FOOT], Binding::Press(Action::Reload)),
    row(PadKey::West, &[HERO, DRIVE, GUN], Binding::Lock),
    row(PadKey::West, &[FLY], Binding::Flight(FlightAction::TargetLock)),
    row(PadKey::Lb, &[FOOT], Binding::Press(Action::NextSecondary)),
    row(PadKey::Lb, &[HERO], Binding::Block),
    row(PadKey::Lb, &[FLY], Binding::Flight(FlightAction::Immelmann)),
    row(PadKey::Rb, &[FOOT, DRIVE, FLY, GUN], Binding::Press(Action::NextPrimary)),
    row(PadKey::Rb, &[HERO], Binding::Press(Action::NextSecondary)),
    row(PadKey::Ls, &[FOOT, HERO], Binding::Sprint),
    row(PadKey::Ls, &[DRIVE], Binding::Boost),
    row(PadKey::Ls, &[FLY, GUN], Binding::Press(Action::Zoom)),
    row(PadKey::Rs, &[FOOT, HERO, DRIVE, GUN], Binding::Press(Action::Zoom)),
    row(PadKey::Rs, &[FLY], Binding::Boost),
    row(PadKey::Up, &[FOOT, DRIVE, FLY], Binding::Squad),
    row(PadKey::Down, &[FOOT], Binding::Lock),
    row(PadKey::Down, &[FLY], Binding::Perspective),
    row(PadKey::Left, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::Accept),
    row(PadKey::Right, &[FOOT, HERO, DRIVE, FLY, GUN], Binding::Decline),
];

pub fn layout(game: GameFamily) -> &'static [Entry] {
    match game {
        GameFamily::Swbf1 => SWBF1,
        GameFamily::Swbf2 => SWBF2,
    }
}

/// The default button of an action in a seat, if the layout gives it one.
pub fn default_key(game: GameFamily, seat: ControlContext, action: Binding) -> Option<PadKey> {
    let bit = 1 << seat as u8;
    layout(game).iter().find(|e| e.binding == action && e.seats & bit != 0).map(|e| e.key)
}

pub fn binding(game: GameFamily, seat: ControlContext, key: PadKey) -> Binding {
    let bit = 1 << seat as u8;
    layout(game)
        .iter()
        .find(|e| e.key == key && e.seats & bit != 0)
        .map_or(Binding::Unbound, |e| e.binding)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VibrationLevel {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl VibrationLevel {
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::Medium, Self::High];

    pub fn gain(self) -> f32 {
        match self {
            Self::Off => 0.0,
            Self::Low => 0.35,
            Self::Medium => 0.65,
            Self::High => 1.0,
        }
    }

    pub fn is_enabled(self) -> bool {
        self != Self::Off
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
        }
    }

    pub fn step(self, dir: i32) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(2) as i32;
        Self::ALL[(idx + dir).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

impl<'de> Deserialize<'de> for VibrationLevel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = VibrationLevel;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a vibration level (off, low, medium, high) or legacy boolean")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(if v {
                    VibrationLevel::Medium
                } else {
                    VibrationLevel::Off
                })
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                match v.trim().to_ascii_lowercase().as_str() {
                    "off" | "none" => Ok(VibrationLevel::Off),
                    "low" => Ok(VibrationLevel::Low),
                    "medium" | "med" | "normal" => Ok(VibrationLevel::Medium),
                    "high" => Ok(VibrationLevel::High),
                    other => Err(E::unknown_variant(other, &["off", "low", "medium", "high"])),
                }
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

const DEFAULT_MOVEMENT_THRESHOLD: u8 = 10;
// A full diagonal has about 71% on each axis. Leave room for imperfect pushes.
pub(crate) const MAX_MOVEMENT_THRESHOLD: u8 = 50;

fn default_movement_threshold(value: &u8) -> bool {
    *value == DEFAULT_MOVEMENT_THRESHOLD
}

// A bad value in just this field must not discard the player's button layouts.
fn read_movement_threshold<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_f64().map_or(DEFAULT_MOVEMENT_THRESHOLD, |v| {
        v.clamp(0., f64::from(MAX_MOVEMENT_THRESHOLD)).round() as u8
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub dead_zone: u8,
    /// On foot, each direction activates past this percentage of travel after the dead zone.
    #[serde(deserialize_with = "read_movement_threshold", skip_serializing_if = "default_movement_threshold")]
    pub movement_threshold: u8,
    pub sensitivity: u8,
    pub invert: bool,
    pub vibration: VibrationLevel,
    /// Aim help where it is allowed: always in Instant Action, online only on a server that
    /// allows it (look slowdown only). On by default, as on the consoles.
    pub assist: bool,
    /// Look response curve in tenths: the look speed follows the stick's push to this power.
    pub curve: u8,
    /// Extra look speed, in percent, reached after holding the look stick fully over for 0.4 s.
    pub acceleration: u8,
    /// Swap menu confirm and back between South (bottom) and East (right).
    /// Useful for Nintendo Switch controllers when players prefer A (right) to confirm.
    pub swap_confirm: bool,
    /// Windows: read PlayStation pads from their own reports (Direct) rather than through
    /// the system's game controller interface (Standard). Does nothing elsewhere.
    pub playstation_direct: bool,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            dead_zone: 18,
            movement_threshold: DEFAULT_MOVEMENT_THRESHOLD,
            sensitivity: 100,
            invert: false,
            vibration: VibrationLevel::Medium,
            assist: true,
            curve: 20,
            acceleration: 40,
            swap_confirm: false,
            playstation_direct: true,
        }
    }
}

/// The look stick after its dead zone, bent by the response curve: small pushes aim finely and
/// a full push still turns at full speed.
pub fn look_curve(v: [f64; 2], tuning: Tuning) -> [f64; 2] {
    let push = v[0].hypot(v[1]);
    if !(push > 0.) {
        return [0.; 2];
    }
    let exponent = f64::from(tuning.curve.clamp(10, 30)) / 10.;
    let shaped = push.min(1.).powf(exponent);
    v.map(|c| c * shaped / push)
}

/// Ticks of a full look push before the acceleration is complete (0.4 s at 60 ticks a second).
const RAMP_TICKS: u16 = 24;

pub fn stick(x: f32, y: f32, tuning: Tuning) -> [f64; 2] {
    let (x, y) = (f64::from(x), f64::from(y));
    let radius = x.hypot(y);
    let dead = f64::from(tuning.dead_zone.min(85)) * 0.01;
    if !radius.is_finite() || radius <= dead {
        return [0.; 2];
    }
    let scale = (radius.min(1.) - dead) / ((1. - dead) * radius);
    [x * scale, y * scale]
}

/// The threshold still opens when either axis crosses it. Along this direction,
/// stretch the remaining travel to 0..1 without clipping the smaller component.
fn foot_axes([x, y]: [f64; 2], cutoff: f64) -> [f64; 2] {
    let peak = jsrt::js_max(x.abs(), y.abs());
    if peak <= cutoff {
        return [0.; 2];
    }
    // The threshold lies at radius * cutoff / peak. Subtract from the
    // peak directly so even the first push above it stays positive.
    let radius = jsrt::js_min(jsrt::js_hypot2(x, y), 1.);
    let scale = (peak - cutoff) / (peak - cutoff * radius);
    [-y * scale, x * scale]
}

#[derive(Default)]
pub struct Controller {
    held: u32,
    // A command has one bit per action. Keep separate taps for successive
    // commands when a frame covers several ticks. Fire already has counts.
    presses: [u8; 16],
    handing_off: bool,
    pub axes: [f32; 4],
    pub tuning: Tuning,
    pub seat: Option<(GameFamily, ControlContext)>,
    pub assist: assist::Assist,
    pub(super) fire_presses: [u32; 2],
    stance_tap: Option<u32>,
    full_ticks: u16,
    /// Mouse counts in this command before the on-foot stick and assist were added ([`StickTurn`]).
    pub(crate) mouse_before_stick: Option<[f64; 2]>,
    /// The seat is a 2005 turret on a server that turns it by its class speeds: the look stick
    /// is a speed (sent as the pad's axes), not mouse movement the turret would bank.
    pub rate_turret: bool,
    pub(crate) gunner_boost: bool,
}

impl Controller {
    pub fn clear(&mut self) {
        self.held = 0;
        self.presses.fill(0);
        self.handing_off = false;
        self.gunner_boost = false;
        self.axes = [0.; 4];
        self.stance_tap = None;
        self.full_ticks = 0;
        self.mouse_before_stick = None;
        self.seat = None;
        self.assist = assist::Assist::default();
        self.fire_presses = [0; 2];
    }

    /// A mouse event (including gyro mouse) or unplug can land between the
    /// pad poll and the next tick. Release holds now, keep accepted presses.
    pub(crate) fn handoff(&mut self) {
        if self.presses == [0; 16] {
            self.clear();
            return;
        }
        self.handing_off = true;
        self.held = 0;
        self.axes = [0.; 4];
        self.gunner_boost = false;
        self.assist = assist::Assist::default();
    }

    pub fn occupy(&mut self, game: GameFamily, context: ControlContext) {
        self.handing_off = false;
        if self.seat != Some((game, context)) {
            self.clear();
            self.seat = Some((game, context));
        }
    }

    pub fn button(&mut self, button: PadKey, down: bool) -> Option<usize> {
        let bit = button.bit();
        if !down {
            self.held &= !bit;
            return None;
        }
        if self.held & bit != 0 {
            return None;
        }
        self.held |= bit;
        let (game, seat) = self.seat?;
        let count = &mut self.presses[button as usize];
        if let Binding::Fire(i) = binding(game, seat, button) {
            *count = 1;
            self.fire_presses[i] = self.fire_presses[i].saturating_add(1);
            Some(i)
        } else {
            *count = count.saturating_add(1);
            None
        }
    }

    pub fn moving(&self) -> bool {
        stick(self.axes[0], self.axes[1], self.tuning) != [0.; 2]
    }

    pub fn firing_primary(&self) -> bool {
        !self.handing_off && (self.held & PadKey::Rt.bit() != 0 || self.presses[PadKey::Rt as usize] != 0)
    }

    pub fn sample(&mut self, commands: &mut BattleCommands, extra: &mut Swbf2Actions) {
        self.mouse_before_stick = None;
        let Some((game, seat)) = self.seat else {
            return;
        };
        use bfe_sim::combat::combo::ComboButton;
        let (cmd, look, flight, view) = commands;
        let second = game == GameFamily::Swbf2;
        let pilot = seat == ControlContext::Starfighter;
        let [lx, ly, rx, ry] = self.axes;
        let left = stick(lx, ly, self.tuning);
        let right = stick(rx, ry, self.tuning);
        let (travel, aim) = if pilot { (right, left) } else { (left, right) };
        let on_foot = matches!(seat, ControlContext::Infantry | ControlContext::Jedi);
        let threshold = if on_foot {
            self.tuning.movement_threshold.min(MAX_MOVEMENT_THRESHOLD)
        } else {
            DEFAULT_MOVEMENT_THRESHOLD
        };
        let cutoff = f64::from(threshold) / 100.;
        let gain = f64::from(self.tuning.sensitivity.clamp(20, 220)) / 100.;
        let invert = if self.tuning.invert { -1. } else { 1. };
        if pilot {
            // Released aircraft input accepts absolute turn/pitch and throttle/roll axes.
            flight.pad_axes = [
                (aim[0] * gain).clamp(-1., 1.),
                (aim[1] * gain * invert).clamp(-1., 1.),
                travel[0],
                travel[1],
            ];
        } else {
            // A full push held keeps speeding up the turn to the acceleration's top.
            if self.rate_turret && seat == ControlContext::Turret {
                // The stick asks for a speed, up to the turret's class speed at any sensitivity.
                let aim = look_curve(aim, self.tuning);
                flight.pad_axes = [(aim[0] * gain).clamp(-1., 1.), (aim[1] * gain * invert).clamp(-1., 1.), 0., 0.];
                self.full_ticks = 0;
            } else {
                let push = aim[0].hypot(aim[1]);
                self.full_ticks = if push >= 0.9 { (self.full_ticks + 1).min(RAMP_TICKS) } else { 0 };
                let ramp = f64::from(self.full_ticks) / f64::from(RAMP_TICKS);
                let accel = 1. + f64::from(self.tuning.acceleration.min(100)) / 100. * ramp;
                let aim = look_curve(aim, self.tuning);
                let counts = 24. * gain * accel * (1. - self.assist.slowdown);
                let mouse_sign = if cmd.invert == Some(true) { -1. } else { 1. };
                let scale = if cmd.mouse_scale.is_finite() && cmd.mouse_scale > 0. { cmd.mouse_scale.min(2.) } else { 1. };
                let mouse = [look.x, look.y];
                look.x += (aim[0] * counts + self.assist.follow[0]) / scale;
                look.y +=
                    (aim[1] * counts * invert + self.assist.follow[1]) * mouse_sign / scale;
                if second && matches!(seat, ControlContext::Infantry | ControlContext::Jedi) && mouse != [look.x, look.y] {
                    self.mouse_before_stick = Some(mouse);
                }
            }
            // Keep the direction holds for gestures, recon and seat changes. A
            // movement key (even an opposing pair) owns the entire foot sample.
            let keys = bfe_sim::client::FORWARD | bfe_sim::client::BACKWARD
                | bfe_sim::client::RIGHT | bfe_sim::client::LEFT;
            if !on_foot || cmd.held & keys == 0 {
                if on_foot {
                    cmd.foot_axes = foot_axes(travel, cutoff);
                }
                for (on, flag) in [
                    (travel[1] < -cutoff, Held::Forward),
                    (travel[1] > cutoff, Held::Backward),
                    (travel[0] > cutoff, Held::Right),
                    (travel[0] < -cutoff, Held::Left),
                ] {
                    if on {
                        cmd.held |= 1 << flag as u8;
                    }
                }
            }
        }
        self.fire_presses = [0; 2];
        for key in PadKey::BINDABLE {
            let down = self.held & key.bit() != 0;
            let count = &mut self.presses[key as usize];
            let tap = *count != 0;
            if !down && !tap {
                continue;
            }
            *count = count.saturating_sub(1);
            let melee = match binding(game, seat, key) {
                Binding::Press(mut a) => {
                    if a == Action::Use {
                        extra.use_held |= second && down;
                    }
                    if a == Action::Jump && down {
                        cmd.held |= 1 << Held::Space as u8;
                    }
                    if a == Action::Crouch && tap {
                        // The game tests the roll first and still takes the crouch
                        // when a light or backward push cannot roll.
                        let [forward, right] = cmd.foot_axes;
                        if second && bfe_sim::movement::soldier::swbf2::stick_allows_roll(forward, right) {
                            extra.roll = true;
                            continue;
                        }
                        let tick = cmd.tick as u32;
                        if !second && self.stance_tap.is_some_and(|t| tick.wrapping_sub(t) <= 15) {
                            a = Action::Prone;
                            self.stance_tap = None;
                        } else {
                            self.stance_tap = Some(tick);
                        }
                    }
                    if tap {
                        cmd.actions |= 1 << a as u8;
                    }
                    match a {
                        Action::Jump => Some(ComboButton::Jump),
                        Action::Reload => Some(ComboButton::Reload),
                        Action::Crouch => Some(ComboButton::Crouch),
                        _ => None,
                    }
                }
                Binding::Fire(side) => {
                    if down {
                        let hold = [Held::Primary, Held::Secondary][side];
                        cmd.held |= 1 << hold as u8;
                    }
                    if side == 1 {
                        extra.offhand_pressed |= second && tap;
                    }
                    (side == 0).then_some(ComboButton::Fire)
                }
                Binding::Flight(action) => {
                    if tap {
                        flight.actions |= 1 << action as u8;
                    }
                    if action == FlightAction::TargetLock && pilot {
                        extra.target_lock |= tap;
                        extra.target_lock_held |= down || tap;
                    }
                    if action == FlightAction::Takeoff && down {
                        cmd.held |= 1 << Held::Space as u8;
                    }
                    None
                }
                // Hold controls also get one tick for a tap released between samples.
                Binding::Brake => {
                    cmd.held |= 1 << Held::Space as u8;
                    None
                }
                Binding::Sprint => {
                    extra.sprint |= travel[1] < -cutoff;
                    Some(ComboButton::Sprint)
                }
                Binding::Block => {
                    extra.block = true;
                    extra.block_pressed |= tap;
                    None
                }
                Binding::Boost => {
                    if pilot {
                        let boost = 1 << FlightHeld::Boost as u8;
                        flight.held |= boost;
                        flight.default_held |= boost;
                    }
                    extra.boost = true;
                    None
                }
                Binding::Lock => {
                    extra.target_lock |= tap;
                    extra.target_lock_held |= down || tap;
                    None
                }
                Binding::Squad => {
                    extra.squad_command |= tap;
                    extra.squad_held |= down;
                    None
                }
                Binding::MapScoreboard => {
                    view.map |= tap;
                    None
                }
                Binding::Perspective => {
                    view.perspective |= tap;
                    None
                }
                Binding::Accept => {
                    extra.accept |= tap;
                    None
                }
                Binding::Decline => {
                    extra.decline |= tap;
                    None
                }
                Binding::Unbound => None,
            };
            if let Some(button) = melee.filter(|_| second) {
                if down {
                    extra.melee_held |= button.bit();
                }
                if tap {
                    extra.melee_pressed |= button.bit();
                }
            }
        }
        if self.handing_off && self.presses == [0; 16] {
            self.clear();
        }
    }
}

/// The turn of the look stick on foot in a local 2005 battle, between two ticks. The stick is read
/// once a tick, so its whole turn at once would show as a step on a faster display. Each frame draws
/// the part that belongs to it instead, and a command takes only what its frame draws, as it does
/// with the mouse: the world's aim, and so every shot, is the crosshair's.
#[derive(Default)]
pub(crate) struct StickTurn {
    /// The look counts of the stick and the aim assist in the newest tick.
    counts: [f64; 2],
    /// The part of them (0 to 1) the commands have taken.
    taken: f64,
}

impl StickTurn {
    /// Gives a frame's commands the turn the frame draws, `alpha` of the way into its newest tick:
    /// what the last frame's commands left, each earlier tick's turn and that part of the newest.
    /// The first command takes all of it, as it takes the mouse. Each look comes with its counts
    /// before the stick was added, if it was. Without a command nothing changes.
    pub(crate) fn take<'a>(&mut self, looks: impl Iterator<Item = (&'a mut ClientLook, Option<[f64; 2]>)>, alpha: f64) {
        let mut turn = [0.; 2];
        let mut first = None;
        for (look, mouse) in looks {
            let left = self.loose(1.);
            turn = [turn[0] + left[0], turn[1] + left[1]];
            let [x, y] = mouse.unwrap_or([look.x, look.y]);
            *self = Self { counts: [look.x - x, look.y - y], taken: 0. };
            (look.x, look.y) = (x, y);
            if first.is_none() {
                first = Some(look);
            }
        }
        if let Some(look) = first {
            let part = self.loose(alpha);
            self.taken = alpha.clamp(0., 1.);
            look.x += turn[0] + part[0];
            look.y += turn[1] + part[1];
        }
    }

    /// The counts a frame `alpha` of the way into the newest tick draws and no command has taken.
    pub(crate) fn loose(&self, alpha: f64) -> [f64; 2] {
        self.counts.map(|count| count * (alpha.clamp(0., 1.) - self.taken).max(0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::BattleInput;
    use ControlContext::{Infantry, Starfighter};
    use GameFamily::{Swbf1, Swbf2};

    #[test]
    fn foot_stick_scales_remaining_travel_and_keeps_shallow_diagonals() {
        assert_eq!(foot_axes([0.05, -0.25], 0.25), [0.; 2]);
        let [forward, right] = foot_axes([0.05, -0.25_f64.next_up()], 0.25);
        assert!(forward > 0. && forward < 1e-12 && right > 0.);
        for (game, seat) in [(Swbf1, Infantry), (Swbf2, Infantry), (Swbf2, ControlContext::Jedi)] {
            let mut input = BattleInput::default();
            input.controller.occupy(game, seat);
            input.controller.tuning.dead_zone = 20;
            input.controller.tuning.movement_threshold = 25;
            let mut sample = |x, y| {
                input.controller.axes = [x, y, 0.35, -0.2];
                let ((cmd, look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
                assert_eq!(flight.pad_axes, [0.; 4]);
                (cmd.foot_axes, look)
            };
            let (rest, aim) = sample(0., -0.39);
            assert_eq!(rest, [0.; 2]);
            for (y, speed) in [(-0.55, 0.25), (-0.70, 0.5), (-1., 1.)] {
                let ([forward, right], look) = sample(0., y);
                assert!((forward - speed).abs() < 1e-6 && right == 0.);
                assert_eq!(look, aim);
            }
            for radius in [0.75, 1.] {
                for i in 0..64 {
                    let side = f64::from(i % 16) / 8. - 1.;
                    let (x, y) = [(side, 1.), (1., -side), (-side, -1.), (-1., side)][i as usize / 16];
                    let scale = radius / jsrt::js_hypot2(x, y);
                    let (x, y) = (x * scale, y * scale);
                    let ([forward, right], look) = sample(x as f32, -y as f32);
                    assert_eq!(look, aim);
                    assert!((forward * x - right * y).abs() < 1e-6 && forward * y + right * x > 0.);
                    let speed = jsrt::js_hypot2(forward, right);
                    assert!(speed <= 1. + 1e-12);
                    assert!(if radius == 1. { speed > 0.99999 } else { speed < 0.75 });
                }
            }
            assert_eq!(sample(0., 0.).0, [0.; 2]);
        }
    }

    #[test]
    fn foot_stick_sprint_keeps_the_requested_travel() {
        for y in [-0.263, -0.5, -0.9] {
            let mut input = BattleInput::default();
            input.controller.occupy(Swbf2, Infantry);
            input.controller.axes[1] = y;
            for (tick, sprint) in [(1, true), (2, false)] {
                input.pad_button(PadKey::Ls, sprint);
                let ((mut cmd, ..), extra) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert_eq!(extra.sprint, sprint);
                let movement = bfe_sim::client::infantry_movement(cmd.held, cmd.foot_axes);
                extra.put(&mut cmd);
                assert_eq!(cmd.held & bfe_sim::client::SPRINT != 0, sprint);
                assert!(cmd.foot_axes[0] > 0. && cmd.foot_axes[0] < 0.9);
                assert_eq!(movement, cmd.foot_axes);
            }
        }
    }

    #[test]
    fn side_dive_and_roll_leave_the_underlying_stick_held() {
        for (game, button) in [(Swbf1, PadKey::South), (Swbf2, PadKey::East)] {
            let mut input = BattleInput::default();
            input.controller.occupy(game, Infantry);
            input.controller.axes[0] = 0.97;
            input.pad_button(button, true);
            let ((cmd, ..), extra) = input.sample_battle(1, 1, true, 1., 1., false);
            assert_eq!(extra.roll, game == Swbf2);
            assert_eq!(cmd.actions & (1 << Action::Jump as u8) != 0, game == Swbf1);
            assert_ne!(cmd.held & (1 << Held::Right as u8), 0);
            let ((next, ..), _) = input.sample_battle(2, 1, true, 1., 1., false);
            assert_eq!(cmd.foot_axes, next.foot_axes);
            assert!(next.foot_axes[1] > 0.9 && next.foot_axes[1] < 1.);
        }
    }

    #[test]
    fn crouch_tap_needs_roll_travel_and_direction_on_foot() {
        use bfe_sim::combat::combo::ComboButton;
        for seat in [Infantry, ControlContext::Jedi] {
            let mut input = BattleInput::default();
            input.controller.occupy(Swbf2, seat);
            // The adjacent pad readings bracketing 90% travel after the default
            // 26.2% movement cutoff. The literal rounds down to the lower f32.
            for (x, y, roll) in [
                (0.9262_f32, 0., false),
                (0.9262_f32.next_up(), 0., true),
                (0., -1., true),
                (0., 1., false),
                (-0.8, 0.6, true),
            ] {
                input.controller.axes = [x, y, 0., 0.];
                input.pad_button(PadKey::East, true);
                input.pad_button(PadKey::East, false);
                let ((cmd, ..), extra) = input.sample_battle(1, 1, true, 1., 1., false);
                assert_eq!(extra.roll, roll, "{seat:?} {x} {y}");
                assert_eq!(cmd.actions & (1 << Action::Crouch as u8) != 0, !roll);
                assert_eq!(extra.melee_pressed & ComboButton::Crouch.bit() != 0, !roll);
            }
        }
    }

    #[test]
    fn movement_threshold_uses_travel_after_the_dead_zone_and_keeps_the_original_default() {
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Infantry);
        let sample = |input: &mut BattleInput, y| {
            input.controller.axes[1] = y;
            input.pad_button(PadKey::Ls, true);
            input.pad_button(PadKey::East, true);
            input.pad_button(PadKey::East, false);
            let ((cmd, ..), extra) = input.sample_battle(1, 1, true, 1., 1., false);
            (cmd.held, extra.sprint, extra.roll, cmd.actions & (1 << Action::Crouch as u8) != 0)
        };
        let forward = 1 << Held::Forward as u8;
        // 18% dead zone plus 10% of the remaining travel. A light push used to allow a roll.
        assert_eq!(sample(&mut input, -0.261), (0, false, false, true));
        assert_eq!(sample(&mut input, -0.263), (forward, true, false, true));
        assert_eq!(sample(&mut input, -0.926), (forward, true, false, true));
        assert_eq!(sample(&mut input, -0.927), (forward, true, true, false));
        input.controller.tuning.dead_zone = 25;
        input.controller.tuning.movement_threshold = 50;
        assert_eq!(sample(&mut input, -0.625), (0, false, false, true));
        assert_eq!(sample(&mut input, -0.626), (forward, true, false, true));
        input.controller.tuning.movement_threshold = 0;
        assert_eq!(sample(&mut input, -0.25), (0, false, false, true));
        assert_eq!(sample(&mut input, -0.251), (forward, true, false, true));
    }

    #[test]
    fn movement_threshold_leaves_aim_driving_turrets_and_flight_alone() {
        for game in [Swbf1, Swbf2] {
            for &seat in contexts(game) {
                let sample = |threshold| {
                    let mut input = BattleInput::default();
                    input.controller.occupy(game, seat);
                    input.controller.rate_turret = seat == ControlContext::Turret;
                    input.controller.tuning.movement_threshold = threshold;
                    input.controller.axes = [0.35, -0.35, 0.4, -0.3];
                    let ((cmd, look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
                    (cmd.held, cmd.foot_axes, (look.x, look.y, flight.pad_axes, input.controller.moving()))
                };
                let (held, axes, aim) = sample(DEFAULT_MOVEMENT_THRESHOLD);
                let (raised, raised_axes, same_aim) = sample(MAX_MOVEMENT_THRESHOLD);
                assert_eq!(same_aim, aim, "{game:?} {seat:?}");
                if matches!(seat, Infantry | ControlContext::Jedi) {
                    assert_ne!(held, 0);
                    assert_ne!(axes, [0.; 2]);
                    assert_eq!(raised_axes, [0.; 2]);
                    assert_eq!(raised, 0);
                } else {
                    assert_eq!(raised, held);
                    assert_eq!((axes, raised_axes), ([0.; 2], [0.; 2]));
                }
            }
        }
    }

    #[test]
    fn quick_taps_reach_level_controls_for_one_command() {
        for (seat, key) in [(DRIVE, PadKey::South), (DRIVE, PadKey::Ls), (FLY, PadKey::Rs),
                            (FOOT, PadKey::Ls), (HERO, PadKey::Lb)] {
            let mut input = BattleInput::default();
            input.controller.occupy(Swbf2, seat);
            input.controller.axes[1] = -1.;
            input.pad_button(key, true);
            input.pad_button(key, false);
            for tick in 1..=2 {
                let ((cmd, _, flight, _), extra) = input.sample_battle(tick, 1, true, 1., 1., false);
                let active = match (seat, key) {
                    (DRIVE, PadKey::South) => cmd.held & (1 << Held::Space as u8) != 0,
                    (DRIVE, _) => extra.boost,
                    (FLY, _) => flight.held & (1 << FlightHeld::Boost as u8) != 0,
                    (FOOT, _) => extra.sprint,
                    _ => extra.block,
                };
                assert_eq!(active, tick == 1, "{seat:?} {key:?}");
            }
        }
    }

    #[test]
    fn tap_survives_one_sample_and_unplug_releases_both_sticks() {
        for game in [Swbf1, Swbf2] {
            let mut input = BattleInput::default();
            input.controller.occupy(game, Infantry);
            input.controller.axes = [0., -1., 0.5, 0.4];
            input.pad_button(PadKey::Rt, true);
            input.pad_button(PadKey::Rt, false);
            let ((cmd, look, ..), _) = input.sample_battle(1, 1, true, 1., 0.5, false);
            assert_eq!(cmd.primary_count, 1);
            assert_ne!(cmd.held & (1 << Held::Forward as u8), 0);
            assert_eq!(cmd.foot_axes, [1., 0.]);
            assert_eq!(cmd.held & (1 << Held::Primary as u8), 0);
            assert!(look.x > 0. && look.y > 0.);
            input.clear();
            let ((cmd, look, flight, _), _) = input.sample_battle(2, 1, true, 1., 0.5, false);
            assert_eq!(cmd.foot_axes, [0.; 2]);
            assert_eq!(
                (cmd.held, look.x, look.y, flight.pad_axes),
                (0, 0., 0., [0.; 4])
            );
        }
    }

    // What the commands have taken and the loose rest are always the drawn turn. A frame that sends a
    // command leaves nothing loose, and the mouse goes with the first command at once.
    #[test]
    fn commands_take_the_stick_turn_their_frame_draws_and_all_of_the_mouse() {
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Infantry);
        input.controller.axes = [0., 0., 0.8, -0.4];
        let mut stick = StickTurn::default();
        // The turn of every tick before the newest (with the mouse), the newest one's, and what was taken.
        let (mut before, mut newest, mut taken) = ([0.; 2], [0.; 2], [0.; 2]);
        let mut tick = 0;
        for (steps, alpha, motion) in [
            (1, 0.25, 0.), (0, 0.75, 0.), (1, 0.5, 7.), (3, 0.125, -4.), (0, 0.5, 0.), (0, 1., 0.), (1, 0., 3.), (1, 1., 0.), (1, 0.75, 0.),
        ] {
            input.motion(motion, 0.);
            before[0] += motion;
            let mut looks = Vec::new();
            for _ in 0..steps {
                tick += 1;
                let ((_, look, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                let mouse = input.controller.mouse_before_stick.unwrap();
                before = [before[0] + newest[0], before[1] + newest[1]];
                newest = [look.x - mouse[0], look.y - mouse[1]];
                assert!(newest[0] > 0. && newest[1] < 0.);
                looks.push((look, Some(mouse)));
            }
            stick.take(looks.iter_mut().map(|(look, mouse)| (look, *mouse)), alpha);
            for (i, (look, _)) in looks.iter().enumerate() {
                assert!(i == 0 || (look.x, look.y) == (0., 0.), "the first command takes the frame's turn");
                taken = [taken[0] + look.x, taken[1] + look.y];
            }
            let loose = stick.loose(alpha);
            assert!(steps == 0 || loose == [0.; 2]);
            let off = |i: usize| (taken[i] + loose[i] - before[i] - newest[i] * alpha).abs();
            assert!(off(0) < 1e-9 && off(1) < 1e-9, "{steps} {alpha}");
        }
        // Letting go of the pad (or opening a menu) ends the turn already begun with the next command.
        input.release_controller();
        let ((_, look, ..), _) = input.sample_battle(tick + 1, 1, true, 1., 1., false);
        let mut looks = [(look, input.controller.mouse_before_stick)];
        assert_eq!(looks[0].1, None);
        stick.take(looks.iter_mut().map(|(look, mouse)| (look, *mouse)), 0.25);
        assert!((looks[0].0.x - newest[0] * 0.25).abs() < 1e-9 && (looks[0].0.y - newest[1] * 0.25).abs() < 1e-9);
        assert_eq!(stick.loose(1.), [0.; 2]);
    }

    #[test]
    fn mouse_fire_keeps_its_own_press_and_never_gets_pad_magnetism() {
        use crate::input::MouseButton;
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf1, Infantry);
        input.pad_button(PadKey::Rt, true);
        assert!(input.controller_primary_only());
        input.mouse(MouseButton::Left, true);
        assert!(!input.controller_primary_only());
        input.release_controller();
        let ((cmd, ..), _) = input.sample_battle(1, 1, true, 1., 1., false);
        assert_eq!(cmd.primary_count, 1);
        assert_ne!(cmd.held & (1 << Held::Primary as u8), 0);
    }

    // Online, a server that allows it gives a pad only a slower turn near a highlighted
    // enemy. The player's own look counts shrink and movement stays independent.
    #[test]
    fn online_slowdown_only_scales_own_look_and_keeps_foot_movement() {
        for game in [Swbf1, Swbf2] {
            let sample = |slowdown: f64| {
                let mut input = BattleInput::default();
                input.controller.occupy(game, Infantry);
                input.controller.axes = [0.4, -1., 0.8, 0.3];
                input.controller.assist = assist::Assist { slowdown, ..Default::default() };
                input.pad_button(PadKey::Rt, true);
                input.sample_battle(1, 1, true, 1., 1., false)
            };
            let ((plain, plain_look, plain_flight, _), _) = sample(0.);
            let ((slowed, slowed_look, slowed_flight, _), _) = sample(0.45);
            assert_ne!(plain.foot_axes, [0.; 2]);
            assert_eq!(plain.foot_axes, slowed.foot_axes);
            assert_eq!(
                (slowed.held, slowed.actions, slowed.primary_count, slowed.secondary_count),
                (plain.held, plain.actions, plain.primary_count, plain.secondary_count)
            );
            assert!(plain_look.x > 0. && (slowed_look.x - plain_look.x * 0.55).abs() < 1e-9);
            assert!((slowed_look.y - plain_look.y * 0.55).abs() < 1e-9);
            for flight in [plain_flight, slowed_flight] {
                assert_eq!((flight.pad_axes, flight.pad_buttons), ([0.; 4], 0));
            }
        }
    }

    // The 2005 console turret page: both stick clicks zoom, the white button and the
    // pad's down are unused, Y leaves and X tracks. The vehicle pages' black button
    // switches position, which a gunner's seat (a turret context) needs as well.
    // A 2004 turret keeps its own layout.
    #[test]
    fn a_2005_turret_zooms_on_either_stick_and_a_gunner_can_switch_position() {
        use ControlContext::Turret;
        for key in [PadKey::Ls, PadKey::Rs] {
            assert!(matches!(binding(Swbf2, Turret, key), Binding::Press(Action::Zoom)));
        }
        assert!(matches!(binding(Swbf2, Turret, PadKey::Rb), Binding::Press(Action::NextPrimary)));
        for key in [PadKey::Lb, PadKey::Down, PadKey::Up] {
            assert!(matches!(binding(Swbf2, Turret, key), Binding::Unbound));
        }
        assert!(matches!(binding(Swbf2, Turret, PadKey::North), Binding::Press(Action::Use)));
        assert!(matches!(binding(Swbf2, Turret, PadKey::West), Binding::Lock));
        assert!(matches!(binding(Swbf1, Turret, PadKey::Ls), Binding::Unbound));
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Turret);
        input.pad_button(PadKey::Ls, true);
        let ((cmd, ..), _) = input.sample_battle(1, 1, true, 1., 1., false);
        assert_ne!(cmd.actions & (1 << Action::Zoom as u8), 0);
    }

    // The top button enters a parked ship or vehicle on foot, once a press, in both games.
    #[test]
    fn the_top_button_is_use_on_foot_once_a_press() {
        for game in [Swbf1, Swbf2] {
            let mut input = BattleInput::default();
            input.controller.occupy(game, Infantry);
            input.pad_button(PadKey::North, true);
            let used = [1, 2].map(|tick| input.sample_battle(tick, 1, true, 1., 1., false).0 .0.actions & (1 << Action::Use as u8) != 0);
            assert_eq!(used, [true, false]);
        }
    }

    // A 2005 turret the battle turns by its class speeds: the look stick asks for a speed (the
    // pad's axes, never past full at any sensitivity) and moves no look, so nothing is banked;
    // let go, it asks for nothing. Elsewhere (rate_turret off) the stick still moves the look.
    #[test]
    fn a_2005_turrets_look_stick_is_a_speed_at_any_sensitivity() {
        use ControlContext::Turret;
        for sensitivity in [100, 220] {
            let mut input = BattleInput::default();
            input.controller.occupy(Swbf2, Turret);
            input.controller.rate_turret = true;
            input.controller.tuning.sensitivity = sensitivity;
            input.controller.axes = [0., 0., 1., 0.];
            for _ in 0..60 {
                let ((_, look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
                assert_eq!((look.x, look.y), (0., 0.));
                assert!(flight.pad_axes[0] > 0.99 && flight.pad_axes[0] <= 1. && flight.pad_axes[1] == 0., "{:?}", flight.pad_axes);
            }
            input.controller.axes = [0.; 4];
            let ((_, look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
            assert_eq!((look.x, look.y, flight.pad_axes), (0., 0., [0.; 4]));
        }
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf2, Turret);
        input.controller.axes = [0., 0., 1., 0.];
        let ((_, look, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
        assert!(look.x > 0. && flight.pad_axes == [0.; 4], "{} {:?}", look.x, flight.pad_axes);
    }

    #[test]
    fn flight_uses_each_games_sticks_and_foot_look_uses_pad_settings() {
        for game in [Swbf1, Swbf2] {
            let mut input = BattleInput::default();
            input.controller.occupy(game, Starfighter);
            input.controller.axes = [0., -1., 1., 0.];
            let ((_, _, flight, _), _) = input.sample_battle(1, 1, true, 1., 1., false);
            assert_eq!(flight.pad_axes, [0., -1., 1., 0.]);
            input.controller.occupy(game, Infantry);
            input.controller.axes = [0.1, 0.1, 0., 1.];
            input.controller.tuning.invert = true;
            input.controller.tuning.acceleration = 0;
            let ((cmd, look, ..), _) = input.sample_battle(2, 1, true, 1., 0.5, true);
            assert_eq!(cmd.held, 0);
            assert_eq!(look.y * cmd.mouse_scale, 24.);
        }
    }

    #[test]
    fn controller_look_is_unchanged_at_0_1_mouse_sensitivity() {
        let mut settings = bfe_interface::Settings::new();
        settings.set("mouseSensitivity", 0.1);
        let low_scale = settings.mouse_scale();
        assert!(low_scale > 0.0 && low_scale < 0.2);

        for game in [Swbf1, Swbf2] {
            let mut at_default = BattleInput::default();
            at_default.controller.occupy(game, Infantry);
            at_default.controller.axes = [0., 0., 1., 0.5];
            at_default.controller.tuning.acceleration = 0;
            let ((cmd_def, look_def, ..), _) = at_default.sample_battle(1, 1, true, 1., 1.0, false);

            let mut at_low = BattleInput::default();
            at_low.controller.occupy(game, Infantry);
            at_low.controller.axes = [0., 0., 1., 0.5];
            at_low.controller.tuning.acceleration = 0;
            let ((cmd_low, look_low, ..), _) = at_low.sample_battle(1, 1, true, 1., low_scale, false);

            assert_eq!(cmd_low.mouse_scale, low_scale);
            assert!((look_low.x * cmd_low.mouse_scale - look_def.x * cmd_def.mouse_scale).abs() < 1e-9);
            assert!((look_low.y * cmd_low.mouse_scale - look_def.y * cmd_def.mouse_scale).abs() < 1e-9);
        }
    }

    fn contexts(game: GameFamily) -> &'static [ControlContext] {
        match game {
            Swbf1 => &[Infantry, ControlContext::Vehicle, Starfighter],
            Swbf2 => &ControlContext::ALL,
        }
    }

    // Each game's table gives a button one action per seat: the first match is the only match.
    #[test]
    fn no_two_actions_share_a_button_in_the_same_seat() {
        for game in [Swbf1, Swbf2] {
            for &seat in contexts(game) {
                for key in PadKey::BINDABLE {
                    let rows = layout(game).iter().filter(|e| e.key == key && e.seats & (1 << seat as u8) != 0).count();
                    assert!(rows <= 1, "{game:?} {seat:?} {key:?} has {rows} actions");
                }
            }
        }
    }

    // Every gameplay action a seat has in that game is on some button by default.
    #[test]
    fn every_gameplay_action_has_a_default_button_in_each_seat() {
        use Binding::*;
        use ControlContext::{Jedi, Turret, Vehicle};
        let common = [Fire(0), Fire(1), Press(Action::Use), MapScoreboard];
        let wanted = |game: GameFamily, seat: ControlContext| -> Vec<Binding> {
            let mut list = common.to_vec();
            let squad = [
                Press(Action::SquadMoveOut),
                Press(Action::SquadHold),
                Press(Action::SquadAtEase),
                Press(Action::SquadFollow),
            ];
            match (game, seat) {
                (Swbf1, Infantry) => list.extend([
                    Press(Action::Jump), Press(Action::Crouch), Press(Action::Reload),
                    Press(Action::NextPrimary), Press(Action::NextSecondary), Press(Action::Zoom),
                ]),
                (Swbf1, Vehicle) => list.extend([Press(Action::NextPrimary), Press(Action::Zoom)]),
                (Swbf1, _) => list.extend([Flight(FlightAction::Takeoff), Press(Action::NextPrimary)]),
                (Swbf2, Infantry) => list.extend([
                    Press(Action::Jump), Press(Action::Crouch), Sprint, Lock, Press(Action::Reload),
                    Press(Action::NextPrimary), Press(Action::NextSecondary), Press(Action::Zoom),
                    Squad, Accept, Decline,
                ]),
                (Swbf2, Jedi) => list.extend([
                    Press(Action::Jump), Press(Action::Crouch), Sprint, Lock, Block,
                    Press(Action::NextSecondary), Accept, Decline,
                ]),
                (Swbf2, Vehicle) => list.extend([
                    Brake, Boost, Lock, Press(Action::NextPrimary), Press(Action::Zoom), Squad,
                ]),
                (Swbf2, Starfighter) => list.extend([
                    Flight(FlightAction::Takeoff), Flight(FlightAction::Trick), Flight(FlightAction::Immelmann),
                    Flight(FlightAction::TargetLock), Boost, Press(Action::NextPrimary), Press(Action::Zoom), Squad, Perspective,
                ]),
                (Swbf2, Turret) => list.extend([Lock, Press(Action::Zoom), Press(Action::NextPrimary)]),
            }
            if game == Swbf1 {
                list.extend(squad);
            }
            list
        };
        for game in [Swbf1, Swbf2] {
            for &seat in contexts(game) {
                let bound: Vec<Binding> = PadKey::BINDABLE.iter().map(|&k| binding(game, seat, k)).collect();
                for action in wanted(game, seat) {
                    assert!(bound.contains(&action), "{game:?} {seat:?} lacks {action:?}");
                }
            }
        }
    }

    #[test]
    fn swbf1_dpad_sends_squad_actions_on_foot_in_vehicles_and_in_starfighters() {
        use ControlContext::{Infantry, Starfighter, Vehicle};
        for seat in [Infantry, Vehicle, Starfighter] {
            let mut input = BattleInput::default();
            input.controller.occupy(Swbf1, seat);
            input.pad_button(PadKey::Right, true);
            input.pad_button(PadKey::Left, true);
            let actions = input.sample_battle(1, 1, true, 1., 1., false).0 .0.actions;
            assert_ne!(actions & (1 << Action::SquadFollow as u8), 0, "{seat:?} D-pad right");
            assert_ne!(actions & (1 << Action::SquadAtEase as u8), 0, "{seat:?} D-pad left");
        }
    }

    // A small push turns slowly (the response curve), a full push at full speed, and holding it
    // over speeds the turn up to the acceleration's top in 0.4 s.
    #[test]
    fn the_look_curve_aims_finely_and_a_held_push_accelerates() {
        let tuning = Tuning::default();
        let half = look_curve([0.5, 0.], tuning);
        assert!((half[0] - 0.25).abs() < 1e-12);
        assert_eq!(look_curve([1., 0.], tuning), [1., 0.]);
        assert_eq!(look_curve([0., 0.], tuning), [0., 0.]);
        let linear = Tuning { curve: 10, ..tuning };
        assert!((look_curve([0.5, 0.], linear)[0] - 0.5).abs() < 1e-12);
        let mut input = BattleInput::default();
        input.controller.occupy(Swbf1, Infantry);
        input.controller.axes = [0., 0., 1., 0.];
        let turn = |input: &mut BattleInput, tick| input.sample_battle(tick, 1, true, 1., 1., false).0 .1.x;
        let first = turn(&mut input, 1);
        let mut last = first;
        for tick in 2..=40 {
            last = turn(&mut input, tick);
        }
        assert!((last / first - 1.4 / (1. + 0.4 / 24.)).abs() < 1e-9, "{first} {last}");
        input.controller.axes = [0., 0., 0.5, 0.];
        let eased = turn(&mut input, 41);
        // Half a push leaves (0.5 - 0.18) / 0.82 of the travel past the dead zone, then squared.
        let past = (0.5_f64 - 0.18) / 0.82;
        assert!((eased - 24. * past * past).abs() < 1e-6, "the ramp starts again below a full push: {eased}");
    }

    #[test]
    fn vibration_levels_scale_step_and_accept_legacy_booleans() {
        assert_eq!(Tuning::default().vibration, VibrationLevel::Medium);
        assert_eq!(VibrationLevel::Off.gain(), 0.0);
        assert!(VibrationLevel::Low.gain() > 0.0 && VibrationLevel::Low.gain() < VibrationLevel::Medium.gain());
        assert!(VibrationLevel::Medium.gain() < VibrationLevel::High.gain());
        assert_eq!(VibrationLevel::High.gain(), 1.0);
        assert_eq!(VibrationLevel::Medium.step(1), VibrationLevel::High);
        assert_eq!(VibrationLevel::High.step(1), VibrationLevel::Off);
        assert_eq!(VibrationLevel::Off.step(-1), VibrationLevel::High);
        let legacy_on: Tuning = serde_json::from_str(r#"{"vibration":true}"#).unwrap();
        let legacy_off: Tuning = serde_json::from_str(r#"{"vibration":false}"#).unwrap();
        let low: Tuning = serde_json::from_str(r#"{"vibration":"low"}"#).unwrap();
        let high: Tuning = serde_json::from_str(r#"{"vibration":"high"}"#).unwrap();
        assert_eq!(legacy_on.vibration, VibrationLevel::Medium);
        assert_eq!(legacy_off.vibration, VibrationLevel::Off);
        assert_eq!(low.vibration, VibrationLevel::Low);
        assert_eq!(high.vibration, VibrationLevel::High);
    }

    #[test]
    fn swbf2_infantry_defaults_align_shoulders_and_west_reload() {
        use ControlContext::{Jedi, Turret, Vehicle};
        for game in [Swbf1, Swbf2] {
            assert_eq!(binding(game, Infantry, PadKey::Rt), Binding::Fire(0));
            assert_eq!(binding(game, Infantry, PadKey::Lt), Binding::Fire(1));
            assert_eq!(binding(game, Infantry, PadKey::Rb), Binding::Press(Action::NextPrimary));
            assert_eq!(binding(game, Infantry, PadKey::Lb), Binding::Press(Action::NextSecondary));
            assert_eq!(binding(game, Infantry, PadKey::West), Binding::Press(Action::Reload));
        }
        assert_eq!(binding(Swbf2, Infantry, PadKey::Down), Binding::Lock);
        assert_eq!(binding(Swbf2, Jedi, PadKey::Lb), Binding::Block);
        assert_eq!(binding(Swbf2, Jedi, PadKey::Rb), Binding::Press(Action::NextSecondary));
        assert_eq!(binding(Swbf2, Jedi, PadKey::West), Binding::Lock);
        assert_eq!(binding(Swbf2, Vehicle, PadKey::Rb), Binding::Press(Action::NextPrimary));
        assert_eq!(binding(Swbf2, Starfighter, PadKey::West), Binding::Flight(FlightAction::TargetLock));
        assert_eq!(binding(Swbf2, Turret, PadKey::West), Binding::Lock);
    }
}
