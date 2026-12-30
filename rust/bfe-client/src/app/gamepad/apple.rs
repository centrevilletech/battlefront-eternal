//! Apple's Game Controller framework can expose an extended gamepad even when
//! IOKit has no matching HID device or delivers only a connection notification.
use super::sony::{Change, Reader, State};
use super::{Face, Input, Key};
use std::collections::VecDeque;

fn reading(buttons: [f32; 14], sticks: [f32; 4], triggers: [f32; 2]) -> State {
    let keys = [
        Key::South, Key::East, Key::West, Key::North, Key::Start, Key::Back,
        Key::Lb, Key::Rb, Key::Ls, Key::Rs, Key::Up, Key::Down, Key::Left, Key::Right,
    ];
    let mut held = 0;
    for (key, value) in keys.into_iter().zip(buttons) {
        if value >= 0.5 {
            held |= 1 << key as u8;
        }
    }
    let [lx, ly, rx, ry] = sticks;
    State { held, sticks: [lx, -ly, rx, -ry], triggers }
}

#[cfg(target_os = "macos")]
use objc2::{class, msg_send, msg_send_id, rc::Retained, runtime::NSObject};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSString};

/// A controller, kept alive while it is held (`GCController`).
#[cfg(target_os = "macos")]
pub(super) type Handle = Retained<NSObject>;

#[cfg(target_os = "macos")]
#[link(name = "GameController", kind = "framework")]
extern "C" {}

#[cfg(target_os = "macos")]
impl Pads<Handle> {
    /// Every connected extended gamepad and its present state. Called from the window's
    /// event loop, which owns the framework's default (main) queue.
    pub fn samples(&self) -> Vec<(Handle, Face, State)> {
        macro_rules! part {
            ($from:expr, $name:ident) => {{
                let part: Option<Retained<NSObject>> = msg_send_id![$from, $name];
                part
            }};
        }
        macro_rules! value {
            ($from:expr, $name:ident) => {
                part!($from, $name).map_or(0., |part| -> f32 { msg_send![&part, value] })
            };
        }
        // SAFETY: property reads without arguments, all in the framework since macOS 10.15.
        // Each returns an object, or a float for `value`; `Retained` keeps every object alive.
        unsafe {
            let pads: Retained<NSArray<NSObject>> = msg_send_id![class!(GCController), controllers];
            pads.iter_retained().filter_map(|pad| {
                let g = part!(&pad, extendedGamepad)?;
                let (d, l, r) = (part!(&g, dpad)?, part!(&g, leftThumbstick)?, part!(&g, rightThumbstick)?);
                let state = reading(
                    [value!(&g, buttonA), value!(&g, buttonB), value!(&g, buttonX), value!(&g, buttonY),
                     value!(&g, buttonMenu), value!(&g, buttonOptions), value!(&g, leftShoulder), value!(&g, rightShoulder),
                     value!(&g, leftThumbstickButton), value!(&g, rightThumbstickButton),
                     value!(&d, up), value!(&d, down), value!(&d, left), value!(&d, right)],
                    [value!(&l, xAxis), value!(&l, yAxis), value!(&r, xAxis), value!(&r, yAxis)],
                    [value!(&g, leftTrigger), value!(&g, rightTrigger)],
                );
                let face = self.previous.iter().find(|(id, ..)| *id == pad).map(|p| p.1).unwrap_or_else(|| {
                    let category: Option<Retained<NSString>> = msg_send_id![&pad, productCategory];
                    let vendor: Option<Retained<NSString>> = msg_send_id![&pad, vendorName];
                    [category, vendor].into_iter().flatten().map(|name| Face::of(None, &name.to_string()))
                        .find(|&face| face != Face::Generic).unwrap_or(Face::Generic)
                });
                Some((pad, face, state))
            }).collect()
        }
    }
}

/// The array can change order as devices come and go. Keep the actual controller
/// handle until it disappears. Only a fresh, focused input can displace idle HID.
pub(super) struct Pads<Id> {
    previous: Vec<(Id, Face, State)>,
    active: Option<Id>,
    reader: Reader,
    changes: Vec<Change>,
}

impl<Id: Eq + Clone> Pads<Id> {
    pub fn new() -> Self {
        Self { previous: Vec::new(), active: None, reader: Reader::default(), changes: Vec::new() }
    }

    pub fn update(
        &mut self,
        pads: Vec<(Id, Face, State)>,
        available: bool,
        hid_seated: bool,
        out: &mut VecDeque<Input>,
    ) -> Option<Face> {
        let old = std::mem::replace(&mut self.previous, pads);
        let pads = &self.previous;
        let mut selected = None;
        if self.active.as_ref().is_some_and(|active| !pads.iter().any(|(id, ..)| id == active)) {
            self.reader.release(&mut self.changes);
            out.extend(self.changes.drain(..).map(Input::from));
            out.push_back(Input::Detached);
            self.active = None;
        }
        for (id, face, state) in pads {
            let prior = old.iter().find(|(previous, ..)| previous == id);
            if prior.is_none() {
                eprintln!("Controller GameController extended profile {face:?} connected");
            }
            if self.active.is_none() && available && state.deliberate(prior.map(|p| p.2).unwrap_or_default()) {
                self.active = Some(id.clone());
                selected = Some(*face);
                if hid_seated {
                    out.push_back(Input::Detached);
                }
                out.push_back(Input::Attached);
                self.reader = Reader::default();
                self.reader.feed(&State::default(), &mut self.changes);
            }
            if self.active.as_ref() == Some(id) {
                self.reader.feed(state, &mut self.changes);
                out.extend(self.changes.drain(..).map(Input::from));
            }
        }
        selected
    }

    pub fn active(&self) -> bool {
        self.active.is_some()
    }
}

/// Record presence and the first events at each stage, never names, button
/// sequences, axis values or hardware identifiers unique to a player.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct Trace {
    context: Option<(bool, bool, usize)>,
    hid_events: Vec<(gilrs::GamepadId, &'static str)>,
    delivered: [bool; 2],
}

#[cfg(target_os = "macos")]
impl Trace {
    pub fn context(&mut self, focused: bool, gameplay: bool, filtered: bool, profiles: usize) {
        if self.context != Some((focused, gameplay, profiles)) {
            self.context = Some((focused, gameplay, profiles));
            self.delivered = [false; 2];
            eprintln!("Controller IOKit + GameController profiles={profiles} focused={focused} gameplay={gameplay} HID-only filter={filtered}");
        }
    }

    pub fn hid(&mut self, pad: gilrs::Gamepad<'_>, id: gilrs::GamepadId, event: gilrs::EventType, seated: bool) {
        use gilrs::EventType::*;
        let kind = match event {
            Connected => {
                eprintln!("Controller IOKit id={id} {:04x}:{:04x} mapping={:?} south={}",
                    pad.vendor_id().unwrap_or_default(), pad.product_id().unwrap_or_default(),
                    pad.mapping_source(), pad.button_code(gilrs::Button::South).is_some());
                return;
            }
            Disconnected => {
                self.hid_events.retain(|(other, _)| *other != id);
                eprintln!("Controller IOKit id={id} disconnected");
                return;
            }
            ButtonPressed(..) => "button",
            AxisChanged(..) => "axis",
            _ => return,
        };
        if !self.hid_events.contains(&(id, kind)) {
            self.hid_events.push((id, kind));
            eprintln!("Controller IOKit id={id} first {kind} seated={seated}");
        }
    }

    pub fn delivered(&mut self, input: Input) {
        let index = match input {
            Input::Attached | Input::Detached => {
                self.delivered = [false; 2];
                return;
            }
            Input::Button(_, true) => 0,
            Input::Stick(_, v) if v.abs() > 0.55 => 1,
            _ => return,
        };
        if !std::mem::replace(&mut self.delivered[index], true) {
            eprintln!("Controller seat received {}", ["button", "stick"][index]);
        }
    }
}

#[cfg(test)]
mod tests;
