//! One controller owns the local seat. gilrs reads evdev, Windows.Gaming.Input or IOKit
//! and names buttons by position. Windows can also read PlayStation reports and XInput.
//! macOS also reads extended gamepads through Game Controller.
#[cfg(any(target_os = "macos", test))]
mod apple;
mod activity;
pub(super) use activity::OtherInput;
mod browser;
pub(crate) use crate::rumble;
mod settings;
mod sony;
#[cfg(windows)]
mod sony_hid;
#[cfg(any(windows, test))]
mod sony_scan;
mod standard;
#[cfg(any(windows, test))]
mod xinput;
use super::{AppState, StandaloneWindowApp};
pub(super) use browser::Purpose;
use bfe_battle_ui::scoreboard::ScoreboardPad;
use gilrs::{Button, EventType, GamepadId, Gilrs};
use std::{path::Path, time::Instant};
use winit::{
    application::ApplicationHandler,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Face {
    Xbox,
    PlayStation,
    Nintendo,
    Generic,
}

impl Face {
    /// The button names printed on the pad: its USB maker first, then its name.
    fn of(vendor: Option<u16>, name: &str) -> Self {
        match vendor {
            // Valve: the Steam Deck's controls and Steam Input's virtual pads use Xbox names.
            Some(0x045e | 0x28de) => Self::Xbox,
            Some(0x054c) => Self::PlayStation,
            Some(0x057e) => Self::Nintendo,
            _ => {
                let name = name.to_lowercase();
                // "Vader 5 Pro Controller" also contains the name of Nintendo's pad.
                let flydigi_pc = (vendor == Some(0x37d7) || name.contains("flydigi"))
                    && !name.contains("switch") && !name.contains("nintendo");
                if flydigi_pc || ["xbox", "x-box", "steam"].iter().any(|n| name.contains(n)) {
                    Self::Xbox
                } else if ["dualsense", "dualshock", "playstation", "ps4", "ps5"].iter().any(|n| name.contains(n)) {
                    Self::PlayStation
                } else if ["nintendo", "switch", "pro controller", "joy-con", "joycon"]
                    .iter()
                    .any(|n| name.contains(n))
                {
                    Self::Nintendo
                } else {
                    Self::Generic
                }
            }
        }
    }

    fn names(self) -> [&'static str; 4] {
        match self {
            Self::Xbox => ["A", "B", "X", "Y"],
            Self::PlayStation => ["×", "○", "□", "△"],
            Self::Nintendo => ["B", "A", "Y", "X"],
            Self::Generic => ["South", "East", "West", "North"],
        }
    }
}

use crate::input::controller::PadKey as Key;

/// What a pad's button means to the menus. A trait: the key is bfe-client-core's.
pub(super) trait PadKeys: Sized {
    fn button(b: Button) -> Option<Self>;
    fn menu(self) -> Option<&'static str>;
    fn vote_key(self) -> &'static str;
    fn list_step(self) -> Option<i32>;
}

impl PadKeys for Key {
    fn button(b: Button) -> Option<Self> {
        Some(match b {
            Button::South => Self::South,
            Button::East => Self::East,
            Button::West => Self::West,
            Button::North => Self::North,
            Button::Select => Self::Back,
            Button::Start => Self::Start,
            Button::LeftTrigger => Self::Lb,
            Button::RightTrigger => Self::Rb,
            Button::LeftTrigger2 => Self::Lt,
            Button::RightTrigger2 => Self::Rt,
            Button::LeftThumb => Self::Ls,
            Button::RightThumb => Self::Rs,
            Button::DPadUp => Self::Up,
            Button::DPadDown => Self::Down,
            Button::DPadLeft => Self::Left,
            Button::DPadRight => Self::Right,
            _ => return None,
        })
    }

    fn menu(self) -> Option<&'static str> {
        Some(match self {
            Self::South | Self::Start => "Enter",
            Self::East | Self::Back => "Escape",
            Self::West => " ",
            Self::North | Self::Lb | Self::Rb => "Tab",
            Self::Up => "ArrowUp",
            Self::Down => "ArrowDown",
            Self::Left => "ArrowLeft",
            Self::Right => "ArrowRight",
            _ => return None,
        })
    }

    // Start and South both mean Enter in a menu. Only the confirm button is a
    // vote. West, which neither game's results use, turns between the ballot and
    // the results. Every other button belongs to the results when they show.
    fn vote_key(self) -> &'static str {
        match self {
            Self::South => "PadConfirm",
            Self::Start => "PadStart",
            Self::West => "KeyV",
            Self::East | Self::Back => "Escape",
            Self::Up => "ArrowUp",
            Self::Down => "ArrowDown",
            Self::Left => "ArrowLeft",
            Self::Right => "ArrowRight",
            _ => "PadOther",
        }
    }

    fn list_step(self) -> Option<i32> {
        match self {
            Self::Up | Self::Left | Self::Lb => Some(-1),
            Self::Down | Self::Right | Self::Rb => Some(1),
            _ => None,
        }
    }
}

/// Whether Steam (or the player) asked games to leave a device alone, by the variables
/// SDL games honour: `SDL_GAMECONTROLLER_IGNORE_DEVICES` lists devices to skip and
/// `SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT` the only ones to use, as `0xVVVV/0xPPPP`.
/// Steam Input sets them so a game sees its virtual pad and not the hardware twice.
fn ignored(ignore: Option<&str>, except: Option<&str>, vendor: u16, product: u16) -> bool {
    let listed = |list: &str| {
        list.split(',').any(|entry| {
            let mut ids = entry.trim().split('/').map(|id| u16::from_str_radix(id.trim().trim_start_matches("0x"), 16));
            matches!((ids.next(), ids.next()), (Some(Ok(v)), Some(Ok(p))) if v == vendor && p == product)
        })
    };
    ignore.is_some_and(listed) || except.is_some_and(|list| !list.trim().is_empty() && !listed(list))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Button(Key, bool),
    Stick(usize, f32),
    Attached,
    Detached,
}

impl From<sony::Change> for Input {
    fn from(change: sony::Change) -> Self {
        match change {
            sony::Change::Button(key, down) => Self::Button(key, down),
            sony::Change::Stick(i, v) => Self::Stick(i, v),
        }
    }
}

/// One seat, one pad: whichever pad holds it, every other pad's events are ignored, so a pad
/// presented twice (the PlayStation pad itself and a wrapper's or Steam's Xbox-style copy of
/// it) never acts twice. The first standard device is provisional until used:
/// a silent interface must not lock a working controller out of the seat.
struct Devices {
    gilrs: Option<Gilrs>,
    seat: Option<GamepadId>,
    claimed: bool,
    #[cfg(windows)]
    xinput: Option<xinput::Windows>,
    #[cfg(target_os = "macos")]
    apple: apple::Pads<apple::Handle>,
    #[cfg(target_os = "macos")]
    trace: apple::Trace,
    /// Direct PlayStation reports (Windows) or Game Controller (macOS) own the seat.
    report_seat: bool,
    /// The player's choice: PlayStation pads read Direct (Windows only).
    direct: bool,
    #[cfg(windows)]
    reports: Option<sony_hid::Hid>,
    /// PlayStation pads handed back to the standard path this session (maker, product, and
    /// whether to try Direct again after the pad is unplugged).
    #[cfg(windows)]
    handed_back: Vec<(u16, u16, bool)>,
    face: Face,
    /// The seated pad's own name, for the Options pages.
    name: String,
    /// The standard path's guards for the seated pad.
    calibration: standard::Calibration,
    /// Inputs owed to the seat before the next event, including device switches.
    pending: std::collections::VecDeque<Input>,
    ff: Option<rumble::GilrsEffects>,
    ignore: Option<String>,
    except: Option<String>,
}

impl Devices {
    fn open(direct: bool) -> Result<Self, String> {
        let ignore = std::env::var("SDL_GAMECONTROLLER_IGNORE_DEVICES").ok();
        let except = std::env::var("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT").ok();
        #[cfg(windows)]
        let xinput = xinput::Windows::open(ignore.clone(), except.clone());
        // gilrs's own trigger press points; the seat takes triggers from their values
        // (`standard::Calibration`), measured from where each rests.
        let gilrs = match gilrs::GilrsBuilder::new().set_axis_to_btn(0.5, 0.25).build() {
            Ok(gilrs) => Some(gilrs),
            #[cfg(windows)]
            Err(error) if xinput.is_some() => {
                eprintln!("Windows.Gaming.Input unavailable ({error}), listening for XInput");
                None
            }
            #[cfg(target_os = "macos")]
            Err(_) => {
                eprintln!("Controller IOKit unavailable, listening for GameController");
                None
            }
            #[cfg(not(target_os = "macos"))]
            Err(error) => return Err(error.to_string()),
        };
        let mut devices = Self {
            gilrs,
            seat: None,
            claimed: false,
            #[cfg(windows)]
            xinput,
            #[cfg(target_os = "macos")]
            apple: apple::Pads::new(),
            #[cfg(target_os = "macos")]
            trace: apple::Trace::default(),
            report_seat: false,
            direct,
            #[cfg(windows)]
            reports: if direct { sony_hid::Hid::open(ignore.clone(), except.clone()) } else { None },
            #[cfg(windows)]
            handed_back: Vec::new(),
            face: Face::Generic,
            name: String::new(),
            calibration: Default::default(),
            pending: Default::default(),
            ff: None,
            ignore,
            except,
        };
        devices.attach_any();
        Ok(devices)
    }

    /// How the seated pad is read, for the Options pages.
    fn path(&self) -> Option<&'static str> {
        #[cfg(target_os = "macos")]
        if self.seated() {
            return Some(if self.report_seat { "GAME CONTROLLER" } else { "IOKIT" });
        }
        if self.on_xinput() {
            return Some("XINPUT");
        }
        if !cfg!(windows) || self.face != Face::PlayStation || !self.seated() {
            return None;
        }
        Some(if self.report_seat { "DIRECT" } else { "STANDARD" })
    }

    /// The player's PlayStation controller choice (Windows): switching lets go of what the
    /// pad held and seats it again through the chosen path.
    #[cfg(windows)]
    fn set_direct(&mut self, on: bool) {
        if on == self.direct {
            return;
        }
        self.direct = on;
        if on {
            self.reports = sony_hid::Hid::open(self.ignore.clone(), self.except.clone());
            self.handed_back.clear();
            let seated = self.seat.zip(self.gilrs.as_ref()).map(|(id, pads)| pads.gamepad(id))
                .map(|g| (g.vendor_id(), g.product_id()));
            if let Some((Some(vendor), Some(product))) = seated {
                if sony::model(vendor, product).is_some() && self.reports.is_some() {
                    self.seat = None;
                    self.claimed = false;
                    self.clear_ff();
                    self.pending.push_back(Input::Detached);
                }
            }
        } else {
            let released = self.reports.take().map(|mut r| r.close()).unwrap_or_default();
            self.pending.extend(released.into_iter().map(Input::from));
            if self.report_seat {
                self.report_seat = false;
                self.pending.push_back(Input::Detached);
                self.attach_any();
                if self.seat.is_some() {
                    self.pending.push_back(Input::Attached);
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn set_direct(&mut self, on: bool) {
        if on != self.direct {
            self.direct = on;
        }
    }

    /// A game controller the player can use: connected, not set aside for Steam Input, and
    /// either in the controller database or with a bottom face button (not a touchpad).
    /// On Windows a PlayStation pad is read from its own reports instead (`sony`).
    fn usable(&self, id: GamepadId) -> bool {
        let Some(gilrs) = &self.gilrs else { return false };
        let pad = gilrs.gamepad(id);
        let (vendor, product) = (pad.vendor_id().unwrap_or(0), pad.product_id().unwrap_or(0));
        pad.is_connected()
            && !self.report_seat
            && !self.read_from_reports(vendor, product)
            && !ignored(self.ignore.as_deref(), self.except.as_deref(), vendor, product)
            && (pad.mapping_source() == gilrs::MappingSource::SdlMappings || pad.button_code(Button::South).is_some())
    }

    /// A PlayStation pad the report reader owns (Windows, Direct, not handed back): the
    /// standard path leaves it alone, so its input never arrives twice.
    #[cfg(windows)]
    fn read_from_reports(&self, vendor: u16, product: u16) -> bool {
        self.reports.is_some()
            && sony::model(vendor, product).is_some()
            && !self.handed_back.iter().any(|&(v, p, _)| (v, p) == (vendor, product))
    }

    #[cfg(not(windows))]
    fn read_from_reports(&self, _vendor: u16, _product: u16) -> bool {
        false
    }

    /// The pad goes back to the standard path, with one log line.
    #[cfg(windows)]
    fn hand_back(&mut self, vendor: u16, product: u16, why: &str, retry_after_unplug: bool) {
        eprintln!("PlayStation controller {vendor:04x}:{product:04x} {why}: reading it through the standard controller path");
        self.handed_back.push((vendor, product, retry_after_unplug));
    }

    /// The report reader gave up the seat: another pad (or the same pad through the standard
    /// path) may take it.
    #[cfg(windows)]
    fn leave_report_seat(&mut self) -> Option<Input> {
        self.report_seat = false;
        self.attach_any();
        if self.seat.is_some() {
            self.pending.push_back(Input::Attached);
        }
        Some(Input::Detached)
    }

    /// The PlayStation pad's reports, while no other pad holds the seat (Windows).
    #[cfg(windows)]
    fn next_report(&mut self) -> Option<Input> {
        let free = self.seat.is_none() && !self.on_xinput();
        match self.reports.as_mut()?.next(free, &self.handed_back)? {
            sony_hid::Event::Unavailable => {
                self.reports = None;
                if free {
                    self.attach_any();
                    return self.seat.is_some().then_some(Input::Attached);
                }
                None
            }
            sony_hid::Event::Attached(name) => {
                self.clear_ff();
                eprintln!("Game controller connected: {name} (read directly)");
                self.face = Face::PlayStation;
                self.name = name;
                self.calibration = Default::default();
                self.report_seat = true;
                Some(Input::Attached)
            }
            sony_hid::Event::Change(change) => Some(change.into()),
            sony_hid::Event::Lost(vendor, product) => {
                // Unplugged, or lost while still plugged in (the standard path still sees it).
                let present = self.gilrs.iter().flat_map(Gilrs::gamepads).any(|(_, g)| {
                    g.is_connected() && g.vendor_id() == Some(vendor) && g.product_id() == Some(product)
                });
                if present {
                    self.hand_back(vendor, product, "stopped answering", true);
                }
                self.leave_report_seat()
            }
            sony_hid::Event::Failed(vendor, product, why) => {
                self.hand_back(vendor, product, &why, false);
                if self.report_seat {
                    self.leave_report_seat()
                } else {
                    self.attach_any();
                    self.seat.is_some().then_some(Input::Attached)
                }
            }
        }
    }

    /// A pad left: one handed back after it stopped answering gets Direct again next time.
    #[cfg(windows)]
    fn forget_lost(&mut self, id: GamepadId) {
        let Some(gilrs) = &self.gilrs else { return };
        let pad = gilrs.gamepad(id);
        let ids = (pad.vendor_id().unwrap_or(0), pad.product_id().unwrap_or(0));
        self.handed_back.retain(|&(v, p, retry)| !(retry && (v, p) == ids));
    }

    #[cfg(not(windows))]
    fn forget_lost(&mut self, _id: GamepadId) {}

    #[cfg(not(windows))]
    fn next_report(&mut self) -> Option<Input> {
        None
    }

    fn seated(&self) -> bool {
        self.seat.is_some() || self.report_seat || self.on_xinput()
    }

    #[cfg(windows)]
    fn on_xinput(&self) -> bool {
        self.xinput.as_ref().is_some_and(xinput::Windows::active)
    }

    #[cfg(not(windows))]
    fn on_xinput(&self) -> bool {
        false
    }

    #[cfg(windows)]
    fn poll_xinput(&mut self, now: Instant, focused: bool) {
        let Some(pads) = &mut self.xinput else { return };
        let was_active = pads.active();
        let available = focused && !self.claimed && !self.report_seat;
        if let Some(name) = pads.poll(available, self.seat.is_some(), now, &mut self.pending) {
            self.seat = None;
            self.clear_ff();
            self.face = Face::Xbox;
            self.name = name.into();
            eprintln!("Game controller connected: {name} (XInput)");
        } else if was_active && !pads.active() {
            self.attach_any();
            if self.seat.is_some() {
                self.pending.push_back(Input::Attached);
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn poll_apple(&mut self, focused: bool, gameplay: bool) {
        // Game Controller has no USB IDs. Leave filtered devices to gilrs,
        // which can apply Steam Input's exact allow and ignore lists.
        let filtered = [self.ignore.as_deref(), self.except.as_deref()]
            .into_iter().flatten().any(|list| !list.trim().is_empty());
        let pads = if filtered { Vec::new() } else { self.apple.samples() };
        self.trace.context(focused, gameplay, filtered, pads.len());
        if filtered {
            return;
        }
        let selected = self.apple.update(pads, focused && !self.claimed,
            self.seat.is_some(), &mut self.pending);
        if let Some(face) = selected {
            self.seat = None;
            self.report_seat = true;
            self.face = face;
            self.name.clear();
            self.clear_ff();
            eprintln!("Controller GameController selected {face:?}");
        } else if self.report_seat && !self.apple.active() {
            self.report_seat = false;
            eprintln!("Controller GameController disconnected");
            self.attach_any();
            if self.seat.is_some() {
                self.pending.push_back(Input::Attached);
            }
        }
    }

    fn clear_ff(&mut self) {
        if let Some(mut fx) = self.ff.take() {
            fx.stop_now();
        }
    }

    fn shutdown(&mut self) {
        #[cfg(windows)]
        self.xinput.take();
        rumble::flush_shutdown(&mut self.ff);
    }

    fn attach(&mut self, id: GamepadId) {
        self.clear_ff();
        let Some(gilrs) = &mut self.gilrs else { return };
        let pad = gilrs.gamepad(id);
        self.claimed = false;
        #[cfg(not(target_os = "macos"))]
        eprintln!("Game controller connected: {}", pad.name());
        #[cfg(target_os = "macos")]
        eprintln!("Controller IOKit selected id={id}");
        self.face = Face::of(pad.vendor_id(), pad.name());
        self.name = pad.name().trim().to_owned();
        self.calibration = Default::default();
        // Some Linux pads expose ABS_Z and ABS_RZ instead of named
        // trigger buttons. Only accept a pair alongside two complete
        // sticks, never a lone Z axis or one already mapped by SDL.
        use gilrs::Axis;
        self.calibration.paired_triggers = cfg!(target_os = "linux")
            && [Button::LeftTrigger2, Button::RightTrigger2].iter().all(|&b| pad.button_code(b).is_none())
            && [Axis::LeftStickX, Axis::LeftStickY, Axis::RightStickX, Axis::RightStickY,
                Axis::LeftZ, Axis::RightZ].iter().all(|&axis| pad.axis_code(axis).is_some());
        self.seat = Some(id);
    }

    fn attach_any(&mut self) {
        let first = self.gilrs.iter().flat_map(Gilrs::gamepads).map(|(id, _)| id).find(|&id| self.usable(id));
        if let Some(id) = first {
            self.attach(id);
        }
    }

    fn next(&mut self, focused: bool) -> Option<Input> {
        if let Some(input) = self.pending.pop_front() {
            return Some(input);
        }
        while let Some(gilrs::Event { id, event, .. }) = self.gilrs.as_mut().and_then(Gilrs::next_event) {
            #[cfg(target_os = "macos")]
            if let Some(pads) = &self.gilrs {
                self.trace.hid(pads.gamepad(id), id, event, self.seat == Some(id));
            }
            if matches!(event, EventType::Disconnected) {
                self.forget_lost(id);
            }
            let raw = match event {
                EventType::Connected if !self.seated() && self.usable(id) => {
                    self.attach(id);
                    return Some(Input::Attached);
                }
                EventType::Disconnected if Some(id) == self.seat => {
                    self.seat = None;
                    self.claimed = false;
                    self.clear_ff();
                    self.attach_any();
                    if self.seat.is_some() {
                        self.pending.push_back(Input::Attached);
                    }
                    return Some(Input::Detached);
                }
                // gilrs caches a first press at 1, then filters the following
                // value if it too is 1. Prime the value before that event even
                // for an unseated pad whose first input is a full trigger pull.
                EventType::ButtonPressed(button @ (Button::LeftTrigger2 | Button::RightTrigger2), code) => {
                    if let Some(gilrs) = &mut self.gilrs {
                        gilrs.update(&gilrs::Event::new(id, EventType::ButtonChanged(button, 0., code)));
                    }
                    continue;
                }
                // The triggers' value decides, from their rest (gilrs's own press and release
                // count from zero, which a trigger read through a raw axis need not rest at).
                EventType::ButtonChanged(button @ (Button::LeftTrigger2 | Button::RightTrigger2), value, _) => {
                    standard::Raw::Trigger(usize::from(button == Button::RightTrigger2), value)
                }
                EventType::ButtonPressed(button, _) => standard::Raw::Button(button, true),
                EventType::ButtonReleased(button, _) => standard::Raw::Button(button, false),
                EventType::AxisChanged(axis, value, _) => standard::Raw::Axis(axis, value),
                _ => continue,
            };
            if Some(id) != self.seat {
                let Some((input, triggers)) = standard::first_press(raw, focused, self.claimed) else { continue };
                if self.on_xinput() || !self.usable(id) { continue; }
                let replacing = self.seat.is_some();
                self.attach(id);
                self.calibration.triggers = triggers;
                self.claimed = true;
                self.pending.push_back(input);
                if replacing {
                    self.pending.push_front(Input::Attached);
                    return Some(Input::Detached);
                }
                return Some(Input::Attached);
            }
            if let Some(input) = self.calibration.input(raw) {
                self.claimed |= focused && (matches!(input, Input::Button(_, true))
                    || matches!(input, Input::Stick(_, v) if v.abs() > 0.55));
                return Some(input);
            }
        }
        self.next_report()
    }
}

impl rumble::RumbleSink for Devices {
    fn write(&mut self, motors: rumble::Motors) {
        #[cfg(windows)]
        if let Some(pads) = self.xinput.as_ref().filter(|pads| pads.active()) {
            pads.write(motors);
            return;
        }
        if let Some(gilrs) = &mut self.gilrs {
            rumble::GilrsSink { gilrs, seat: self.seat, effects: &mut self.ff }.write(motors);
        }
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) struct Pad {
    devices: Option<Devices>,
    rumble: rumble::RumbleMixer,
    /// Remaining window for the single firm death pulse to finish before silence.
    death_tail_s: f32,
    player_name: String,
    directory: std::path::PathBuf,
    profile: settings::Profile,
    /// A button row waiting for its new button on CONTROLLER BUTTONS: game, seat, row.
    rebind: Option<(bfe_family::GameFamily, bfe_interface::hotkeys::ControlContext, usize)>,
    browser: Option<browser::Browser>,
    battle_captions: Option<(usize, [&'static str; 3])>,
    last_hint: Option<(Face, bool, u8, usize, usize, usize)>,
    activity: activity::Activity,
    pointer: bool,
    clicking: bool,
    synthetic: bool,
    last_frame: Instant,
    nav: Option<Key>,
    cursor: Option<[f64; 2]>,
    lock_seen: Option<(bool, bool)>,
    /// The map and scoreboard button held: its physical key, its logical key, since, scoreboard shown.
    board: Option<(Key, Key, Instant, bool)>,
    /// Buttons a battle menu (the spawn screen, pause) took as a key, with that key: their
    /// release goes back there even when the press closed the menu.
    menu_held: Vec<(Key, &'static str)>,
    repeat: f32,
    letter: usize,
    alphabet: usize,
}

impl Pad {
    /// The pad is the input in use and hid the cursor (not its own pointer, not an event it sent).
    pub(super) fn hides_cursor(&self) -> bool {
        self.activity.active && !self.pointer && !self.synthetic
    }

    /// The window event being handled is one the pad sent.
    pub(super) fn sending(&self) -> bool {
        self.synthetic
    }

    /// Snapshot the selected interface only when submitting a report. Game Controller
    /// has no transport here, and the Windows and macOS mapping IDs assume USB.
    pub(super) fn report_device(&self) -> String {
        let Some(d) = self.devices.as_ref().filter(|d| d.seated()) else { return "none".into() };
        let pad = d.seat.zip(d.gilrs.as_ref()).map(|(id, pads)| pads.gamepad(id));
        let path = match &pad {
            Some(p) if cfg!(target_os = "linux") => standard::evdev_path(p.uuid()[0]),
            _ => d.path().unwrap_or("Windows.Gaming.Input"),
        };
        // The system's own name can be one the player gave the device (a phone or a
        // renamed Bluetooth pad). Use the layout's name and the model's USB IDs.
        let name = pad.as_ref().map_or(d.name.as_str(), |p| p.map_name().unwrap_or(""));
        let ids = pad.as_ref().and_then(|p| p.vendor_id().zip(p.product_id()));
        report_line(d.face, name, ids, path, d.claimed || d.report_seat || d.on_xinput())
    }

    /// The pad was the last device used.
    pub(super) fn in_use(&self) -> bool {
        self.activity.active
    }

    pub(super) fn new(dir: &Path, name: &str) -> Self {
        let directory = settings::directory(dir, name);
        let profile = settings::Profile::load(&directory);
        let devices = Devices::open(profile.tuning.playstation_direct)
            .map_err(|e| eprintln!("Game controller input unavailable: {e}"))
            .ok();
        Self {
            devices,
            rumble: rumble::RumbleMixer::default(),
            death_tail_s: 0.0,
            player_name: name.to_owned(),
            profile,
            directory,
            rebind: None,
            browser: None,
            battle_captions: None,
            last_hint: None,
            activity: Default::default(),
            pointer: false,
            clicking: false,
            synthetic: false,
            last_frame: Instant::now(),
            nav: None,
            cursor: None,
            lock_seen: None,
            board: None,
            menu_held: Vec::new(),
            repeat: 0.,
            letter: 0,
            alphabet: 0,
        }
    }

    fn face(&self) -> Face {
        self.devices.as_ref().map_or(Face::Generic, |d| d.face)
    }

    fn menu_key(&self, key: Key) -> Key {
        menu_key_for(key, self.profile.tuning.swap_confirm)
    }

    fn menu_glyphs(&self) -> [&'static str; 4] {
        menu_glyphs_for(self.face(), self.profile.tuning.swap_confirm)
    }

    pub(super) fn silence(&mut self) {
        self.death_tail_s = 0.0;
        if let Some(devices) = self.devices.as_mut() {
            self.rumble.silence(devices);
        } else {
            self.rumble.reset();
        }
    }

    pub(super) fn drain_battle_rumble(
        &mut self,
        battle: &mut super::battle::BattleController,
        focused: bool,
    ) {
        let overlay = battle.is_overlay_open() || battle.options_open;
        let receiver = battle.authority.receiver();
        let own_alive = receiver.own.alive;
        let watching = rumble_watching(battle);
        let Some(online) = battle.scene.online.as_mut() else {
            return;
        };
        let game_over = online.hud.game_over || online.hud.over;
        let gain = self.profile.tuning.vibration.gain();
        let active_battle =
            focused && self.activity.active && gain > 0.0 && !overlay && !game_over && !watching;

        if own_alive {
            self.death_tail_s = 0.0;
        }
        if !active_battle {
            online.rumble_feed.discard();
            self.rumble.set_gain(0.0);
            self.silence();
            return;
        }

        self.rumble.set_gain(gain);
        online
            .rumble_feed
            .drain_into(&mut self.rumble, own_alive, &mut self.death_tail_s);
        if own_alive || self.death_tail_s > 0.0 {
            if let Some(devices) = self.devices.as_mut() {
                self.rumble.sync(devices);
            }
        } else {
            self.silence();
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.silence();
        if let Some(devices) = self.devices.as_mut() {
            devices.shutdown();
        }
    }
}

/// Spectators and replay viewers (including while seeking) never receive rumble.
fn rumble_watching(battle: &super::battle::BattleController) -> bool {
    battle.scene.spectator.is_some()
        || battle.playback.is_some()
        || battle.authority.receiver().spectator
}

/// The controller as a bug report names it, in English whatever the game's language.
fn report_line(face: Face, name: &str, ids: Option<(u16, u16)>, path: &str, claimed: bool) -> String {
    let name = if name.is_empty() { "unnamed" } else { name };
    let ids = ids.map_or(String::new(), |(vendor, product)| format!(" {vendor:04x}:{product:04x}"));
    format!("{name}{ids}, {face:?} layout, {path}, claimed={claimed}")
}

/// The key a battle menu took for `key`'s press, taken back for its release. A new press
/// takes it back too: the old release never arrived.
fn take_menu_release(held: &mut Vec<(Key, &'static str)>, key: Key) -> Option<&'static str> {
    let i = held.iter().position(|&(k, _)| k == key)?;
    Some(held.swap_remove(i).1)
}

fn menu_key_for(key: Key, swap_confirm: bool) -> Key {
    if !swap_confirm {
        return key;
    }
    match key {
        Key::South => Key::East,
        Key::East => Key::South,
        other => other,
    }
}

fn menu_glyphs_for(face: Face, swap_confirm: bool) -> [&'static str; 4] {
    let [south, east, west, north] = face.names();
    if swap_confirm {
        [east, south, west, north]
    } else {
        [south, east, west, north]
    }
}

const LETTERS: [&[u8]; 4] = [
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    b"abcdefghijklmnopqrstuvwxyz",
    b"0123456789",
    b" .,:-_@/!?#+%=()[]{}<>\\$\"';&*|~^\x60",
];

fn direction(x: f32, y: f32) -> Option<Key> {
    if x.abs().max(y.abs()) < 0.55 {
        None
    } else if x.abs() > y.abs() {
        Some(if x < 0. { Key::Left } else { Key::Right })
    } else {
        Some(if y < 0. { Key::Up } else { Key::Down })
    }
}

/// A held direction at an edge must not keep applying the same playlist or resetting a map.
fn step_choice(rows: usize, current: i32, delta: i32, select: impl FnOnce(i32)) {
    if rows == 0 {
        return;
    }
    let next = (current + delta).clamp(0, rows as i32 - 1);
    if next != current {
        select(next);
    }
}

/// The pause menu doesn't have a shell Page. Its picker uses the same
/// three looks and the same confirmation callback as a pointer click.
pub(super) fn pause_theme_key(model: &super::slint_ui::BattleModel, key: Key) {
    if let Some(delta) = key.list_step() {
        model.set_theme_index((model.get_theme_index() + delta).rem_euclid(3));
    } else if matches!(key, Key::South | Key::West | Key::Start | Key::East | Key::Back | Key::North) {
        if matches!(key, Key::South | Key::West | Key::Start) {
            model.invoke_pause_theme_changed(model.get_theme_index());
        }
        model.set_theme_picker_open(false);
    }
}

/// The ready-made lists replace the entire playlist. Browse them without
/// applying any of the intervening rows, and let Back keep the custom list.
pub(super) fn ready_list_key(ia: &super::slint_ui::IaModel, key: Key) {
    use slint::Model;
    if let Some(delta) = key.list_step() {
        step_choice(ia.get_setup_ready_options().row_count(), ia.get_setup_ready_index(), delta, |at| {
            ia.set_setup_ready_index(at);
        });
    } else if matches!(key, Key::South | Key::Start | Key::East | Key::Back) {
        let at = ia.get_setup_ready_index();
        if matches!(key, Key::South | Key::Start) && at > 0 && (at as usize) < ia.get_setup_ready_options().row_count() {
            ia.invoke_setup_ready_selected(at);
        }
        ia.set_setup_ready_open(false);
        ia.set_setup_ready_index(0);
    }
}

/// Update the visible row and use the same callback as a click. With no list open on
/// Instant Action the shoulders still switch games.
fn step_open_list(ui: &super::slint_ui::SlintHost, delta: i32) {
    use super::slint_ui::{IaModel, MpModel};
    use slint::{ComponentHandle, Model};
    let (ia, mp) = (ui.root.global::<IaModel>(), ui.root.global::<MpModel>());
    if ui.root.get_active_screen() == "ia" {
        step_choice(ia.get_setup_games().row_count(), ia.get_setup_game_index(), delta, |at| {
            ia.set_setup_game_index(at);
            ia.invoke_setup_game_selected(at);
        });
    } else if mp.get_browser_active() {
        if mp.get_source_open() {
            step_choice(mp.get_source_options().row_count(), mp.get_source_index(), delta, |at| {
                mp.set_source_index(at);
                mp.invoke_source_selected(at);
            });
        } else if mp.get_map_open() {
            step_choice(mp.get_map_options().row_count(), mp.get_map_index(), delta, |at| {
                mp.set_map_index(at);
                mp.invoke_map_selected(at);
            });
        } else if mp.get_era_open() {
            step_choice(mp.get_era_options().row_count(), mp.get_era_index(), delta, |at| {
                mp.set_era_index(at);
                mp.invoke_era_selected(at);
            });
        } else if mp.get_ping_open() {
            step_choice(mp.get_ping_options().row_count(), mp.get_ping_index(), delta, |at| {
                mp.set_ping_index(at);
                mp.invoke_ping_selected(at);
            });
        } else if mp.get_mods_open() {
            step_choice(mp.get_mods_options().row_count(), mp.get_mods_index(), delta, |at| {
                mp.set_mods_index(at);
                mp.invoke_mods_selected(at);
            });
        }
    }
}

impl StandaloneWindowApp {
    /// A gyro can also move the system cursor. Keep those moves out of
    /// every menu, including battle overlays. A click still lands where
    /// the mouse moved, even before the next cursor event.
    pub(super) fn pad_window_input(
        &mut self,
        event: &WindowEvent,
        window: winit::window::WindowId,
        el: &ActiveEventLoop,
    ) -> bool {
        if self.pad.synthetic {
            return false;
        }
        if let WindowEvent::CursorMoved { position, .. } = event {
            self.pad_keyboard_mouse(OtherInput::Motion);
            return self.pad.activity.defer_cursor(*position, self.pointer_locked);
        }
        if super::touch::takes_over(event) {
            self.pad_keyboard_mouse(OtherInput::Press);
            if let WindowEvent::MouseInput { device_id, .. } | WindowEvent::MouseWheel { device_id, .. } = event {
                if let Some(position) = self.pad.activity.take_cursor(self.pointer_locked) {
                    self.window_event(el, window, WindowEvent::CursorMoved {
                        device_id: *device_id, position,
                    });
                }
            }
        }
        false
    }

    pub(super) fn pad_keyboard_mouse(&mut self, source: OtherInput) {
        let input = match &mut self.state {
            AppState::Battle(b) => Some(&mut b.input),
            _ => None,
        };
        if !self.pad.activity.switch(source, self.pad.last_frame, input) {
            return;
        }
        self.pad.silence();
        if source == OtherInput::Reset {
            if let (Some((.., true)), AppState::Battle(b)) = (self.pad.board.take(), &mut self.state) {
                b.handle_key("Tab", false, false, &mut self.settings);
            }
        }
        self.pad.last_hint = None;
        self.pad.nav = None;
        self.pad.rebind = None;
        if let Some(browser) = self.pad.browser.take() {
            browser.cancel();
        }
        self.pad.battle_captions = None;
        if let AppState::Battle(b) = &mut self.state {
            b.restore_control_captions(&self.settings);
        }
        self.pad.pointer = false;
        if let Some(ui) = &self.slint_ui {
            ui.controller_confirm("");
            ui.controller_back("");
            ui.root.set_pad_hint("".into());
            ui.root.set_pad_cursor(false);
            ui.root.set_pad_settings("".into());
        }
        if let Some(w) = &self.window {
            w.set_cursor_visible(!self.pointer_locked && !self.mission_cursor_hidden);
        }
    }

    /// Unplug and focus loss can take a button's release away. The spawn screen
    /// remembers held Space even across deaths, so let go of its keys here.
    pub(super) fn release_pad_menu_keys(&mut self) {
        for (_, code) in self.pad.menu_held.drain(..) {
            if let AppState::Battle(battle) = &mut self.state {
                battle.handle_key(code, false, false, &mut self.settings);
            }
        }
    }

    fn pad_gameplay(&self) -> bool {
        matches!(&self.state, AppState::Battle(b) if !b.is_overlay_open() && !b.options_open && !b.free_camera_active())
    }

    fn pad_rumble_allowed(&self) -> bool {
        self.focused
            && self.pad.activity.active
            && self.pad.profile.tuning.vibration.is_enabled()
            && matches!(
                &self.state,
                AppState::Battle(b)
                    if !b.is_overlay_open()
                        && !b.options_open
                        && !rumble_watching(b)
                        && (b.authority.receiver().own.alive || self.pad.death_tail_s > 0.0)
                        && !b.scene.online.as_ref().is_some_and(|r| r.hud.game_over || r.hud.over)
            )
    }

    pub(super) fn choose_with_pad(
        &mut self,
        purpose: Purpose,
        start: Option<std::path::PathBuf>,
        message: String,
    ) -> bool {
        if !self.pad.activity.active {
            return false;
        }
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from);
        let dir = start
            .or(home)
            .unwrap_or_else(|| self.settings.paths.user_data.clone());
        let (picker, answer) = browser::Browser::open(purpose, dir, message);
        self.folder_dialog = Some(answer);
        self.pad.browser = Some(picker);
        self.pad.pointer = false;
        self.pad.last_hint = None;
        self.show_pad_browser();
        true
    }

    fn show_pad_browser(&self) {
        if let (Some(browser), Some(ui)) = (&self.pad.browser, &self.slint_ui) {
            let [a, b, ..] = self.pad.menu_glyphs();
            ui.root.set_pad_panel_title(browser.title().into());
            ui.root.set_pad_settings(browser.text(a, b).into());
            ui.root.set_pad_cursor(false);
        }
    }

    fn pad_event(&mut self, ev: WindowEvent, el: &ActiveEventLoop) {
        if let Some(id) = self.window.as_ref().map(|w| w.id()) {
            self.pad.synthetic = true;
            self.window_event(el, id, ev);
            self.pad.synthetic = false;
        }
    }

    fn pad_click(&mut self, down: bool, el: &ActiveEventLoop) {
        self.pad.clicking = down;
        self.pad_event(
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                button: MouseButton::Left,
                state: if down {
                    ElementState::Pressed
                } else {
                    ElementState::Released
                },
            },
            el,
        );
    }

    /// A text field takes the pad: the shell's, only while the shell is shown (a field keeps
    /// its focus behind a loading battle), or the battle's chat.
    fn pad_text(&self) -> bool {
        matches!(self.state, AppState::Shell)
            && self
                .slint_ui
                .as_ref()
                .zip(self.shell.as_ref())
                .is_some_and(|(u, s)| super::slint_mp::pad_types(&u.root, &s.app))
            || matches!(&self.state, AppState::Battle(b) if b.chat.is_open() || b.bug_text_lit())
    }

    fn pad_type(&mut self, key: Key, el: &ActiveEventLoop) -> bool {
        // Return in a host text box submits the form. A pad's Start only
        // advances to the next field, leaving launch on the explicit button.
        if key == Key::Start && matches!(self.state, AppState::Shell) {
            if let Some(shell) = &mut self.shell {
                if shell.app.current_screen() == bfe_shell::screens::ScreenId::HostDialog {
                    return shell.app.host_key("Tab", false);
                }
            }
        }
        let p = &mut self.pad;
        let alphabet = LETTERS[p.alphabet];
        let text = match key {
            Key::Left => {
                p.letter = (p.letter + alphabet.len() - 1) % alphabet.len();
                return true;
            }
            Key::Right => {
                p.letter = (p.letter + 1) % alphabet.len();
                return true;
            }
            Key::Up | Key::Down => {
                p.alphabet = (p.alphabet + if key == Key::Up { LETTERS.len() - 1 } else { 1 })
                    % LETTERS.len();
                p.letter = 0;
                return true;
            }
            Key::South => char::from(alphabet[p.letter]),
            Key::West => slint::platform::Key::Backspace.into(),
            Key::Start => slint::platform::Key::Return.into(),
            _ => return false,
        };
        if let AppState::Battle(battle) = &mut self.state {
            if battle.chat.is_open() {
                match key {
                    Key::South => self.insert_text(&text.to_string()),
                    Key::West => {
                        battle.chat.draft.pop();
                    }
                    Key::Start => battle.handle_key("Enter", true, false, &mut self.settings),
                    _ => {}
                }
                return true;
            }
            // Start finishes typing and advances to the next report control.
            if key == Key::Start {
                battle.handle_key("Tab", true, false, &mut self.settings);
                return true;
            }
        }
        use slint::{platform::WindowEvent as UiEvent, ComponentHandle};
        if let Some(ui) = &mut self.slint_ui {
            let text = slint::SharedString::from(text.to_string());
            ui.root
                .window()
                .dispatch_event(UiEvent::KeyPressed { text: text.clone() });
            ui.root
                .window()
                .dispatch_event(UiEvent::KeyReleased { text });
        }
        if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
            let next = ui.drain_actions(shell, &mut self.settings, &self.audio_router);
            self.apply_shell_transition(next, el);
        }
        true
    }

    fn pad_button(&mut self, key: Key, down: bool, el: &ActiveEventLoop) {
        // One poll can bring several presses: this one acts on what the last one left.
        if let (AppState::Shell, Some(ui), Some(shell)) = (&self.state, &self.slint_ui, &self.shell) {
            super::slint_mp::project_direct(&ui.root, &shell.app);
        }
        let menu_key = self.pad.menu_key(key);
        if !down && menu_key == Key::South && self.pad.clicking {
            self.pad_click(false, el);
            return;
        }
        if !self.focused {
            return;
        }
        if down {
            if let Some(w) = &self.window {
                w.set_cursor_visible(false);
            }
        }
        if self.choosing_language() {
            if down {
                if self.pad.pointer && menu_key == Key::South {
                    self.pad_click(true, el);
                } else if let Some(code) = menu_key.menu() {
                    self.pad.pointer = false;
                    self.language_key(code, key == Key::Lb);
                }
            }
            return;
        }
        if let Some(browser) = &mut self.pad.browser {
            if down && browser.press(menu_key) {
                self.pad.browser = None;
                self.pad.last_hint = None;
                if let Some(ui) = &self.slint_ui {
                    ui.root.set_pad_settings("".into());
                }
            } else if down {
                self.show_pad_browser();
            }
            return;
        }
        if self.pad.rebind.is_some() {
            if down {
                self.pad_capture(key);
            }
            return;
        }
        if menu_key == Key::Start
            && matches!(&self.state, AppState::SitOut { session, .. } if session.client.lobby.voting.ballot.is_some())
        {
            // The join screen otherwise treats Start as a request to leave
            // the lobby to get content, even on the sit-out scoreboard.
            return;
        }
        if !(down && self.pad.pointer && menu_key == Key::South)
            && self.slint_ui.as_mut().is_some_and(|ui| ui.vote_key(&mut self.state, menu_key.vote_key(), down, false))
        {
            self.pad.pointer = false;
            return;
        }
        if down && key == Key::Start && self.pad_can_edit() && !self.pad_theme_open() {
            self.open_controller_options();
            return;
        }
        let gameplay = self.pad_gameplay();
        if self.pad_board(key, down, gameplay) {
            return;
        }
        if gameplay && key != Key::Start {
            if let AppState::Battle(battle) = &mut self.state {
                // Deploying with the pad closes the spawn screen on the press: its release
                // still belongs to the screen, or the screen keeps the deploy key held and the
                // next death deploys at once.
                if let Some(code) = take_menu_release(&mut self.pad.menu_held, key) {
                    battle.handle_key(code, false, false, &mut self.settings);
                    if !down {
                        return;
                    }
                }
                let seat = battle.controller_context();
                let game = battle.authority.family();
                if !down && battle.input.controller.seat.is_none() {
                    return;
                }
                battle.input.controller.occupy(game, seat);
                if battle.authority.receiver().in_space_gunner() {
                    use bfe_interface::hotkeys::ControlContext::Starfighter;
                    use crate::input::controller::{binding, Binding};
                    let flight = self.pad.profile.logical(game, Starfighter, key);
                    if binding(game, Starfighter, flight) == Binding::Boost {
                        battle.input.controller.gunner_boost = down;
                    }
                }
                let mapped = self.pad.profile.logical(game, seat, key);
                battle.input.pad_button(mapped, down);
            }
            return;
        }
        if !gameplay && self.pad.pointer && menu_key == Key::South && down {
            self.pad_click(true, el);
            return;
        }
        if down {
            self.pad.pointer = false;
            self.cursor_seen = false;
            if self.pad_theme_open() {
                if let (Some(ui), AppState::Battle(battle)) = (&mut self.slint_ui, &mut self.state) {
                    ui.set_keyboard_nav(true);
                    pause_theme_key(&slint::ComponentHandle::global::<super::slint_ui::BattleModel>(&ui.root), menu_key);
                    ui.drain_battle_actions(battle, &mut self.settings);
                    return;
                }
            }
            if !gameplay && self.pad_text() && self.pad_type(menu_key, el) {
                return;
            }
        }
        // The end of battle's table answers the face buttons as the 2004 game does: back is DONE.
        let face = match menu_key {
            Key::South => Some(ScoreboardPad::Confirm),
            Key::East => Some(ScoreboardPad::Back),
            Key::North => Some(ScoreboardPad::Details),
            _ => None,
        };
        if let (Some(face), AppState::Battle(battle)) = (face.filter(|_| down), &mut self.state) {
            if battle.end_board_pad(face) {
                self.sync_pointer_lock();
                return;
            }
        }
        let Some(mut code) = menu_key.menu() else { return };

        if let Some(ui) = &mut self.slint_ui {
            if down {
                ui.set_keyboard_nav(true);
            }
        }
        if !gameplay && self.pad_list_key(menu_key, down, el) {
            return;
        }
        let leave_join = down && code == "Escape" && self.join_can_be_left();
        match &mut self.state {
            AppState::Battle(battle) if battle.options_open && down => {
                if let Some(shell) = &mut self.shell {
                    shell.options_ctrl.on_key_down(code, menu_key == Key::Lb);
                    shell.flush_options_controller(&mut self.settings);
                }
            }
            AppState::Battle(battle) if !battle.options_open => {
                if menu_key == Key::Start {
                    code = "Escape";
                } else if battle.overlay_route().pad_on_spawn_page() {
                    // The spawn screen's own hint: A deploys, the shoulders step the posts.
                    code = match menu_key {
                        Key::South => "Space",
                        Key::Rb => "Tab",
                        Key::Lb => "TabBack",
                        _ => code,
                    };
                }
                if down {
                    self.pad.menu_held.retain(|&(k, _)| k != key);
                    self.pad.menu_held.push((key, code));
                } else if let Some(held) = take_menu_release(&mut self.pad.menu_held, key) {
                    code = held;
                }
                battle.handle_key(code, down, false, &mut self.settings);
            }
            AppState::StartupLoader(_) if down => {
                use winit::keyboard::NamedKey;
                let named = match code {
                    "Enter" => NamedKey::Enter,
                    "Escape" => NamedKey::Escape,
                    "Tab" => NamedKey::Tab,
                    "ArrowUp" => NamedKey::ArrowUp,
                    "ArrowDown" => NamedKey::ArrowDown,
                    "ArrowLeft" => NamedKey::ArrowLeft,
                    "ArrowRight" => NamedKey::ArrowRight,
                    _ => return,
                };
                self.setup_key(&winit::keyboard::Key::Named(named), key == Key::Lb);
            }
            AppState::Shell if down => {
                if let Some(shell) = &mut self.shell {
                    // Host Server keeps the same dropdown cursor for keys, pad and pointer.
                    if shell.app.current_screen() == bfe_shell::screens::ScreenId::HostDialog
                        && shell.app.host_form.choice.is_some()
                    {
                        if let Some(step) = menu_key.list_step() {
                            code = if step < 0 { "ArrowUp" } else { "ArrowDown" };
                        }
                    }
                    let next = shell.handle_key_with_shift(
                        code,
                        key == Key::Lb,
                        &mut self.settings,
                        &self.audio_router,
                    );
                    self.apply_shell_transition(next, el);
                }
            }
            AppState::SitOut { session, .. } if down && code == "Escape" => {
                let note = session.is_content_mismatch().then(|| session.mismatch_notice());
                self.leave_sit_out(note);
            }
            AppState::SitOut { session, launch } if down && code == "Enter" && session.client.lobby.voting.sit_out_shortcuts() && session.lacks_mods() => {
                let launch = launch.clone();
                self.leave_sit_out_to_mods(launch);
            }
            AppState::SitOut { session, .. }
                if down && code == "Enter" && session.client.lobby.voting.sit_out_shortcuts() && session.offers_content() =>
            {
                let note = session.mismatch_notice();
                self.leave_sit_out_to_content(note);
            }
            // The controller's back leaves an online join's loading screen, as Escape does.
            AppState::BattleLoading { .. } if leave_join => {
                self.leave_join_loading();
            }
            _ => {}
        }
        self.sync_battle_options();
        self.sync_pointer_lock();
    }

    pub(super) fn poll_pad(&mut self, el: &ActiveEventLoop, now: Instant) {
        if self.pad.player_name != self.settings.player.profile_name {
            self.pad.player_name.clone_from(&self.settings.player.profile_name);
            self.pad.directory = settings::directory(&self.settings.paths.user_data, &self.pad.player_name);
            self.pad.profile = settings::Profile::load(&self.pad.directory);
            self.pad.battle_captions = None;
        }
        self.sync_pad_options();
        #[cfg(target_os = "macos")]
        let gameplay = self.pad_gameplay();
        let direct = self.pad.profile.tuning.playstation_direct;
        if let Some(devices) = self.pad.devices.as_mut() {
            devices.set_direct(direct);
            #[cfg(windows)]
            devices.poll_xinput(now, self.focused);
            #[cfg(target_os = "macos")]
            devices.poll_apple(self.focused, gameplay);
        }
        let raw_dt = now
            .duration_since(self.pad.last_frame)
            .as_secs_f32()
            .clamp(0., 60.);
        let dt = raw_dt.min(0.05);
        self.pad.last_frame = now;
        self.pad.death_tail_s = (self.pad.death_tail_s - raw_dt).max(0.0);
        self.pad.rumble.advance(raw_dt);
        if self
            .pad
            .browser
            .as_mut()
            .is_some_and(browser::Browser::refresh)
        {
            self.show_pad_browser();
        }
        while let Some(input) = self.pad.devices.as_mut().and_then(|d| d.next(self.focused)) {
            #[cfg(target_os = "macos")]
            if let Some(devices) = self.pad.devices.as_mut() {
                devices.trace.delivered(input);
            }
            match input {
                Input::Button(key, down) => {
                    if self.focused {
                        self.pad.activity.button(key, down, now);
                    }
                    self.pad_button(key, down, el);
                }
                Input::Stick(i, v) => {
                    if self.focused && self.pad.activity.stick(i, v, self.pad.profile.tuning.dead_zone, now) {
                        if let Some(w) = &self.window {
                            w.set_cursor_visible(false);
                        }
                    }
                }
                Input::Attached => {
                    self.pad.rumble.reset();
                }
                Input::Detached => {
                    self.release_pad_menu_keys();
                    self.pad.silence();
                    self.pad.rumble.reset();
                    if self.pad.clicking {
                        self.pad_click(false, el);
                    }
                    self.pad_keyboard_mouse(OtherInput::Reset);
                }
            }
        }
        if !self.focused {
            self.pad.silence();
            self.pad.nav = None;
            return;
        }
        // Releasing the battle's pointer lock (pause, spawn screen) shows the system cursor
        // again; a player on the pad keeps it hidden until the mouse moves.
        let lock = (self.pointer_locked, self.mission_cursor_hidden);
        if self.pad.activity.active && self.pad.lock_seen != Some(lock) {
            if let Some(w) = &self.window {
                w.set_cursor_visible(false);
            }
        }
        self.pad.lock_seen = Some(lock);
        self.pad_board_hold();
        if let AppState::Battle(b) = &mut self.state {
            if self.pad.activity.active {
                use bfe_interface::hotkeys::ControlContext::{Infantry, Starfighter};
                let game = b.authority.family();
                let face = self.pad.face();
                let captions = [
                    (Starfighter, Key::South),
                    (Infantry, Key::Left),
                    (Infantry, Key::Right),
                ]
                .map(|(seat, key)| self.pad.profile.caption(game, seat, key, face));
                let stamp = (bfe_render::hud_model2::language::active().index(), captions);
                if self.pad.battle_captions != Some(stamp) {
                    let hints = if game == bfe_family::GameFamily::Swbf2 {
                        settings::hint_texts(&self.pad.profile, face, b.craft_entry_pattern())
                    } else {
                        Vec::new()
                    };
                    b.set_pad_captions(captions, hints);
                    self.pad.battle_captions = Some(stamp);
                }
            }
        } else {
            self.pad.battle_captions = None;
        }
        if self.pad_gameplay() {
            self.pad.nav = None;
            self.pad.pointer = false;
            if let AppState::Battle(b) = &mut self.state {
                if self.pad.activity.in_hand() || b.input.controller.seat.is_some() {
                    b.input
                        .controller
                        .occupy(b.authority.family(), b.controller_context());
                    self.pad.activity.apply(&mut b.input, self.pad.profile.tuning);
                    b.input.controller.rate_turret = b.rate_turret();
                }
            }
        } else {
            if let AppState::Battle(b) = &mut self.state {
                if b.input.controller.seat.is_some() {
                    b.input.release_controller();
                }
            }
            let [lx, ly, rx, ry] = if self.pad.activity.active { self.pad.activity.axes } else { [0.; 4] };
            let nav = direction(lx, ly);
            self.pad.repeat -= dt;
            if let Some(key) = nav {
                if nav != self.pad.nav || self.pad.repeat <= 0. {
                    self.pad.repeat = if nav != self.pad.nav { 0.4 } else { 0.14 };
                    self.pad_button(key, true, el);
                    self.pad_button(key, false, el);
                }
            }
            self.pad.nav = nav;
            if rx.hypot(ry) > 0.22
                && self.pad.rebind.is_none()
                && self.pad.browser.is_none()
                && !self.pad_gameplay()
            {
                let [w, h] = self.opts.size;
                // A button press hides the pointer; it comes back where it was left.
                if !self.cursor_seen {
                    self.cursor_physical = self.pad.cursor.unwrap_or([f64::from(w) / 2., f64::from(h) / 2.]);
                }
                let speed = f64::from(dt) * f64::from(h);
                let [x, y] = self.cursor_physical;
                let xy = (
                    (x + f64::from(rx) * speed).clamp(0., f64::from((w - 1).max(0))),
                    (y + f64::from(ry) * speed).clamp(0., f64::from((h - 1).max(0))),
                );
                self.pad.cursor = Some([xy.0, xy.1]);
                self.pad.pointer = true;
                self.pad_event(
                    WindowEvent::CursorMoved {
                        device_id: DeviceId::dummy(),
                        position: xy.into(),
                    },
                    el,
                );
            }
        }
        if self.pad_rumble_allowed() {
            self.pad
                .rumble
                .set_gain(self.pad.profile.tuning.vibration.gain());
            if let Some(devices) = self.pad.devices.as_mut() {
                self.pad.rumble.sync(devices);
            }
        } else {
            self.pad.rumble.set_gain(0.0);
            self.pad.silence();
        }
        self.update_pad_hint();
    }

    /// The map and scoreboard button (the console games' select button): a tap toggles the map
    /// when it is let go, a hold shows the scoreboard (Tab's own hold) until it is let go.
    fn pad_board(&mut self, key: Key, down: bool, gameplay: bool) -> bool {
        let AppState::Battle(battle) = &mut self.state else {
            self.pad.board = None;
            return false;
        };
        if let Some((held, logical, _, shown)) = self.pad.board {
            if held != key {
                return false;
            }
            if !down {
                self.pad.board = None;
                if shown {
                    battle.handle_key("Tab", false, false, &mut self.settings);
                } else if gameplay {
                    battle.input.pad_button(logical, true);
                    battle.input.pad_button(logical, false);
                }
            }
            return true;
        }
        if !down || !gameplay {
            return false;
        }
        let (game, seat) = (battle.authority.family(), battle.controller_context());
        let logical = self.pad.profile.logical(game, seat, key);
        if crate::input::controller::binding(game, seat, logical) != crate::input::controller::Binding::MapScoreboard {
            return false;
        }
        battle.input.controller.occupy(game, seat);
        self.pad.board = Some((key, logical, Instant::now(), false));
        true
    }

    /// A held map and scoreboard button opens the scoreboard after 0.3 s.
    fn pad_board_hold(&mut self) {
        let Some((held, logical, since, false)) = self.pad.board else { return };
        if since.elapsed().as_secs_f32() < 0.3 {
            return;
        }
        if let AppState::Battle(battle) = &mut self.state {
            battle.handle_key("Tab", true, false, &mut self.settings);
            self.pad.board = Some((held, logical, since, true));
        } else {
            self.pad.board = None;
        }
    }

    /// An open Instant Action list or browser filter takes the pad: the d-pad
    /// steps the highlight, A confirms and B closes the list. On Instant Action
    /// the shoulders step the game without the list.
    fn pad_list_key(&mut self, key: Key, down: bool, el: &ActiveEventLoop) -> bool {
        let Some(ui) = &self.slint_ui else { return false };
        // The Host Server screen routes dropdown keys through ShellApp::host_key.
        if !matches!(self.state, AppState::Shell) || ui.root.get_active_screen() == "host"
            || ui.root.get_modal_open() || ui.root.get_theme_picker_open() || ui.root.get_replays_open()
        {
            return false;
        }
        let open = ui.picker_list_open() || ui.browser_list_open();
        let shoulder = matches!(key, Key::Lb | Key::Rb)
            && ui.root.get_active_screen() == "ia"
            && self.shell.as_ref().is_some_and(|s| s.app.popup.is_none());
        if !open && !shoulder {
            return false;
        }
        if down {
            use slint::ComponentHandle;
            let ia = ui.root.global::<super::slint_ui::IaModel>();
            if ui.root.get_active_screen() == "ia" && ia.get_setup_ready_open() {
                ready_list_key(&ia, key);
            } else if let Some(delta) = key.list_step() {
                step_open_list(ui, delta);
            } else if matches!(key, Key::South | Key::Start | Key::East | Key::Back) {
                ui.close_picker_lists();
                ui.close_browser_lists();
            }
            if let (Some(ui), Some(shell)) = (&mut self.slint_ui, &mut self.shell) {
                let next = ui.drain_actions(shell, &mut self.settings, &self.audio_router);
                self.apply_shell_transition(next, el);
            }
            self.pad.last_hint = None;
        }
        true
    }

    fn pad_theme_open(&self) -> bool {
        let Some(ui) = &self.slint_ui else { return false };
        match &self.state {
            AppState::Shell => ui.root.get_theme_picker_open(),
            AppState::Battle(battle) if battle.pause_menu.is_open => {
                slint::ComponentHandle::global::<super::slint_ui::BattleModel>(&ui.root).get_theme_picker_open()
            }
            _ => false,
        }
    }

    fn pad_can_edit(&self) -> bool {
        self.options_page() == Some("options-controls")
    }

    /// The Options page shown, in the menus or over a battle.
    fn options_page(&self) -> Option<&str> {
        let shell = self.shell.as_ref()?;
        let visible = matches!(self.state, AppState::Shell) && shell.is_interface_options_active()
            || matches!(&self.state, AppState::Battle(b) if b.options_open);
        visible.then(|| shell.options_ctrl.stack.top().map(|p| p.id.as_str())).flatten()
    }

    /// Start on CONTROL OPTIONS opens CONTROLLER OPTIONS (the pad's own page).
    fn open_controller_options(&mut self) {
        if let Some(shell) = &mut self.shell {
            shell.options_ctrl.open_page("controller");
            shell.flush_options_controller(&mut self.settings);
        }
        self.pad.pointer = false;
        self.pad.last_hint = None;
    }

    /// The Options controller pages: apply the player's changes to the pad profile, and show
    /// the profile, the connected pad's names and the chosen game and seat.
    fn sync_pad_options(&mut self) {
        use bfe_interface::option_pages::{PadEvent, PAD_BUTTONS_PAGE, PAD_SETTINGS_PAGE};
        let Some(shell) = &mut self.shell else { return };
        let ctrl = &mut shell.options_ctrl;
        let shown = ctrl.stack.screens.iter().any(|s| s.id == PAD_SETTINGS_PAGE || s.id == PAD_BUTTONS_PAGE);
        if !shown && ctrl.pad.events.is_empty() {
            self.pad.rebind = None;
            return;
        }
        for event in std::mem::take(&mut ctrl.pad.events) {
            if let PadEvent::Rebind { family, tab, row } = &event {
                self.pad.rebind = bfe_interface::hotkeys::ControlContext::from_tab(tab).map(|seat| (*family, seat, *row));
            } else {
                match settings::apply(&mut self.pad.profile, &event, &self.pad.directory) {
                    // The battle's button names and hints follow the new layout.
                    Ok(true) => self.pad.battle_captions = None,
                    Ok(false) => {}
                    Err(error) => eprintln!("{error}"),
                }
            }
        }
        // The prompt closed with OK or Escape: no button was taken.
        if !ctrl.pad_capturing() {
            self.pad.rebind = None;
        }
        let seated = self.pad.devices.as_ref().filter(|d| d.seated());
        let (face, name) = (seated.map(|d| d.face), seated.map_or("", |d| d.name.as_str()));
        let path = seated.and_then(Devices::path);
        let page = settings::page(&self.pad.profile, ctrl.pad.family, &ctrl.pad.tab, face, name, path);
        if page != ctrl.pad.page {
            ctrl.pad.page = page;
            ctrl.refresh_pad_screen();
        }
    }

    /// The button pressed while the press-a-button prompt is up takes the chosen row's action;
    /// Start leaves the layout as it was.
    fn pad_capture(&mut self, key: Key) {
        let Some((family, seat, row)) = self.pad.rebind.take() else { return };
        if key != Key::Start {
            match settings::rebind(&mut self.pad.profile, family, seat, row, key, &self.pad.directory) {
                Ok(true) => self.pad.battle_captions = None,
                Ok(false) => {}
                Err(error) => eprintln!("{error}"),
            }
        }
        if let Some(shell) = &mut self.shell {
            shell.options_ctrl.end_pad_capture();
            shell.flush_options_controller(&mut self.settings);
        }
        self.sync_pad_options();
    }

    fn update_pad_hint(&mut self) {
        if !self.pad.activity.active {
            return;
        }
        let Some(ui) = &self.slint_ui else { return };
        let menu = !self.pad_gameplay()
            && !matches!(&self.state, AppState::Battle(b) if b.free_camera_active());
        let host = matches!(self.state, AppState::Shell)
            && ui.root.get_active_screen() == "host"
            && !ui.root.get_modal_open();
        let direct = matches!(self.state, AppState::Shell)
            && slint::ComponentHandle::global::<super::slint_ui::MpModel>(&ui.root).get_direct_active()
            && !ui.root.get_popup_open();
        let [a, b, x, y_button] = self.pad.menu_glyphs();
        let mode = if self.pad.browser.is_some() || self.pad_theme_open() {
            6
        } else if self.pad.rebind.is_some() {
            5
        } else if self.pad_can_edit() {
            4
        } else if self.options_page() == Some(bfe_interface::option_pages::PAD_BUTTONS_PAGE) {
            9
        } else if self.options_page() == Some(bfe_interface::option_pages::PAD_SETTINGS_PAGE) {
            10
        } else if !menu
            || matches!(self.state, AppState::BattleLoading { .. } | AppState::HostStarting { .. })
        {
            0
        } else if host && ui.picker_list_open()
            || matches!(self.state, AppState::Shell) && ui.root.get_active_screen() == "ia"
                && slint::ComponentHandle::global::<super::slint_ui::IaModel>(&ui.root).get_setup_ready_open()
        {
            // These lists are only applied on confirmation.
            6
        } else if ui.picker_list_open() || ui.browser_list_open() {
            7
        } else if host {
            if self.pad_text() { 20 } else { 19 }
        } else if direct {
            if self.pad_text() { 21 } else { 19 }
        } else if matches!(self.state, AppState::Shell)
            && ui.root.get_active_screen() == "ia"
            && self.shell.as_ref().is_some_and(|s| s.app.popup.is_none())
        {
            8
        } else if matches!(self.state, AppState::Shell) && !self.pad_text() {
            let mods = slint::ComponentHandle::global::<super::slint_ui::ModsModel>(&ui.root);
            mods_pad_hint_mode(
                ui.root.get_active_screen().as_str(),
                mods.get_join_open(),
                !mods.get_sheet().is_empty(),
                mods.get_card_detail_open(),
                mods.get_tab(),
            )
            .unwrap_or(3)
        } else if self.pad_text() {
            1
        } else if matches!(&self.state, AppState::Battle(b) if b.spawn_waiting_hidden() && !b.any_board_open()) {
            // Only the spawn wave count shows: it prints its own Back prompt.
            0
        } else if matches!(&self.state, AppState::Battle(b) if b.overlay_route().spawn_visible() && !b.pause_menu.is_open)
        {
            2
        } else if let Some(table) = match &self.state {
            AppState::Battle(b) => b.end_board(),
            _ => None,
        } {
            // Online DONE is NEXT, while it can be pressed.
            let next = match &self.state {
                AppState::Battle(b) => b.end_board_next(),
                _ => None,
            };
            match (table, next) {
                (true, None) => 17,
                (true, Some(true)) => 20,
                (true, Some(false)) => 21,
                _ => 18,
            }
        } else {
            3
        };
        let stamp = (
            self.pad.face(),
            self.pad.profile.tuning.swap_confirm,
            mode,
            self.pad.alphabet,
            self.pad.letter,
            bfe_render::hud_model2::language::active().index(),
        );
        if self.pad.last_hint != Some(stamp) {
            ui.controller_confirm(a);
            slint::ComponentHandle::global::<super::slint_ui::VoteModel>(&ui.root)
                .set_pad_toggle(settings::glyph(Key::West, self.pad.face()).into());
            ui.controller_back(b);
            let start = settings::glyph(Key::Start, self.pad.face());
            let shoulder = settings::glyph(Key::Rb, self.pad.face());
            let hint = if mode == 6 {
                say!("D-pad Browse    {a} Choose    {b} Cancel", a, b)
            } else if mode == 5 {
                say!("Press the new button    {start} Keep it as it is", start)
            } else if mode == 9 {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                say!("{lb} {rb} Next area    D-pad Move    {a} Change button    {b} Back", lb, rb = shoulder, a, b)
            } else if mode == 10 {
                say!("D-pad Choose and adjust    {a} Select    {b} Back", a, b)
            } else if mode == 4 {
                say!("{a} Select    {b} Back    {start} Controller options", a, b, start)
            } else if mode == 11 || mode == 12 {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                let quick = super::text_language::caption(if mode == 12 { "Install" } else { "On or off" });
                say!("{lb} {rb} Tabs    D-pad Move    {a} Select    {x} {action}    {b} Back", lb, rb = shoulder, a, x, action = quick, b)
            } else if mode == 13 {
                say!("D-pad Choose    {a} Select    {b} Cancel", a, b)
            } else if mode == 14 {
                say!("D-pad Move    {a} Select    {b} Close", a, b)
            } else if mode == 15 {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                say!("{lb} {rb} Tabs    D-pad Move    {a} Select    {b} Back", lb, rb = shoulder, a, b)
            } else if mode == 17 {
                say!("{a} Awards    {b} Done    {y} Details    {start} Pause    R stick Pointer", a, b, y = y_button, start)
            } else if mode == 20 {
                say!("{a} Awards    {b} Next    {y} Details    {start} Pause    R stick Pointer", a, b, y = y_button, start)
            } else if mode == 21 {
                say!("{a} Awards    {y} Details    {start} Pause    R stick Pointer", a, y = y_button, start)
            } else if mode == 18 {
                say!("{b} Back    {start} Pause    R stick Pointer", b, start)
            } else if mode == 19 {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                say!("{lb} {rb} Fields    {a} Select    {b} Back    R stick Pointer", lb, rb = shoulder, a, b)
            } else if mode == 0 {
                String::new()
            } else if mode == 7 {
                say!("D-pad Choose    {a} Done", a)
            } else if mode == 8 {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                // With a mod installed, Y is CLASSIC ONLY on this screen.
                if self.shell.as_ref().is_some_and(|s| s.mod_status.0 > 0) {
                    say!("D-pad Map    {x} Add    {a} Launch    {lb} {rb} Game    {y} Classic only    {b} Back", x, a, lb, rb = shoulder, y = y_button, b)
                } else {
                    say!("D-pad Map    {x} Add    {a} Launch    {lb} {rb} Game    {b} Back", x, a, lb, rb = shoulder, b)
                }
            } else if self.pad_text() {
                let actions = if host {
                    let lb = settings::glyph(Key::Lb, self.pad.face());
                    say!("{lb} {rb} Fields    {start} Next", lb, rb = shoulder, start)
                } else if direct {
                    let lb = settings::glyph(Key::Lb, self.pad.face());
                    say!("{lb} {rb} Fields    {start} Connect", lb, rb = shoulder, start)
                } else {
                    say!("{start} Done", start)
                };
                say!(
                    "◀ {letter} ▶    ↑↓ Group    {a} Type    {x} Delete    {actions}",
                    letter = char::from(LETTERS[self.pad.alphabet][self.pad.letter]), a, x, actions
                )
            } else if matches!(&self.state, AppState::Battle(b) if b.overlay_route().spawn_visible() && !b.pause_menu.is_open)
            {
            {
                let lb = settings::glyph(Key::Lb, self.pad.face());
                say!("{a} Deploy    {lb} {rb} Post    {start} Pause", a, lb, rb = shoulder, start)
            }
            } else {
                say!("{a} Select    {b} Back    R stick Pointer", a, b)
            };
            if ui.root.get_pad_hint() != hint.as_str() {
                ui.root.set_pad_hint(hint.into());
            }
            self.pad.last_hint = Some(stamp);
        }
        let waiting = matches!(&self.state, AppState::Battle(b) if b.spawn_waiting_hidden());
        ui.root.set_pad_cursor(menu && self.pad.pointer && !waiting);
        if self.pad.pointer {
            let scale = self.ui_scale();
            ui.root.set_pad_x((self.cursor_physical[0] / scale) as f32);
            ui.root.set_pad_y((self.cursor_physical[1] / scale) as f32);
        }
    }
}

/// Pad hint mode for the mod manager and its Get and join sheet over the server browser.
fn mods_pad_hint_mode(active_screen: &str, join_open: bool, sheet_open: bool, detail_open: bool, tab: i32) -> Option<u8> {
    if join_open {
        return Some(13);
    }
    if active_screen != "mods" {
        return None;
    }
    if sheet_open {
        Some(13)
    } else if detail_open {
        Some(14)
    } else if tab == 0 {
        Some(12)
    } else if tab == 2 {
        Some(15)
    } else {
        Some(11)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vote_uses_the_confirm_button_but_never_start_or_shoulder_shortcuts() {
        assert_eq!(Key::Start.menu(), Some("Enter"));
        assert_eq!(Key::Start.vote_key(), "PadStart");
        assert_eq!(Key::South.vote_key(), "PadConfirm");
        for (key, code) in [(Key::Up, "ArrowUp"), (Key::Down, "ArrowDown"), (Key::Left, "ArrowLeft"), (Key::Right, "ArrowRight")] {
            assert_eq!(key.vote_key(), code);
        }
        for key in [Key::North, Key::Lb, Key::Rb, Key::Lt, Key::Rt, Key::Ls, Key::Rs] {
            assert_eq!(key.vote_key(), "PadOther", "{key:?}");
        }
    }

    // The results keep the top face button (Details in the 2004 game) and West, which
    // they leave unused, returns to the ballot, with either MENU CONFIRM choice.
    #[test]
    fn vote_returns_on_its_own_button_and_leaves_details_to_the_results() {
        for swap in [false, true] {
            assert_eq!(menu_key_for(Key::North, swap).vote_key(), "PadOther");
            assert_eq!(menu_key_for(Key::West, swap).vote_key(), "KeyV");
            let toggles = [Key::South, Key::East, Key::West, Key::North]
                .into_iter().filter(|&key| menu_key_for(key, swap).vote_key() == "KeyV").count();
            assert_eq!(toggles, 1);
        }
        for (face, back, details) in [
            (Face::Xbox, "X", "Y"), (Face::PlayStation, "□", "△"),
            (Face::Nintendo, "Y", "X"), (Face::Generic, "West", "North"),
        ] {
            assert_eq!(settings::glyph(Key::West, face), back);
            assert_eq!(settings::glyph(Key::North, face), details);
        }
    }

    #[test]
    fn dropdown_steps_follow_the_visible_choice_and_stop_at_each_end() {
        // ALL SERVERS, NO MODS, WITH MODS. A held direction repeats at each edge.
        let mut current = 0;
        let mut selected = Vec::new();
        for key in [Key::Up, Key::Down, Key::Rb, Key::Right, Key::Left, Key::Lb, Key::Up] {
            step_choice(3, current, key.list_step().unwrap(), |at| {
                current = at;
                selected.push(at);
            });
        }
        assert_eq!(selected, [1, 2, 1, 0]);
        assert_eq!(Key::South.list_step(), None);
        assert_eq!(Key::East.list_step(), None);
        step_choice(0, 0, 1, |_| panic!("an empty dropdown has no choice"));
        step_choice(1, 0, 1, |_| panic!("reselecting the only game resets its map"));
    }

    // Steam Input's own variables: a listed device is skipped, and with an EXCEPT list only
    // the listed devices are used. Invented ids.
    #[test]
    fn devices_steam_sets_aside_are_left_alone() {
        let (pad, deck) = ((0x054c, 0x0ce6), (0x28de, 0x1205));
        let ignore = Some("0x28de/0x1205, 0x045e/0x028e");
        assert!(ignored(ignore, None, deck.0, deck.1));
        assert!(!ignored(ignore, None, pad.0, pad.1));
        assert!(ignored(None, Some("0x28de/0x11ff"), pad.0, pad.1));
        assert!(!ignored(None, Some("0x054c/0x0ce6"), pad.0, pad.1));
        assert!(!ignored(None, Some(""), pad.0, pad.1));
        assert!(!ignored(Some("junk,0x/"), None, pad.0, pad.1));
    }

    #[test]
    fn button_names_follow_the_maker_or_the_name() {
        assert_eq!(Face::of(Some(0x045e), ""), Face::Xbox);
        assert_eq!(Face::of(Some(0x28de), "Steam Deck"), Face::Xbox);
        assert_eq!(Face::of(Some(0x37d7), "Pro Controller"), Face::Xbox);
        assert_eq!(Face::of(None, "Flydigi Vader 5 Pro Controller"), Face::Xbox);
        assert_eq!(Face::of(Some(0x057e), "Flydigi"), Face::Nintendo);
        assert_eq!(Face::of(Some(0x37d7), "Flydigi Switch Pro Controller"), Face::Nintendo);
        assert_eq!(Face::of(Some(0x054c), "Wireless Controller"), Face::PlayStation);
        assert_eq!(Face::of(Some(0x057e), ""), Face::Nintendo);
        assert_eq!(Face::of(None, "Sony DualSense Wireless Controller"), Face::PlayStation);
        assert_eq!(Face::of(Some(0x1234), "Nintendo Switch Pro Controller"), Face::Nintendo);
        assert_eq!(Face::of(Some(0x1234), "USB Gamepad"), Face::Generic);
    }

    #[test]
    fn mod_manager_pad_hints_match_sheet_detail_and_tabs() {
        assert_eq!(mods_pad_hint_mode("mp", true, true, false, 0), Some(13));
        assert_eq!(mods_pad_hint_mode("mp", false, false, false, 0), None);
        assert_eq!(mods_pad_hint_mode("mods", false, true, false, 1), Some(13));
        assert_eq!(mods_pad_hint_mode("mods", false, false, true, 0), Some(14));
        assert_eq!(mods_pad_hint_mode("mods", false, false, false, 0), Some(12));
        assert_eq!(mods_pad_hint_mode("mods", false, false, false, 1), Some(11));
        assert_eq!(mods_pad_hint_mode("mods", false, false, false, 2), Some(15));
    }

    #[test]
    fn glyphs_follow_physical_position_and_drift_does_not_move_focus() {
        assert_eq!(Key::button(Button::South), Some(Key::South));
        assert_eq!(Key::button(Button::RightTrigger2), Some(Key::Rt));
        assert_eq!(Key::button(Button::LeftTrigger), Some(Key::Lb));
        assert_eq!(Key::button(Button::Mode), None);
        assert_eq!(Face::Nintendo.names()[0], "B");
        assert_eq!(Key::South.menu(), Some("Enter"));
        assert_eq!(direction(0.09, -0.13), None);
        assert_eq!(direction(0.78, -0.23), Some(Key::Right));
        assert_eq!(direction(0.61, -0.88), Some(Key::Up));
    }

    // MENU CONFIRM on each pad family: BOTTOM confirms with the bottom button and backs out
    // with the right one, RIGHT the other way round; exactly one face button confirms and one
    // backs out either way, and the hint names the confirming button.
    #[test]
    fn menu_confirm_bottom_or_right_on_every_family() {
        for face in [Face::Xbox, Face::PlayStation, Face::Nintendo, Face::Generic] {
            let [south, east, ..] = face.names();
            for (swap, confirm, back) in [(false, Key::South, Key::East), (true, Key::East, Key::South)] {
                let faces = [Key::South, Key::East, Key::West, Key::North];
                let codes: Vec<_> = faces.iter().map(|&k| menu_key_for(k, swap).menu()).collect();
                assert_eq!(codes.iter().filter(|c| **c == Some("Enter")).count(), 1, "{face:?} {swap}");
                assert_eq!(codes.iter().filter(|c| **c == Some("Escape")).count(), 1, "{face:?} {swap}");
                assert_eq!(menu_key_for(confirm, swap).menu(), Some("Enter"), "{face:?} {swap}");
                assert_eq!(menu_key_for(back, swap).menu(), Some("Escape"), "{face:?} {swap}");
                let shown = menu_glyphs_for(face, swap)[0];
                assert_eq!(shown, if swap { east } else { south }, "{face:?}");
            }
        }
    }

    // A button a battle menu took is let go there, once, whatever the screen is by then.
    #[test]
    fn a_menu_press_is_let_go_where_it_was_taken() {
        let mut held = vec![(Key::South, "Space"), (Key::Rb, "Tab")];
        assert_eq!(take_menu_release(&mut held, Key::South), Some("Space"));
        // So the next press belongs to the battle, and its release does too.
        assert_eq!(take_menu_release(&mut held, Key::South), None);
        assert_eq!(take_menu_release(&mut held, Key::West), None);
        assert_eq!(held, [(Key::Rb, "Tab")]);
    }

    #[test]
    fn a_bug_report_names_the_controller_model_only() {
        let line = report_line(Face::Xbox, "", Some((0x28de, 0x11ff)), "evdev virtual", true);
        assert_eq!(line, "unnamed 28de:11ff, Xbox layout, evdev virtual, claimed=true");
        let line = report_line(Face::Xbox, "XInput Controller", None, "XINPUT", false);
        assert_eq!(line, "XInput Controller, Xbox layout, XINPUT, claimed=false");
    }

    #[test]
    fn menu_confirm_swap_exchanges_south_and_east_and_updates_glyphs() {
        assert_eq!(menu_key_for(Key::South, false), Key::South);
        assert_eq!(menu_key_for(Key::East, false), Key::East);
        assert_eq!(menu_key_for(Key::South, true), Key::East);
        assert_eq!(menu_key_for(Key::East, true), Key::South);
        assert_eq!(menu_key_for(Key::West, true), Key::West);
        assert_eq!(menu_glyphs_for(Face::Nintendo, false), ["B", "A", "Y", "X"]);
        assert_eq!(menu_glyphs_for(Face::Nintendo, true), ["A", "B", "Y", "X"]);
        assert_eq!(menu_glyphs_for(Face::Xbox, true), ["B", "A", "X", "Y"]);
        assert_eq!(Face::of(Some(0x1234), "Nintendo Joy-Con (L/R)"), Face::Nintendo);
    }
}
