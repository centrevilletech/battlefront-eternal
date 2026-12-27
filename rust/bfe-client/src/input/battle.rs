//! Select the battle's device bindings before sampling a command.
use bfe_wide::Wide;
use super::{
    Action, ClientCommand, ClientFlightCommand, ClientLook, FlightAction, FlightHeld, Held, Input, InputTrigger,
    KeyCode, MouseButton, ViewActions, KEYS,
};
use bfe_family::GameFamily;
use bfe_interface::{hotkeys::ControlContext, Settings};

pub type BattleCommands = (ClientCommand, ClientLook, ClientFlightCommand, ViewActions);

/// Battlefront II intentions without a corresponding released command field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swbf2Actions {
    pub use_held: bool,
    pub offhand_pressed: bool,
    pub sprint: bool,
    /// The roll button went down since the last sample: one press edge.
    pub roll: bool,
    /// The roll button's level on foot (down now, or tapped since the last sample).
    pub roll_held: bool,
    pub block: bool,
    pub block_pressed: bool,
    pub melee_held: u8,
    pub melee_pressed: u8,
    pub target_lock: bool,
    /// The lock control's level (down now, or tapped since the last sample).
    pub target_lock_held: bool,
    pub boost: bool,
    pub zoom_in: bool,
    pub zoom_out: bool,
    pub accept: bool,
    pub decline: bool,
    pub squad_command: bool,
}

impl Swbf2Actions {
    /// Puts a 2005 soldier's sprint, block and roll into a network command,
    /// whose wire form and prediction read them there. Instant Action's world
    /// takes them beside its command instead.
    pub fn put(&self, command: &mut ClientCommand) {
        // A driver's latched boost travels as the sprint hold (the 2005 game boosts a ground hull on its sprint control).
        for (on, flag) in [(self.sprint || self.boost, Held::Sprint), (self.block, Held::Block)] {
            if on {
                command.held |= 1 << flag as u8;
            }
        }
        if self.roll {
            command.actions |= 1 << Action::Roll as u8;
        }
    }

    /// The rest of what a network command's soldier holds and taps.
    pub fn soldier(&self, hold_to_block: bool) -> crate::input_family::SoldierInput {
        use bfe_sim::combat::combo::ComboButton;
        let held = |button: ComboButton| self.melee_held & button.bit() != 0;
        crate::input_family::SoldierInput {
            block_pressed: self.block_pressed,
            crouch: held(ComboButton::Crouch),
            reload: held(ComboButton::Reload),
            hold_to_block,
            lock_pressed: self.target_lock,
            lock_held: self.target_lock_held,
            roll: self.roll_held,
        }
    }
}

#[derive(Clone, Copy)]
enum Intent {
    Forward,
    Back,
    Right,
    Left,
    TurnRight,
    TurnLeft,
    Primary,
    Secondary,
    Jump,
    Crouch,
    Use,
    Reload,
    NextPrimary,
    PreviousPrimary,
    NextSecondary,
    Zoom,
    View,
    Map,
    Stats,
    Sprint,
    Roll,
    Block,
    GroundLock,
    Boost,
    Takeoff,
    Trick,
    Immelmann,
    PilotLock,
    RollLock,
    Throttle,
    Brake,
    RollRight,
    RollLeft,
    ZoomIn,
    ZoomOut,
    Accept,
    Decline,
    Squad,
    Roster,
    Chat,
    TeamChat,
}

impl Intent {
    fn for_action(action: &str) -> Self {
        match action {
            "axes.forward+" => Self::Forward,
            "axes.forward-" => Self::Back,
            "axes.right+" => Self::Right,
            "axes.right-" => Self::Left,
            "axes.turn+" => Self::TurnRight,
            "axes.turn-" => Self::TurnLeft,
            "holds.firePrimary" | "firePrimary" => Self::Primary,
            "holds.fireSecondary" | "fireSecondary" => Self::Secondary,
            "presses.jump" => Self::Jump,
            "presses.crouch" => Self::Crouch,
            "presses.use" | "use" => Self::Use,
            "presses.reload" => Self::Reload,
            "presses.nextPrimary" | "nextPrimary" => Self::NextPrimary,
            "presses.previousPrimary" | "previousPrimary" => Self::PreviousPrimary,
            "presses.nextSecondary" => Self::NextSecondary,
            "presses.zoom" => Self::Zoom,
            "presses.perspective" | "perspective" => Self::View,
            "presses.map" => Self::Map,
            "presses.stats" => Self::Stats,
            "holds.sprint" => Self::Sprint,
            "presses.roll" => Self::Roll,
            "holds.block" => Self::Block,
            "presses.targetLock" => Self::GroundLock,
            "holds.boost" | "boost" => Self::Boost,
            "takeoff" => Self::Takeoff,
            "trick" => Self::Trick,
            "immelmann" => Self::Immelmann,
            "targetLock" => Self::PilotLock,
            "rollLock" => Self::RollLock,
            "throttle" => Self::Throttle,
            "brake" => Self::Brake,
            "rollRight" => Self::RollRight,
            "rollLeft" => Self::RollLeft,
            "holds.zoomIn" => Self::ZoomIn,
            "holds.zoomOut" => Self::ZoomOut,
            "presses.accept" => Self::Accept,
            "presses.decline" => Self::Decline,
            "presses.squadCommand" => Self::Squad,
            "ui.roster" => Self::Roster,
            "ui.chat" => Self::Chat,
            "ui.teamChat" => Self::TeamChat,
            _ => unreachable!("unmapped control row {action}"),
        }
    }

    fn bit(self) -> Wide {
        Wide::bit(self as u32)
    }
}

const DEVICES: usize = KEYS + 7;
type Bank = [Wide; DEVICES];

fn index(trigger: InputTrigger) -> Option<usize> {
    match trigger {
        InputTrigger::Key(key) if (key as usize) < KEYS => Some(key as usize),
        InputTrigger::Mouse(button @ 0..=4) => Some(KEYS + button as usize),
        InputTrigger::WheelUp => Some(KEYS + 5),
        InputTrigger::WheelDown => Some(KEYS + 6),
        _ => None,
    }
}

fn banks(settings: &Settings) -> Box<[Bank; 5]> {
    Box::new(ControlContext::ALL.map(|context| {
        let mut bank = [Wide::ZERO; DEVICES];
        for (action, codes) in context.bindings(settings) {
            let bit = Intent::for_action(&action).bit();
            for device in codes.iter().filter_map(|code| InputTrigger::from_dom_code(code).and_then(index)) {
                bank[device] = bank[device].or(bit);
            }
        }
        bank
    }))
}

const TAP_HOLD_TICKS: u16 = 18;
const DOUBLE_TAP_TICKS: u16 = 15;
const SPRINT_ARM_LIMIT_TICKS: u16 = 45;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GestureSample {
    short_tap: bool,
    hold_released: bool,
    double_tap: bool,
}

/// Tracks one action's short-tap, hold, and double-tap gestures at 60 Hz,
/// matching the 2005 game's 0.30 s tap/hold threshold and 0.25 s double-tap window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ButtonGesture {
    down: bool,
    short_tap_armed: bool,
    held_past: bool,
    ticks: u16,
}

impl ButtonGesture {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn step(&mut self, down: bool, pressed: bool) -> GestureSample {
        if !self.down && !down && pressed {
            let double_tap = self.short_tap_armed && self.ticks <= DOUBLE_TAP_TICKS;
            self.held_past = false;
            self.short_tap_armed = true;
            self.ticks = 0;
            return GestureSample { short_tap: true, hold_released: false, double_tap };
        }
        if !self.down && down {
            let double_tap = self.short_tap_armed && self.ticks <= DOUBLE_TAP_TICKS;
            self.down = true;
            self.held_past = false;
            self.short_tap_armed = false;
            self.ticks = 0;
            return GestureSample { short_tap: false, hold_released: false, double_tap };
        }
        if self.down && down {
            self.ticks = self.ticks.saturating_add(1);
            if self.ticks > TAP_HOLD_TICKS {
                self.held_past = true;
            }
            return GestureSample::default();
        }
        if self.down && !down {
            let was_held = self.held_past || self.ticks > TAP_HOLD_TICKS;
            self.down = false;
            self.held_past = false;
            self.ticks = 0;
            if !was_held {
                self.short_tap_armed = true;
                return GestureSample { short_tap: true, hold_released: false, double_tap: false };
            }
            self.short_tap_armed = false;
            return GestureSample { short_tap: false, hold_released: true, double_tap: false };
        }
        self.ticks = self.ticks.saturating_add(1);
        if self.ticks > DOUBLE_TAP_TICKS {
            self.short_tap_armed = false;
        }
        GestureSample::default()
    }
}

struct Swbf2Input {
    banks: Box<[Bank; 5]>,
    context: ControlContext,
    down: [bool; DEVICES],
    // A roster release belongs to the overlay that received its press, even after a seat change.
    roster_down: [bool; DEVICES],
    held: Wide,
    edges: Wide,
    impulses: Wide,
    sprint_gesture: ButtonGesture,
    forward_gesture: ButtonGesture,
    sprint_latched: bool,
    sprint_started: bool,
    sprint_arm_ticks: u16,
    sprint_was_out: bool,
}

impl Swbf2Input {
    fn held_keys(&self) -> Wide {
        self.banks[self.context as usize]
            .iter()
            .zip(&self.down)
            .filter(|(_, down)| **down)
            .fold(Wide::ZERO, |bits, (binding, _)| bits.or(*binding))
    }

    fn event(&mut self, device: &mut Input, trigger: InputTrigger, down: bool) {
        let Some(slot) = index(trigger) else { return };
        let bits = self.banks[self.context as usize][slot];
        let fire = if matches!(trigger, InputTrigger::WheelUp | InputTrigger::WheelDown) {
            self.impulses = self.impulses.or(bits);
            self.edges = self.edges.or(bits);
            bits
        } else {
            if self.down[slot] == down {
                return;
            }
            self.down[slot] = down;
            if !down {
                self.held = self.held_keys();
                return;
            }
            let rising = bits.and(self.held.not());
            self.edges = self.edges.or(rising);
            self.held = self.held.or(bits);
            rising
        };
        for (button, intent) in [Intent::Primary, Intent::Secondary].into_iter().enumerate() {
            if !fire.and(intent.bit()).is_zero() {
                device.press_fire(button);
            }
        }
    }

    fn reset_sprint(&mut self) {
        self.sprint_gesture.reset();
        self.forward_gesture.reset();
        self.sprint_latched = false;
        self.sprint_started = false;
        self.sprint_arm_ticks = 0;
        self.sprint_was_out = false;
    }

    fn sync_sprint_state(&mut self, alive: bool, sprinting: bool, exhausted: bool) {
        if !matches!(self.context, ControlContext::Infantry | ControlContext::Jedi) {
            return;
        }
        if !alive || exhausted {
            self.sprint_latched = false;
            self.sprint_started = false;
            self.sprint_arm_ticks = 0;
            return;
        }
        if !self.sprint_latched {
            self.sprint_started = false;
            self.sprint_arm_ticks = 0;
            return;
        }
        if sprinting {
            self.sprint_started = true;
            self.sprint_arm_ticks = 0;
        } else if self.sprint_started {
            self.sprint_latched = false;
            self.sprint_started = false;
            self.sprint_arm_ticks = 0;
        } else {
            self.sprint_arm_ticks = self.sprint_arm_ticks.saturating_add(1);
            if self.sprint_arm_ticks > SPRINT_ARM_LIMIT_TICKS {
                self.sprint_latched = false;
                self.sprint_arm_ticks = 0;
            }
        }
    }

    fn sample(&mut self, commands: &mut BattleCommands) -> Swbf2Actions {
        use Intent::*;
        let edges = std::mem::take(&mut self.edges);
        let holds = self.held.or(std::mem::take(&mut self.impulses));
        let pressed = |intent: Intent| !edges.and(intent.bit()).is_zero();
        let held = |intent: Intent| !holds.and(intent.bit()).is_zero();
        let (command, _, flight, view) = commands;
        for (intent, action) in [
            (Jump, Action::Jump),
            (Crouch, Action::Crouch),
            (Use, Action::Use),
            (Reload, Action::Reload),
            (NextPrimary, Action::NextPrimary),
            (PreviousPrimary, Action::PreviousPrimary),
            (NextSecondary, Action::NextSecondary),
            (Zoom, Action::Zoom),
        ] {
            if pressed(intent) {
                command.actions |= 1 << action as u8;
            }
        }
        for (intent, flag) in [
            (Forward, Held::Forward),
            (Back, Held::Backward),
            (Right, Held::Right),
            (Left, Held::Left),
            (TurnRight, Held::TurnRight),
            (TurnLeft, Held::TurnLeft),
            (Primary, Held::Primary),
            (Secondary, Held::Secondary),
            (Throttle, Held::Forward),
            (Brake, Held::Backward),
            (RollRight, Held::Right),
            (RollLeft, Held::Left),
            (Jump, Held::Space),
            (Takeoff, Held::Space),
        ] {
            if held(intent) {
                command.held |= 1 << flag as u8;
            }
        }
        let pilot = self.context == ControlContext::Starfighter;
        let on_foot = matches!(self.context, ControlContext::Infantry | ControlContext::Jedi);
        let vehicle = self.context == ControlContext::Vehicle;
        let sprint_active = if on_foot || vehicle || pilot {
            let (action_intent, fwd_intent, back_intent) = if pilot {
                (Boost, Throttle, Brake)
            } else if vehicle {
                (Boost, Forward, Back)
            } else {
                (Sprint, Forward, Back)
            };
            let action_down = held(action_intent);
            let fwd_down = held(fwd_intent);
            let back_down = held(back_intent);
            let action_g = self.sprint_gesture.step(action_down, pressed(action_intent));
            let fwd_g = self.forward_gesture.step(fwd_down, pressed(fwd_intent));
            let forward_ok = if pilot { !back_down } else { fwd_down && !back_down };
            let fire_cancels_sprint = self.context == ControlContext::Infantry
                && (pressed(Primary) || held(Primary) || pressed(Secondary) || held(Secondary));
            let cancel = (on_foot && (pressed(Jump) || pressed(Roll) || pressed(Crouch)))
                || fire_cancels_sprint
                || !forward_ok;
            if cancel {
                self.sprint_latched = false;
                self.sprint_started = false;
                self.sprint_arm_ticks = 0;
            } else if action_g.hold_released {
                self.sprint_latched = false;
                self.sprint_started = false;
                self.sprint_arm_ticks = 0;
            } else if action_g.short_tap {
                self.sprint_latched = !self.sprint_latched;
                self.sprint_started = false;
                self.sprint_arm_ticks = 0;
            } else if fwd_g.double_tap {
                self.sprint_latched = true;
                self.sprint_started = false;
                self.sprint_arm_ticks = 0;
            }
            self.sprint_latched || action_down
        } else {
            self.sprint_latched = false;
            self.sprint_started = false;
            self.sprint_arm_ticks = 0;
            false
        };
        let sprint_out = on_foot && sprint_active;
        let boost_out = vehicle && sprint_active;
        let pilot_boost = pilot && sprint_active;
        let sprint_rising = sprint_out && !self.sprint_was_out;
        self.sprint_was_out = sprint_out;
        if pilot {
            for (intent, flag) in [
                (Throttle, FlightHeld::Throttle),
                (Brake, FlightHeld::Brake),
                (RollLeft, FlightHeld::RollLeft),
                (RollRight, FlightHeld::RollRight),
                (RollLock, FlightHeld::RollLock),
            ] {
                if held(intent) {
                    flight.held |= 1 << flag as u8;
                }
            }
            if pilot_boost {
                flight.held |= 1 << FlightHeld::Boost as u8;
            }
            for (intent, flag) in [
                (Takeoff, FlightAction::Takeoff),
                (Trick, FlightAction::Trick),
                (Immelmann, FlightAction::Immelmann),
                (PilotLock, FlightAction::TargetLock),
            ] {
                if pressed(intent) {
                    flight.actions |= 1 << flag as u8;
                }
            }
        }
        flight.default_held = flight.held;
        view.perspective = pressed(View);
        view.map = pressed(Map);
        view.stats = pressed(Stats);
        use bfe_sim::combat::combo::ComboButton;
        let mut melee_held = 0;
        let mut melee_pressed = 0;
        for (intent, button) in [
            (Primary, ComboButton::Fire),
            (Jump, ComboButton::Jump),
            (Crouch, ComboButton::Crouch),
            (Reload, ComboButton::Reload),
        ] {
            if held(intent) { melee_held |= button.bit(); }
            if pressed(intent) { melee_pressed |= button.bit(); }
        }
        if sprint_out {
            melee_held |= ComboButton::Sprint.bit();
        }
        if sprint_rising || pressed(Sprint) {
            melee_pressed |= ComboButton::Sprint.bit();
        }
        Swbf2Actions {
            use_held: held(Use),
            offhand_pressed: pressed(Secondary),
            melee_held,
            melee_pressed,
            sprint: sprint_out,
            block: held(Block), block_pressed: pressed(Block),
            roll: pressed(Roll),
            // The game reads the roll button's down state on every tick a soldier could roll: a level, sent
            // with the held codes every tick, never as an edge.
            roll_held: on_foot && (held(Roll) || pressed(Roll)),
            target_lock: pressed(GroundLock) || pressed(PilotLock),
            // Down now, or tapped since the last sample: in a seat the level alone marks.
            target_lock_held: held(GroundLock) || held(PilotLock) || pressed(GroundLock) || pressed(PilotLock),
            boost: boost_out,
            zoom_in: held(ZoomIn),
            zoom_out: held(ZoomOut),
            accept: pressed(Accept),
            decline: pressed(Decline),
            squad_command: pressed(Squad),
        }
    }
}

/// One local or online battle. The device owns shared motion, fire identities and the sample clock.
#[derive(Default)]
pub struct BattleInput {
    pub device: Input,
    pub controller: super::controller::Controller,
    swbf2: Option<Swbf2Input>,
}

impl BattleInput {
    pub fn set_profile(&mut self, family: GameFamily, settings: &Settings) {
        match family {
            GameFamily::Swbf1 => {
                if self.swbf2.take().is_some() {
                    self.device.clear();
                    self.device.flight_mode = false;
                }
                let empty = Default::default();
                self.device.set_bindings(
                    settings.get_bindings_ref("keyBindings").unwrap_or(&empty),
                    settings.get_bindings_ref("flightBindings").unwrap_or(&empty),
                );
            }
            GameFamily::Swbf2 => {
                let banks = banks(settings);
                if let Some(input) = &mut self.swbf2 {
                    input.banks = banks;
                    input.held = input.held_keys();
                } else {
                    self.device.clear();
                    self.device.flight_mode = false;
                    self.swbf2 = Some(Swbf2Input {
                        banks,
                        context: ControlContext::Infantry,
                        down: [false; DEVICES],
                        roster_down: [false; DEVICES],
                        held: Wide::ZERO,
                        edges: Wide::ZERO,
                        impulses: Wide::ZERO,
                        sprint_gesture: ButtonGesture::default(),
                        forward_gesture: ButtonGesture::default(),
                        sprint_latched: false,
                        sprint_started: false,
                        sprint_arm_ticks: 0,
                        sprint_was_out: false,
                    });
                }
            }
        }
    }

    /// Updates the latched sprint state from the battle's latest soldier sample.
    pub fn sync_swbf2_sprint(&mut self, alive: bool, sprinting: bool, exhausted: bool) {
        if let Some(input) = &mut self.swbf2 {
            input.sync_sprint_state(alive, sprinting, exhausted);
        }
    }

    /// Held devices take on the new role immediately. A seat change never invents a press.
    pub fn set_context(&mut self, context: ControlContext) {
        let Some(input) = &mut self.swbf2 else { return };
        if input.context != context {
            input.context = context;
            input.held = input.held_keys();
            input.edges = Wide::ZERO;
            input.impulses = Wide::ZERO;
            input.reset_sprint();
            self.device.actions = 0;
            self.device.fire = [0; 2];
        }
    }

    /// Overlay shortcuts are delivered to the local window, outside the command stream.
    pub fn overlay_event(&mut self, trigger: InputTrigger, down: bool, can_open: bool) -> Option<&'static str> {
        let input = self.swbf2.as_mut()?;
        let slot = index(trigger)?;
        if !down {
            if !matches!(trigger, InputTrigger::WheelUp | InputTrigger::WheelDown) {
                input.event(&mut self.device, trigger, false);
            }
            return std::mem::take(&mut input.roster_down[slot]).then_some("Tab");
        }
        if !can_open { return None; }
        let bits = input.banks[input.context as usize][slot];
        input.roster_down[slot] = !bits.and(Intent::Roster.bit()).is_zero();
        [(Intent::Roster, "Tab"), (Intent::Chat, "KeyT"), (Intent::TeamChat, "KeyY")]
            .into_iter()
            .find_map(|(intent, key)| (!bits.and(intent.bit()).is_zero()).then_some(key))
    }

    /// The control context a 2005 battle's keys are read in (None in a 2004 battle).
    pub fn context(&self) -> Option<ControlContext> {
        self.swbf2.as_ref().map(|input| input.context)
    }

    pub fn motion(&mut self, x: f64, y: f64) {
        self.device.motion(x, y);
    }

    pub fn pointer_metrics(&self) -> ([f64; 2], f64) {
        self.device.pointer_metrics()
    }

    pub fn key(&mut self, code: KeyCode, down: bool) {
        self.key_with_modifiers(code, down, false);
    }

    pub fn key_with_modifiers(&mut self, code: KeyCode, down: bool, chord: bool) {
        match &mut self.swbf2 {
            Some(input) => input.event(&mut self.device, InputTrigger::Key(code), down),
            None => self.device.key_with_modifiers(code, down, chord),
        }
    }

    pub fn mouse(&mut self, button: MouseButton, down: bool) {
        let Some(input) = &mut self.swbf2 else { return self.device.mouse(button, down) };
        let id = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
            MouseButton::Other(_) => return,
        };
        input.event(&mut self.device, InputTrigger::Mouse(id), down);
    }

    pub fn wheel(&mut self, y: f64) {
        let Some(input) = &mut self.swbf2 else { return self.device.wheel(y) };
        let trigger = if y > 0. {
            InputTrigger::WheelUp
        } else if y < 0. {
            InputTrigger::WheelDown
        } else {
            return;
        };
        input.event(&mut self.device, trigger, true);
    }

    pub fn pad_button(&mut self, key: super::controller::PadKey, down: bool) {
        if let Some(side) = self.controller.button(key, down) { self.device.press_fire(side); }
    }

    pub(crate) fn controller_primary_only(&self) -> bool {
        self.controller.firing_primary() && !self.device.primary_down()
            && self.device.fire[0] == self.controller.fire_presses[0]
            && !self.swbf2.as_ref().is_some_and(|s| !s.held.and(Intent::Primary.bit()).is_zero())
    }

    pub(crate) fn release_controller(&mut self) {
        for (i, action) in [Action::FirePrimary, Action::FireSecondary].into_iter().enumerate() {
            if self.controller.fire_presses[i] > 0 {
                self.device.fire[i] = self.device.fire[i].saturating_sub(self.controller.fire_presses[i]);
                if self.device.fire[i] == 0 { self.device.actions &= !(1 << action as u8); }
            }
        }
        self.controller.clear();
    }

    pub fn clear(&mut self) {
        self.controller.clear();
        self.device.clear();
        if let Some(input) = &mut self.swbf2 {
            input.down.fill(false);
            input.held = Wide::ZERO;
            input.edges = Wide::ZERO;
            input.impulses = Wide::ZERO;
            input.reset_sprint();
        }
    }

    pub fn sample_battle(
        &mut self,
        tick: u32,
        generation: u32,
        active: bool,
        aspect: f64,
        mouse_scale: f64,
        invert: bool,
    ) -> (BattleCommands, Swbf2Actions) {
        if !active && self.swbf2.is_some() {
            self.clear();
        }
        let mut commands = self.device.sample(tick, generation, active, aspect, mouse_scale, invert);
        let mut extra = self.swbf2.as_mut().map(|input| input.sample(&mut commands)).unwrap_or_default();
        if active { self.controller.sample(&mut commands, &mut extra); }
        (commands, extra)
    }
}

#[cfg(test)]
mod sprint_tests {
    use super::*;

    fn swbf2_input(context: ControlContext) -> BattleInput {
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &Settings::new());
        input.set_context(context);
        input
    }

    fn step(input: &mut BattleInput, tick: &mut u32) -> (BattleCommands, Swbf2Actions) {
        *tick += 1;
        input.sample_battle(*tick, 1, true, 1.0, 1.0, false)
    }

    // The level alone marks from a seat, so a tap that came and went between two samples is down for one.
    #[test]
    fn a_lock_tap_between_samples_is_held_for_one_sample_in_every_seat() {
        for context in [ControlContext::Infantry, ControlContext::Vehicle, ControlContext::Turret, ControlContext::Starfighter] {
            let mut input = swbf2_input(context);
            let mut tick = 0;
            let mut sample = |input: &mut BattleInput| {
                let extra = step(input, &mut tick).1;
                (extra.target_lock, extra.target_lock_held)
            };
            assert_eq!(sample(&mut input), (false, false), "{context:?}");
            input.key(KeyCode::KeyQ, true);
            input.key(KeyCode::KeyQ, false);
            assert_eq!(sample(&mut input), (true, true), "{context:?}");
            assert_eq!(sample(&mut input), (false, false), "{context:?}: once");
            input.key(KeyCode::KeyQ, true);
            assert_eq!(sample(&mut input), (true, true), "{context:?}");
            for _ in 0..30 { assert_eq!(sample(&mut input), (false, true), "{context:?}: a hold is one press"); }
            input.key(KeyCode::KeyQ, false);
            assert_eq!(sample(&mut input), (false, false), "{context:?}");
        }
    }

    #[test]
    fn the_stats_key_switches_the_line_once_in_every_seat() {
        for context in ControlContext::ALL {
            let mut input = swbf2_input(context);
            let mut tick = 0;
            input.key(KeyCode::Backquote, true);
            assert!(step(&mut input, &mut tick).0.3.stats, "{context:?}");
            assert!(!step(&mut input, &mut tick).0.3.stats, "{context:?}: a hold is one press");
        }
    }

    #[test]
    fn tapping_either_shift_with_w_or_up_latches_sprint_and_second_tap_stops_it() {
        for context in [ControlContext::Infantry, ControlContext::Jedi] {
            for forward in [KeyCode::KeyW, KeyCode::ArrowUp] {
                for shift in [KeyCode::ShiftLeft, KeyCode::ShiftRight] {
                    let mut input = swbf2_input(context);
                    let mut tick = 0;
                    input.key(forward, true);
                    for _ in 0..4 {
                        assert!(!step(&mut input, &mut tick).1.sprint);
                    }
                    // Short tap (5 ticks <= 18 ticks = 0.30 s) latches sprint on release.
                    input.key(shift, true);
                    for _ in 0..5 {
                        assert!(step(&mut input, &mut tick).1.sprint);
                    }
                    input.key(shift, false);
                    for _ in 0..30 {
                        assert!(
                            step(&mut input, &mut tick).1.sprint,
                            "{context:?} {forward:?} {shift:?}: tap must stay latched"
                        );
                    }
                    // A second short tap toggles latched sprint off.
                    input.key(shift, true);
                    for _ in 0..4 {
                        assert!(step(&mut input, &mut tick).1.sprint);
                    }
                    input.key(shift, false);
                    assert!(!step(&mut input, &mut tick).1.sprint);
                }
            }
        }
    }

    #[test]
    fn holding_shift_past_the_threshold_stops_sprint_when_released() {
        let mut input = swbf2_input(ControlContext::Infantry);
        let mut tick = 0;
        input.key(KeyCode::KeyW, true);
        input.key(KeyCode::ShiftLeft, true);
        for _ in 0..22 {
            assert!(step(&mut input, &mut tick).1.sprint);
        }
        input.key(KeyCode::ShiftLeft, false);
        assert!(!step(&mut input, &mut tick).1.sprint);
    }

    #[test]
    fn double_tapping_w_or_up_latches_sprint_until_forward_is_released() {
        for context in [ControlContext::Infantry, ControlContext::Jedi] {
            for forward in [KeyCode::KeyW, KeyCode::ArrowUp] {
                let mut input = swbf2_input(context);
                let mut tick = 0;
                input.key(forward, true);
                for _ in 0..4 {
                    assert!(!step(&mut input, &mut tick).1.sprint);
                }
                input.key(forward, false);
                for _ in 0..4 {
                    assert!(!step(&mut input, &mut tick).1.sprint);
                }
                input.key(forward, true);
                for _ in 0..25 {
                    assert!(
                        step(&mut input, &mut tick).1.sprint,
                        "{context:?} {forward:?}: double-tap forward must latch sprint"
                    );
                }
                input.key(forward, false);
                assert!(!step(&mut input, &mut tick).1.sprint);
            }
        }
    }

    #[test]
    fn slow_repress_of_forward_does_not_trigger_double_tap_sprint() {
        let mut input = swbf2_input(ControlContext::Infantry);
        let mut tick = 0;
        input.key(KeyCode::KeyW, true);
        for _ in 0..4 {
            assert!(!step(&mut input, &mut tick).1.sprint);
        }
        input.key(KeyCode::KeyW, false);
        for _ in 0..20 {
            assert!(!step(&mut input, &mut tick).1.sprint);
        }
        input.key(KeyCode::KeyW, true);
        assert!(!step(&mut input, &mut tick).1.sprint);
    }

    #[test]
    fn exhaustion_stopping_jump_and_roll_clear_latched_sprint() {
        // Exhaustion clears the latch.
        let mut input = swbf2_input(ControlContext::Infantry);
        let mut tick = 0;
        input.key(KeyCode::KeyW, true);
        input.key(KeyCode::ShiftLeft, true);
        step(&mut input, &mut tick);
        input.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.sync_swbf2_sprint(true, true, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.sync_swbf2_sprint(true, false, true);
        assert!(!step(&mut input, &mut tick).1.sprint);

        // Wall stop (sprinting became false after starting) clears the latch.
        input.key(KeyCode::ShiftLeft, true);
        step(&mut input, &mut tick);
        input.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.sync_swbf2_sprint(true, true, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.sync_swbf2_sprint(true, false, false);
        assert!(!step(&mut input, &mut tick).1.sprint);

        // Jump clears the latch.
        input.key(KeyCode::ShiftLeft, true);
        step(&mut input, &mut tick);
        input.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.key(KeyCode::Space, true);
        assert!(!step(&mut input, &mut tick).1.sprint);
        input.key(KeyCode::Space, false);
        assert!(!step(&mut input, &mut tick).1.sprint);

        // Roll clears the latch.
        input.key(KeyCode::ShiftLeft, true);
        step(&mut input, &mut tick);
        input.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut input, &mut tick).1.sprint);
        input.key(KeyCode::AltLeft, true);
        assert!(!step(&mut input, &mut tick).1.sprint);
    }

    #[test]
    fn vehicle_and_starfighter_boost_support_tap_hold_and_double_tap_forward() {
        // Ground vehicle boost.
        let mut veh = swbf2_input(ControlContext::Vehicle);
        let mut tick = 0;
        veh.key(KeyCode::ArrowUp, true);
        step(&mut veh, &mut tick);
        veh.key(KeyCode::ShiftRight, true);
        step(&mut veh, &mut tick);
        veh.key(KeyCode::ShiftRight, false);
        assert!(step(&mut veh, &mut tick).1.boost);
        veh.key(KeyCode::ArrowUp, false);
        assert!(!step(&mut veh, &mut tick).1.boost);

        // Starfighter boost via double-tap throttle (W) stays latched after releasing W,
        // and clears when Brake (S) is pressed.
        let mut ship = swbf2_input(ControlContext::Starfighter);
        ship.key(KeyCode::KeyW, true);
        for _ in 0..3 {
            step(&mut ship, &mut tick);
        }
        ship.key(KeyCode::KeyW, false);
        for _ in 0..3 {
            step(&mut ship, &mut tick);
        }
        ship.key(KeyCode::KeyW, true);
        let (cmds, _) = step(&mut ship, &mut tick);
        assert_ne!(cmds.2.held & (1 << FlightHeld::Boost as u8), 0);
        ship.key(KeyCode::KeyW, false);
        let (cmds, _) = step(&mut ship, &mut tick);
        assert_ne!(cmds.2.held & (1 << FlightHeld::Boost as u8), 0);
        ship.key(KeyCode::KeyS, true);
        let (cmds, _) = step(&mut ship, &mut tick);
        assert_eq!(cmds.2.held & (1 << FlightHeld::Boost as u8), 0);
    }

    #[test]
    fn firing_cancels_latched_sprint_for_infantry_but_keeps_held_shift_and_jedi_latched_sprint() {
        // Infantry latched sprint (tap Shift) is cancelled by primary fire.
        let mut inf = swbf2_input(ControlContext::Infantry);
        let mut tick = 0;
        inf.key(KeyCode::KeyW, true);
        inf.key(KeyCode::ShiftLeft, true);
        step(&mut inf, &mut tick);
        inf.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut inf, &mut tick).1.sprint, "latched sprint active");
        inf.mouse(MouseButton::Left, true);
        assert!(!step(&mut inf, &mut tick).1.sprint, "primary fire cancels latched infantry sprint");
        inf.mouse(MouseButton::Left, false);
        assert!(!step(&mut inf, &mut tick).1.sprint, "latched sprint stays cleared after release");

        // Secondary fire also cancels latched infantry sprint.
        inf.key(KeyCode::ShiftLeft, true);
        step(&mut inf, &mut tick);
        inf.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut inf, &mut tick).1.sprint);
        inf.mouse(MouseButton::Right, true);
        assert!(!step(&mut inf, &mut tick).1.sprint, "secondary fire cancels latched infantry sprint");
        inf.mouse(MouseButton::Right, false);
        assert!(!step(&mut inf, &mut tick).1.sprint);

        // Held Shift still reports sprint after firing so the soldier can resume sprint on release.
        inf.key(KeyCode::ShiftLeft, true);
        assert!(step(&mut inf, &mut tick).1.sprint);
        inf.mouse(MouseButton::Left, true);
        let _ = step(&mut inf, &mut tick);
        inf.mouse(MouseButton::Left, false);
        assert!(step(&mut inf, &mut tick).1.sprint, "held Shift resumes sprint when fire is released");
        inf.key(KeyCode::ShiftLeft, false);

        // Jedi latched sprint survives primary fire so dash attacks still trigger.
        let mut jedi = swbf2_input(ControlContext::Jedi);
        jedi.key(KeyCode::KeyW, true);
        jedi.key(KeyCode::ShiftLeft, true);
        step(&mut jedi, &mut tick);
        jedi.key(KeyCode::ShiftLeft, false);
        assert!(step(&mut jedi, &mut tick).1.sprint);
        jedi.mouse(MouseButton::Left, true);
        assert!(step(&mut jedi, &mut tick).1.sprint, "Jedi latched sprint stays active for dash attack");
    }
}
