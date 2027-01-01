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
    pub squad_held: bool,
}

/// How many ticks the 2005 squad button is held to send the whole squad off: a second.
const SQUAD_HOLD: u32 = 60;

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
    fn movement_only(&self, slot: usize) -> bool {
        let binding = self.banks[self.context as usize][slot];
        let movement = Intent::Forward.bit().or(Intent::Back.bit()).or(Intent::Right.bit()).or(Intent::Left.bit());
        !binding.is_zero() && binding.and(movement.not()).is_zero()
    }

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
            let direction = matches!(intent, Forward | Back | Right | Left);
            if held(intent) || (direction && pressed(intent)) {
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
            squad_held: held(Squad),
        }
    }
}

fn trigger_name(trigger: InputTrigger) -> &'static str {
    match trigger {
        InputTrigger::Key(code) => super::keycode_to_dom_code(code).unwrap_or("Key?"),
        InputTrigger::Mouse(0) => "Mouse0",
        InputTrigger::Mouse(1) => "Mouse1",
        InputTrigger::Mouse(2) => "Mouse2",
        InputTrigger::Mouse(3) => "Mouse3",
        InputTrigger::Mouse(_) => "Mouse4",
        InputTrigger::WheelUp => "WheelUp",
        InputTrigger::WheelDown => "WheelDown",
        InputTrigger::None => "None",
    }
}

fn slot_text(slot: &[InputTrigger]) -> String {
    if slot.is_empty() {
        return "none".to_string();
    }
    slot.iter().map(|trigger| trigger_name(*trigger)).collect::<Vec<_>>().join(",")
}

fn release_pad(device: &mut Input, pad: &mut super::controller::Controller) {
    for (i, action) in [Action::FirePrimary, Action::FireSecondary].into_iter().enumerate() {
        if pad.fire_presses[i] > 0 {
            device.fire[i] = device.fire[i].saturating_sub(pad.fire_presses[i]);
            if device.fire[i] == 0 { device.actions &= !(1 << action as u8); }
        }
    }
    pad.clear();
}

/// One local or online battle. The device owns shared motion, fire identities and the sample clock.
#[derive(Default)]
pub struct BattleInput {
    pub device: Input,
    pub controller: super::controller::Controller,
    /// Relative motion since the last command, even if pitch was clamped
    /// or two reports cancelled out. Mouse aim gets no pad assistance.
    mouse_aim: bool,
    /// The touch screen's own virtual pad ([`super::touch`]); without touches it has no seat and does nothing.
    pub touch: super::controller::Controller,
    swbf2: Option<Swbf2Input>,
    /// Ticks the squad button has been down.
    squad_ticks: u32,
    // Rising presses per device since the battle began, kept across focus and
    // overlay clears. A bug report prints only the ones bound to movement or
    // fire, so a key the window never delivered reads as no presses beside its
    // binding, whatever the player's layout of keys.
    presses: Vec<(InputTrigger, u32)>,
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
        self.mouse_aim |= x != 0. || y != 0.;
        self.device.motion(x, y);
    }

    pub fn pointer_metrics(&self) -> ([f64; 2], f64) {
        self.device.pointer_metrics()
    }

    pub fn key(&mut self, code: KeyCode, down: bool) {
        self.key_with_modifiers(code, down, false);
    }

    /// A window key event on its way to gameplay. The repeat flag must not gate
    /// held state: a window library can mark a genuine first press as a repeat
    /// when an earlier release never reached it (its own repeat tracking, an
    /// input method keeping a release), which would lose the key until it is
    /// pressed again after a seen release. But a repeat of a key gameplay does
    /// not have down must not act like a press either: the key may have been
    /// held in a menu that took the first press and cleared the input, and its
    /// repeats would fire jump, use or reload in play. So a repeat-flagged
    /// press of a key that is not down restores the hold only, with no action
    /// edge and no fire count; an unflagged press is a full press, and a repeat
    /// of a key that is down is coalesced as before.
    pub fn key_event(&mut self, code: KeyCode, down: bool, repeat: bool, chord: bool) {
        if down && repeat && !self.trigger_is_down(InputTrigger::Key(code)) {
            self.restore_hold(code);
            return;
        }
        self.key_with_modifiers(code, down, chord);
    }

    /// Mark a key physically down again without its press: held movement comes
    /// back, single-press actions and fire do not.
    fn restore_hold(&mut self, code: KeyCode) {
        match &mut self.swbf2 {
            Some(input) => {
                if let Some(slot) = index(InputTrigger::Key(code)) {
                    input.down[slot] = true;
                    input.held = input.held_keys();
                }
            }
            None => {
                if let Some(down) = self.device.keys.0.get_mut(code as usize) {
                    *down = true;
                }
            }
        }
    }

    fn note_press(&mut self, trigger: InputTrigger, was_down: bool) {
        if was_down || trigger == InputTrigger::None {
            return;
        }
        if let Some((_, count)) = self.presses.iter_mut().find(|(held, _)| *held == trigger) {
            *count = count.saturating_add(1);
        } else {
            self.presses.push((trigger, 1));
        }
    }

    fn press_count(&self, trigger: InputTrigger) -> u32 {
        self.presses.iter().find(|(held, _)| *held == trigger).map_or(0, |(_, count)| *count)
    }

    fn trigger_is_down(&self, trigger: InputTrigger) -> bool {
        match &self.swbf2 {
            Some(input) => index(trigger).is_some_and(|slot| input.down[slot]),
            None => match trigger {
                InputTrigger::Key(code) => self.device.down(code),
                InputTrigger::Mouse(id) => self.device.mouse_buttons.get(id as usize).copied().unwrap_or(false),
                InputTrigger::None | InputTrigger::WheelUp | InputTrigger::WheelDown => false,
            },
        }
    }

    pub fn key_with_modifiers(&mut self, code: KeyCode, down: bool, chord: bool) {
        let trigger = InputTrigger::Key(code);
        if down {
            let was = self.trigger_is_down(trigger);
            self.note_press(trigger, was);
        }
        match &mut self.swbf2 {
            Some(input) => input.event(&mut self.device, trigger, down),
            None => self.device.key_with_modifiers(code, down, chord),
        }
    }

    pub fn mouse(&mut self, button: MouseButton, down: bool) {
        let id = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
            MouseButton::Other(_) => return,
        };
        let trigger = InputTrigger::Mouse(id);
        if down {
            let was = self.trigger_is_down(trigger);
            self.note_press(trigger, was);
        }
        let Some(input) = &mut self.swbf2 else { return self.device.mouse(button, down) };
        input.event(&mut self.device, trigger, down);
    }

    /// Movement and fire bindings as they stand, the presses they saw this battle and
    /// the pad's rest position, in one line for a bug report. No typed text is in it:
    /// bindings name devices, and the counts say only that a device was pressed.
    pub fn controls_line(&self) -> String {
        // The movement and fire slots of the seat the player is in, so the counts
        // printed below sit beside the keys actually bound, in any layout of keys.
        let (who, slots): (String, [(&str, Vec<InputTrigger>); 6]) = match &self.swbf2 {
            Some(input) => {
                let bank = &input.banks[input.context as usize];
                let slot = |intents: &[Intent]| {
                    bfe_interface::INPUT_CODES
                        .iter()
                        .filter_map(|code| InputTrigger::from_dom_code(code))
                        .filter(|trigger| index(*trigger).is_some_and(|at| intents.iter().any(|intent| !bank[at].and(intent.bit()).is_zero())))
                        .collect::<Vec<_>>()
                };
                (
                    format!("Battlefront II {:?}", input.context),
                    [
                        ("forward", slot(&[Intent::Forward, Intent::Throttle])),
                        ("back", slot(&[Intent::Back, Intent::Brake])),
                        ("right", slot(&[Intent::Right, Intent::RollRight])),
                        ("left", slot(&[Intent::Left, Intent::RollLeft])),
                        ("primary", slot(&[Intent::Primary])),
                        ("secondary", slot(&[Intent::Secondary])),
                    ],
                )
            }
            None if self.device.flight_mode => {
                let flight = &self.device.flight;
                (
                    "Battlefront flight".to_string(),
                    [
                        ("throttle", flight.throttle.clone()),
                        ("brake", flight.brake.clone()),
                        ("roll right", flight.roll_right.clone()),
                        ("roll left", flight.roll_left.clone()),
                        ("primary", flight.fire_primary.clone()),
                        ("secondary", flight.fire_secondary.clone()),
                    ],
                )
            }
            None => {
                let ground = &self.device.ground;
                (
                    "Battlefront".to_string(),
                    [
                        ("forward", ground.forward_plus.clone()),
                        ("back", ground.forward_minus.clone()),
                        ("right", ground.right_plus.clone()),
                        ("left", ground.right_minus.clone()),
                        ("primary", ground.fire_primary.clone()),
                        ("secondary", ground.fire_secondary.clone()),
                    ],
                )
            }
        };
        let bindings = slots.iter().map(|(name, slot)| format!("{name} {}", slot_text(slot))).collect::<Vec<_>>().join(", ");
        let mut counted: Vec<InputTrigger> = Vec::new();
        for (_, slot) in &slots {
            for trigger in slot {
                if *trigger != InputTrigger::None && !counted.contains(trigger) {
                    counted.push(*trigger);
                }
            }
        }
        let presses = counted.iter().map(|trigger| format!("{} {}", trigger_name(*trigger), self.press_count(*trigger))).collect::<Vec<_>>().join(", ");
        let axes = self.controller.axes;
        format!(
            "{who}: {bindings}; presses {presses}; pad seat {}, axes [{:.2}, {:.2}, {:.2}, {:.2}]",
            if self.controller.seat.is_some() { "yes" } else { "no" },
            axes[0], axes[1], axes[2], axes[3],
        )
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

    pub(super) fn touch_button(&mut self, key: super::controller::PadKey, down: bool) {
        if let Some(side) = self.touch.button(key, down) { self.device.press_fire(side); }
    }

    pub(crate) fn gunner_boost(&self, flight: &mut ClientFlightCommand) {
        let Some(input) = &self.swbf2 else { return };
        let pilot = &input.banks[ControlContext::Starfighter as usize];
        if self.controller.gunner_boost || input.down.iter().zip(pilot).any(|(down, binding)| {
            *down && !binding.and(Intent::Boost.bit()).is_zero()
        }) {
            flight.held |= 1 << FlightHeld::Boost as u8;
        }
    }

    pub(crate) fn controller_assist_allowed(&self) -> bool {
        !self.mouse_aim && self.controller.tuning.assist
    }

    pub(crate) fn controller_primary_only(&self) -> bool {
        !self.mouse_aim && self.controller.firing_primary() && !self.device.primary_down()
            && self.device.fire[0] == self.controller.fire_presses[0]
            && !self.swbf2.as_ref().is_some_and(|s| !s.held.and(Intent::Primary.bit()).is_zero())
    }

    pub(crate) fn release_controller(&mut self) {
        release_pad(&mut self.device, &mut self.controller);
    }

    /// Lets go of everything the touch screen holds, with any tap no command has taken yet.
    pub(crate) fn release_touch(&mut self) {
        release_pad(&mut self.device, &mut self.touch);
    }

    pub fn clear(&mut self) {
        self.mouse_aim = false;
        self.controller.clear();
        self.touch.clear();
        self.device.clear();
        self.squad_ticks = 0;
        if let Some(input) = &mut self.swbf2 {
            input.down.fill(false);
            input.held = Wide::ZERO;
            input.edges = Wide::ZERO;
            input.impulses = Wide::ZERO;
            input.reset_sprint();
        }
    }

    /// Track the physical level only. A menu click or key must never
    /// create a gameplay press, even if the page closes on this event.
    pub(crate) fn deployment_button(&mut self, trigger: InputTrigger, down: bool) {
        let Some(at) = index(trigger) else { return };
        if let Some(input) = &mut self.swbf2 {
            input.down[at] = down && input.movement_only(at);
            input.held = input.held_keys();
        } else {
            let down = down && self.device.ground.movement_only(trigger);
            match trigger {
                InputTrigger::Key(_) => self.device.keys.0[at] = down,
                InputTrigger::Mouse(id) => self.device.mouse_buttons[id as usize] = down,
                _ => {}
            }
        }
    }

    /// A deployment sends a neutral command. Keep only physical movement
    /// holds so releasing a key on the page also cancels its return.
    pub(crate) fn sample_deployment(
        &mut self, tick: u32, generation: u32, aspect: f64, mouse_scale: f64, invert: bool,
    ) -> (BattleCommands, Swbf2Actions) {
        let mut down = [false; DEVICES];
        if let Some(input) = &self.swbf2 {
            for (i, held) in input.down.iter().enumerate() {
                down[i] = *held && input.movement_only(i);
            }
        } else {
            for (slot, _) in self.device.ground.directions() {
                for &trigger in slot {
                    if let Some(i) = index(trigger) {
                        down[i] = self.device.trigger_down(trigger) && self.device.ground.movement_only(trigger);
                    }
                }
            }
        }
        let neutral = self.sample_battle(tick, generation, false, aspect, mouse_scale, invert);
        if let Some(input) = &mut self.swbf2 {
            input.down = down;
            input.held = input.held_keys();
        } else {
            self.device.keys.0.copy_from_slice(&down[..KEYS]);
            self.device.mouse_buttons.copy_from_slice(&down[KEYS..KEYS + 5]);
        }
        neutral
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
        self.mouse_aim = false;
        let mut commands = self.device.sample(tick, generation, active, aspect, mouse_scale, invert);
        let mut extra = self.swbf2.as_mut().map(|input| input.sample(&mut commands)).unwrap_or_default();
        if active {
            self.controller.sample(&mut commands, &mut extra);
            if self.touch.seat.is_some() { self.touch.sample(&mut commands, &mut extra); }
            // Both hosts send this durable press. Only the authority knows whether
            // the soldier in the player's sights already follows this player.
            if extra.squad_command {
                commands.0.actions |= 1 << Action::SquadFollow as u8;
            }
            self.squad_ticks = if extra.squad_held { self.squad_ticks.saturating_add(1) } else { 0 };
            if self.squad_ticks == SQUAD_HOLD {
                commands.0.actions |= 1 << Action::SquadAtEase as u8;
            }
        }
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

    #[test]
    fn pilot_view_switches_once_per_key_or_pad_press() {
        use crate::input::controller::PadKey;
        let mut input = swbf2_input(ControlContext::Starfighter);
        input.controller.occupy(GameFamily::Swbf2, ControlContext::Starfighter);
        let mut tick = 0;
        for key in [Some(KeyCode::KeyV), Some(KeyCode::End), None] {
            let press = |input: &mut BattleInput, down| match key {
                Some(code) => input.key(code, down),
                None => input.pad_button(PadKey::Down, down),
            };
            press(&mut input, true);
            for expected in [true, false] {
                let ((cmd, _, flight, view), _) = step(&mut input, &mut tick);
                assert_eq!(view.perspective, expected, "{key:?}");
                assert_eq!((cmd.actions, flight.actions), (0, 0));
            }
            press(&mut input, false);
        }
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

#[cfg(test)]
mod movement_tests {
    use super::*;

    fn swbf1_input() -> BattleInput {
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf1, &Settings::new());
        input
    }

    fn swbf2_input() -> BattleInput {
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &Settings::new());
        input.set_context(ControlContext::Infantry);
        input
    }

    fn each_game() -> [BattleInput; 2] {
        [swbf1_input(), swbf2_input()]
    }

    fn held_of(input: &mut BattleInput, tick: &mut u32) -> u32 {
        *tick += 1;
        input.sample_battle(*tick, 1, true, 1., 1., false).0 .0.held
    }

    fn bit(flag: Held) -> u32 {
        1 << flag as u8
    }

    const DIRECTIONS: [(KeyCode, Held); 4] = [
        (KeyCode::KeyW, Held::Forward),
        (KeyCode::KeyS, Held::Backward),
        (KeyCode::KeyD, Held::Right),
        (KeyCode::KeyA, Held::Left),
    ];

    #[test]
    fn deployment_keeps_only_directions_still_down() {
        for mut input in each_game() {
            let mut tick = 0;
            input.key(KeyCode::KeyW, true);
            assert_eq!(held_of(&mut input, &mut tick), bit(Held::Forward));
            input.mouse(MouseButton::Left, true);
            input.key(KeyCode::Space, true);
            let ((cmd, ..), _) = input.sample_deployment(2, 1, 1., 1., false);
            assert_eq!((cmd.held, cmd.actions, cmd.primary_count), (0, 0, 0));
            let ((cmd, ..), _) = input.sample_battle(3, 2, true, 1., 1., false);
            assert_eq!((cmd.held, cmd.actions, cmd.primary_count), (bit(Held::Forward), 0, 0));
            input.deployment_button(InputTrigger::Key(KeyCode::KeyW), false);
            input.deployment_button(InputTrigger::Key(KeyCode::KeyA), true);
            input.sample_deployment(4, 2, 1., 1., false);
            assert_eq!(input.sample_battle(5, 3, true, 1., 1., false).0 .0.held, bit(Held::Left));
            input.clear();
            assert_eq!(input.sample_battle(6, 3, true, 1., 1., false).0 .0.held, 0);
        }
    }

    #[test]
    fn a_direction_tapped_between_samples_moves_once() {
        for mut input in each_game() {
            let mut tick = 0;
            for (code, flag) in DIRECTIONS {
                input.key(code, true);
                input.key(code, false);
                assert_eq!(held_of(&mut input, &mut tick), bit(flag));
                assert_eq!(held_of(&mut input, &mut tick), 0);
                input.key(code, true);
                input.key(code, false);
                input.clear();
                assert_eq!(held_of(&mut input, &mut tick), 0);
            }
        }
    }

    #[test]
    fn every_movement_key_moves_alone_and_opposites_both_reach_the_command() {
        for mut input in each_game() {
            let mut tick = 0;
            for (code, flag) in DIRECTIONS {
                input.key(code, true);
                assert_eq!(held_of(&mut input, &mut tick) & bit(flag), bit(flag), "{code:?}");
                input.key(code, false);
                assert_eq!(held_of(&mut input, &mut tick) & bit(flag), 0, "{code:?} released");
            }
            // Opposites are the simulation's to cancel; the command carries both.
            for code in [KeyCode::KeyW, KeyCode::KeyS, KeyCode::KeyA, KeyCode::KeyD] {
                input.key(code, true);
            }
            let held = held_of(&mut input, &mut tick);
            for (_, flag) in DIRECTIONS {
                assert_eq!(held & bit(flag), bit(flag), "{flag:?} with its opposite held");
            }
        }
    }

    #[test]
    fn a_first_press_flagged_as_a_repeat_still_moves_and_repeats_do_not_refire() {
        for mut input in each_game() {
            let mut tick = 0;
            // The only press of A the window ever delivers carries repeat=true, as
            // when an earlier release was missed upstream: the soldier still strafes.
            input.key_event(KeyCode::KeyA, true, true, false);
            assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Left), bit(Held::Left));
            input.key_event(KeyCode::KeyA, true, true, false);
            assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Left), bit(Held::Left));
            input.key_event(KeyCode::KeyA, false, false, false);
            assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Left), 0);
            // Space first seen as a repeat: the hold stands, but no jump is fired;
            // the press may have belonged to something else entirely.
            input.key_event(KeyCode::Space, true, true, false);
            tick += 1;
            let ((first, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_eq!(first.actions & (1 << Action::Jump as u8), 0);
            assert_eq!(first.held & bit(Held::Space), bit(Held::Space));
            for _ in 0..3 {
                input.key_event(KeyCode::Space, true, true, false);
            }
            tick += 1;
            let ((again, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_eq!(again.actions & (1 << Action::Jump as u8), 0, "repeats are not new jumps");
            assert_eq!(again.held & bit(Held::Space), bit(Held::Space));
        }
    }

    #[test]
    fn a_key_held_through_a_menu_restores_its_hold_from_repeats_without_its_action() {
        // The menu takes the first press and the input is cleared as it closes, so
        // gameplay thinks the key is up; its repeats then arrive flagged. Held
        // movement must come back, single-press actions and fire must not.
        for (family, mut input) in [(GameFamily::Swbf1, swbf1_input()), (GameFamily::Swbf2, swbf2_input())] {
            let mut tick = 0;
            for code in [KeyCode::Space, KeyCode::Enter, KeyCode::KeyA] {
                input.key(code, true);
            }
            input.clear();
            let mut actions = 0;
            for _ in 0..3 {
                for code in [KeyCode::Space, KeyCode::Enter, KeyCode::KeyA] {
                    input.key_event(code, true, true, false);
                }
                tick += 1;
                let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                actions |= command.actions;
                assert_eq!(command.held & bit(Held::Left), bit(Held::Left), "{family:?}: strafe hold restored");
                assert_eq!(command.primary_count + command.secondary_count, 0, "{family:?}: no fire from a repeat");
            }
            assert_eq!(actions & (1 << Action::Jump as u8), 0, "{family:?}: held Space from a menu does not jump");
            match family {
                GameFamily::Swbf1 => assert_eq!(actions & (1 << Action::Reload as u8), 0, "held Enter does not reload"),
                GameFamily::Swbf2 => assert_eq!(actions & (1 << Action::Use as u8), 0, "held Enter does not board or leave"),
            }
            // A fresh, unflagged press after the release acts normally again.
            for code in [KeyCode::Space, KeyCode::Enter, KeyCode::KeyA] {
                input.key_event(code, false, false, false);
            }
            input.key_event(KeyCode::Space, true, false, false);
            tick += 1;
            let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_ne!(command.actions & (1 << Action::Jump as u8), 0, "{family:?}: a real press still jumps");
        }
        // Seated in 2005, the same held Enter must not leave the vehicle.
        let mut input = swbf2_input();
        input.set_context(ControlContext::Vehicle);
        let mut tick = 0;
        input.key(KeyCode::Enter, true);
        input.clear();
        input.key_event(KeyCode::Enter, true, true, false);
        tick += 1;
        let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert_eq!(command.actions & (1 << Action::Use as u8), 0, "seated: held Enter from chat does not exit");
        // A key bound to fire restores its hold without a shot.
        let mut input = swbf1_input();
        let mut tick = 0;
        input.key(KeyCode::AltLeft, true);
        input.clear();
        input.key_event(KeyCode::AltLeft, true, true, false);
        tick += 1;
        let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert_eq!(command.held & bit(Held::Secondary), bit(Held::Secondary));
        assert_eq!(command.secondary_count, 0, "no grenade from a repeat-restored hold");
    }

    #[test]
    fn repeated_presses_of_a_held_key_fire_each_single_press_action_once() {
        // What taking repeat presses must never do: retrigger the actions a press
        // fires once. Each key below is held while the window keeps reporting
        // presses (flagged repeats included); its action lands in one command.
        for (family, mut input) in [(GameFamily::Swbf1, swbf1_input()), (GameFamily::Swbf2, swbf2_input())] {
            let mut tick = 0;
            let presses: [(KeyCode, Action); 4] = [
                (KeyCode::Space, Action::Jump),
                (KeyCode::KeyC, Action::Crouch),
                (KeyCode::KeyR, Action::Reload),
                (KeyCode::KeyE, Action::Use),
            ];
            for (code, action) in presses {
                let bit = 1 << action as u8;
                let mut fired = 0;
                for round in 0..4 {
                    input.key_event(code, true, round > 0, false);
                    tick += 1;
                    let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                    if command.actions & bit != 0 {
                        fired += 1;
                    }
                }
                assert_eq!(fired, 1, "{family:?} {code:?}: one hold, one {action:?}");
                input.key_event(code, false, false, false);
                tick += 1;
                let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert_eq!(command.actions & bit, 0, "{family:?} {code:?} released");
            }
            // The weapon-change key of each game (2004 F, 2005 Digit1).
            let cycle = if family == GameFamily::Swbf1 { KeyCode::KeyF } else { KeyCode::Digit1 };
            let bit = 1 << Action::NextPrimary as u8;
            let mut fired = 0;
            for round in 0..4 {
                input.key_event(cycle, true, round > 0, false);
                tick += 1;
                let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                if command.actions & bit != 0 {
                    fired += 1;
                }
            }
            assert_eq!(fired, 1, "{family:?}: one hold, one weapon change");
            input.key_event(cycle, false, false, false);
            // Fire edges count once however often the button is reported down, for
            // the rifle (primary) and the grenade button (secondary) alike.
            for button in [MouseButton::Left, MouseButton::Right] {
                let mut shots = 0;
                for _ in 0..4 {
                    input.mouse(button, true);
                    tick += 1;
                    let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                    shots += if button == MouseButton::Left { command.primary_count } else { command.secondary_count };
                }
                assert_eq!(shots, 1, "{family:?} {button:?}: one hold, one shot edge");
                input.mouse(button, false);
                tick += 1;
                let _ = input.sample_battle(tick, 1, true, 1., 1., false);
            }
        }
        // The 2004 grenade button can also be a held Alt key, whose presses repeat.
        let mut input = swbf1_input();
        let mut tick = 0;
        let mut grenades = 0;
        for round in 0..4 {
            input.key_event(KeyCode::AltLeft, true, round > 0, false);
            tick += 1;
            let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            grenades += command.secondary_count;
            assert_eq!(command.held & bit(Held::Secondary), bit(Held::Secondary), "held throughout");
        }
        assert_eq!(grenades, 1, "one hold of Alt, one grenade edge");
    }

    #[test]
    fn focus_loss_clears_held_keys_and_the_replayed_presses_move_again() {
        for mut input in each_game() {
            let mut tick = 0;
            input.key(KeyCode::KeyW, true);
            input.key(KeyCode::KeyA, true);
            assert_ne!(held_of(&mut input, &mut tick) & (bit(Held::Forward) | bit(Held::Left)), 0);
            // Losing the window's focus clears what was down...
            input.clear();
            assert_eq!(held_of(&mut input, &mut tick), 0);
            // ...and the presses the window replays for keys still held on return
            // (synthetic on some backends; they enter by the same door) move again.
            input.key(KeyCode::KeyW, true);
            input.key(KeyCode::KeyA, true);
            let held = held_of(&mut input, &mut tick);
            assert_eq!(held & bit(Held::Forward), bit(Held::Forward));
            assert_eq!(held & bit(Held::Left), bit(Held::Left));
        }
    }

    #[test]
    fn a_pad_stick_never_cancels_keyboard_movement() {
        for (family, mut input) in [(GameFamily::Swbf1, swbf1_input()), (GameFamily::Swbf2, swbf2_input())] {
            let mut tick = 0;
            input.controller.occupy(family, ControlContext::Infantry);
            // The movement stick jammed to the opposite corner, as an idle or
            // virtual controller could rest: the keys still have full control.
            input.controller.axes = [-1., 1., 0., 0.];
            input.key(KeyCode::KeyW, true);
            input.key(KeyCode::KeyD, true);
            let ((command, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
            assert_eq!(command.held, bit(Held::Forward) | bit(Held::Right), "{family:?}");
            assert_eq!(command.foot_axes, [0.; 2]);
            input.key(KeyCode::KeyW, false);
            input.key(KeyCode::KeyD, false);
            input.controller.axes = [0.; 4];
            assert_eq!(held_of(&mut input, &mut tick), 0, "{family:?}: nothing is left held");
        }
    }

    #[test]
    fn saved_movement_bindings_fall_back_only_where_no_readable_key_is_left() {
        let mut input = swbf1_input();
        let mut tick = 0;
        let saved: std::collections::BTreeMap<String, Vec<String>> = [
            // A device this client cannot read alone in the slot: the defaults return.
            ("axes.forward-", vec!["JoyDown".to_string()]),
            // A readable key beside an unreadable one: only the readable one is kept.
            ("axes.right+", vec!["JoyRight".to_string(), "ArrowRight".to_string()]),
            // An explicit clear stands.
            ("axes.right-", Vec::new()),
        ]
        .into_iter()
        .map(|(action, codes)| (action.to_string(), codes))
        .collect();
        input.device.set_bindings(&saved, &Default::default());
        input.key(KeyCode::KeyS, true);
        assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Backward), bit(Held::Backward), "defaults return");
        input.key(KeyCode::KeyS, false);
        input.key(KeyCode::KeyD, true);
        assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Right), 0, "KeyD is not in the kept slot");
        input.key(KeyCode::KeyD, false);
        input.key(KeyCode::ArrowRight, true);
        assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Right), bit(Held::Right), "the readable key kept");
        input.key(KeyCode::ArrowRight, false);
        input.key(KeyCode::KeyA, true);
        assert_eq!(held_of(&mut input, &mut tick) & bit(Held::Left), 0, "a cleared slot stays clear");
    }

    #[test]
    fn a_trigger_held_across_a_seat_change_keeps_its_hold_but_needs_a_new_press_to_fire() {
        let mut input = swbf2_input();
        let mut tick = 0;
        input.mouse(MouseButton::Left, true);
        tick += 1;
        let ((first, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert_eq!(first.primary_count, 1);
        assert_eq!(first.held & bit(Held::Primary), bit(Held::Primary));
        // Boarding while the button stays down: the hold carries into the seat, but
        // the seat change invents no press, so nothing fires until a fresh press.
        input.set_context(ControlContext::Vehicle);
        tick += 1;
        let ((seated, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert_eq!(seated.held & bit(Held::Primary), bit(Held::Primary));
        assert_eq!(seated.primary_count, 0);
        input.mouse(MouseButton::Left, false);
        input.mouse(MouseButton::Left, true);
        tick += 1;
        let ((again, ..), _) = input.sample_battle(tick, 1, true, 1., 1., false);
        assert_eq!(again.primary_count, 1);
    }

    #[test]
    fn the_controls_line_names_bindings_and_counts_presses() {
        for mut input in each_game() {
            input.key(KeyCode::KeyA, true);
            input.key(KeyCode::KeyA, true);
            input.key(KeyCode::KeyA, false);
            input.key(KeyCode::KeyA, true);
            input.mouse(MouseButton::Left, true);
            let line = input.controls_line();
            assert!(line.contains("forward KeyW,ArrowUp"), "{line}");
            assert!(line.contains("left KeyA,ArrowLeft"), "{line}");
            assert!(line.contains("KeyA 2"), "{line}");
            assert!(line.contains("KeyW 0"), "{line}");
            assert!(line.contains("Mouse0 1"), "{line}");
        }
        // Counts follow the keys actually bound, not a fixed WASD list.
        let mut input = swbf1_input();
        let saved: std::collections::BTreeMap<String, Vec<String>> = [
            ("axes.forward+", vec!["KeyE".to_string()]),
            ("axes.forward-", vec!["KeyD".to_string()]),
            ("axes.right+", vec!["KeyF".to_string()]),
            ("axes.right-", vec!["KeyS".to_string()]),
        ]
        .into_iter()
        .map(|(action, codes)| (action.to_string(), codes))
        .collect();
        input.device.set_bindings(&saved, &Default::default());
        input.key(KeyCode::KeyE, true);
        let line = input.controls_line();
        assert!(line.contains("forward KeyE"), "{line}");
        assert!(line.contains("KeyE 1"), "{line}");
        assert!(line.contains("KeyF 0"), "{line}");
        // In a 2004 starfighter the line names the flight bindings, not the ground ones.
        let mut input = swbf1_input();
        input.device.flight_mode = true;
        let line = input.controls_line();
        assert!(line.contains("Battlefront flight"), "{line}");
        assert!(line.contains("throttle"), "{line}");
    }
}
