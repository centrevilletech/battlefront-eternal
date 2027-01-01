//! Touch screens in a battle. winit sends fingers as `WindowEvent::Touch` and no mouse button
//! beside it (Windows, X11 and Wayland alike), so a battle that listens to the mouse alone hears
//! nothing. In play the fingers work the controls of [`crate::input::touch`], drawn from the first
//! touch until another device is used. Over the battle's menus one finger is the mouse pointer.
use super::{slint_models::sync_rows, slint_ui, AppState, BattleAuthority, StandaloneWindowApp};
use crate::input::{
    controller::PadKey,
    touch::{Act, Layout, Meet, Seat, TouchPad},
};
use slint::ComponentHandle;
use slint_ui::{TouchButtonItem, TouchModel};
use std::rc::Rc;
use winit::{
    application::ApplicationHandler,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
};

// Two seats can use the same controls. A new life can also start without a spawn menu.
#[derive(PartialEq)]
struct PlayerSeat {
    life: [f64; 3],
    vehicle: [f64; 2],
    mount: Option<(u32, u32, usize)>,
}

#[derive(Default)]
pub(super) struct TouchScreen {
    pub(super) enabled: bool,
    pad: TouchPad,
    owner: Option<PlayerSeat>,
    /// A finger holds the left mouse button over a menu.
    pressing: bool,
    language_finger: Option<winit::event::Touch>,
    /// The event being handled is one this file made for that finger.
    synthetic: bool,
    /// Where the mouse was last, for its next click: fingers move the interface's pointer too.
    mouse: [f64; 2],
    /// The cursor is hidden for touch play, with the lock and mission state it was hidden under
    /// (either changing shows it again).
    hid_cursor: Option<(bool, bool)>,
    rows: std::cell::OnceCell<Rc<slint::VecModel<TouchButtonItem>>>,
    /// What `rows` was made from.
    drawn: Option<(Layout, u32, f64)>,
}

impl TouchScreen {
    // A pen or trackpad can also send touch events. Until real screens have been
    // tested, only an explicit opt-in may release mouse capture during play.
    pub(super) fn new() -> Self {
        Self {
            enabled: cfg!(any(windows, target_os = "linux"))
                && std::env::var_os("BFE_TOUCH_CONTROLS").as_deref() == Some(std::ffi::OsStr::new("1")),
            ..Self::default()
        }
    }

    /// Touch is the device in use: the controls show and the mouse is not captured.
    pub(super) fn active(&self) -> bool {
        self.pad.active()
    }

    fn held(&self) -> u32 {
        self.pad
            .layout()
            .buttons()
            .filter(|b| self.pad.held(b.key))
            .fold(0, |bits, b| bits | 1 << b.key as u8)
    }
}

/// Whether this event is another device taking over. Motion alone is not: X11 moves the mouse
/// cursor along with the first finger.
pub(super) fn takes_over(event: &WindowEvent) -> bool {
    match event {
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
        WindowEvent::MouseWheel { .. } => true,
        WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } => !is_synthetic && !event.repeat && event.state == ElementState::Pressed,
        _ => false,
    }
}

/// What another device's event means to a touch screen in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Claim {
    Nothing,
    /// It is kept from the menus: a finger holds their pointer.
    Drop,
    /// The device takes over, and the fingers let go before anything hears of the event.
    TakeOver,
}

/// A pad sends pointer motion only for its stick, so that takes over as its buttons do. The
/// mouse's own motion never does, but it may not move what a finger is dragging.
pub(super) fn claim(event: &WindowEvent, from_pad: bool, pressing: bool) -> Claim {
    let motion = matches!(event, WindowEvent::CursorMoved { .. });
    if takes_over(event) || (motion && from_pad) {
        Claim::TakeOver
    } else if motion && pressing {
        Claim::Drop
    } else {
        Claim::Nothing
    }
}

impl StandaloneWindowApp {
    /// Another device's event while touch is in use; true when nothing else may hear of it.
    fn other_device(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        let from_pad = self.pad.sending();
        if let (WindowEvent::CursorMoved { position, .. }, false) = (event, from_pad) {
            self.touch.mouse = [position.x, position.y];
        }
        match claim(event, from_pad, self.touch.pressing) {
            Claim::Nothing => false,
            Claim::Drop => true,
            Claim::TakeOver => {
                self.leave_touch();
                let mouse = matches!(
                    event,
                    WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
                );
                if mouse && !from_pad && !self.pointer_locked {
                    // The click is where the mouse is, not where a finger last was.
                    self.touch_pointer(self.touch.mouse, el);
                }
                false
            }
        }
    }

    /// A window event before anything else reads it; true when it was a finger's and is done with.
    pub(super) fn touch_event(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        let WindowEvent::Touch(touch) = event else {
            if !self.touch.active() {
                return false;
            }
            if matches!(
                event,
                WindowEvent::Focused(false)
                    | WindowEvent::Occluded(true)
                    | WindowEvent::Resized(_)
                    | WindowEvent::ScaleFactorChanged { .. }
            ) {
                self.cancel_touches();
            } else if !self.touch.synthetic {
                return self.other_device(event, el);
            }
            return false;
        };
        if !matches!(self.state, AppState::Battle(_)) || self.score_replay.is_some() {
            return false;
        }
        if !self.focused
            || self.hidden
            || matches!(&self.state, AppState::Battle(b) if b.chat.is_open())
        {
            return true;
        }
        match self.touch.pad.meet(touch.phase) {
            Meet::Stale => return true,
            Meet::First => {
                self.touch.mouse = self.cursor_physical;
                #[cfg(target_os = "linux")]
                let grabbed = self.x11_grab.is_some();
                #[cfg(not(target_os = "linux"))]
                let grabbed = false;
                self.pad_keyboard_mouse(super::gamepad::OtherInput::Reset);
                self.sync_pointer_lock();
                if grabbed {
                    // This finger belonged to the mouse grab that has just gone. A server may end
                    // it and begin it again for the window, so acting here could fire twice: the
                    // begin after it acts, and where none comes this touch only shows the controls.
                    return true;
                }
            }
            Meet::InUse => {}
        }
        let seat = self.arrange_touch();
        let act = self.touch.pad.event(touch);
        match act {
            Act::PointerDown(at) => {
                self.cancel_touch_press();
                self.touch_pointer(at, el);
                self.touch_button(true, el);
            }
            Act::PointerMove(at) => self.touch_pointer(at, el),
            Act::PointerUp(at) => {
                self.touch_pointer(at, el);
                self.touch_button(false, el);
            }
            Act::Cancel => self.cancel_touches(),
            Act::Press(PadKey::Start) => {
                if let AppState::Battle(battle) = &mut self.state {
                    battle.handle_key("Escape", true, false, &mut self.settings);
                    battle.handle_key("Escape", false, false, &mut self.settings);
                }
                self.sync_battle_options();
                self.sync_pointer_lock();
            }
            Act::Press(_) | Act::Look(_) | Act::None => {
                if let AppState::Battle(battle) = &mut self.state {
                    self.touch.pad.drive(act, seat, &mut battle.input);
                    if matches!(act, Act::Look(_)) {
                        // As for the mouse (`device_event`): no turn is saved up past the view's stops.
                        let sender = match &battle.authority {
                            BattleAuthority::InstantAction { sender, .. } => &**sender,
                            BattleAuthority::Online { client, .. } => &*client.sender,
                        };
                        sender.limit_pitch(battle.authority.receiver(), &mut battle.input.device);
                    }
                }
            }
        }
        true
    }

    /// Once a frame: the seat, an overlay or the window may have changed under resting fingers.
    pub(super) fn step_touch(&mut self) {
        if !self.touch.active() {
            return;
        }
        if self.pad.in_use() || !matches!(self.state, AppState::Battle(_)) {
            self.leave_touch();
            return;
        }
        let seat = self.arrange_touch();
        if let AppState::Battle(battle) = &mut self.state {
            self.touch.pad.drive(Act::None, seat, &mut battle.input);
        }
        let playing = self.touch_plays();
        self.hide_touch_cursor(playing);
        self.draw_touch(playing);
    }

    /// The battle itself has the input: no menu over it, and the window has the focus.
    fn touch_plays(&self) -> bool {
        self.focused
            && matches!(&self.state, AppState::Battle(b) if !b.is_overlay_open() && !b.options_open)
    }

    fn arrange_touch(&mut self) -> Seat {
        let (seat, owner) = match &self.state {
            AppState::Battle(b)
                if b.scene.spectator.is_none()
                    && b.playback.is_none()
                    && b.authority.receiver().own.alive =>
            {
                let receiver = b.authority.receiver();
                let own = &receiver.own;
                let owner = PlayerSeat {
                    life: [receiver.epoch, own.id, own.generation],
                    vehicle: [own.vehicle, own.vehicle_generation],
                    mount: own.mount,
                };
                (Some((b.authority.family(), b.controller_context())), Some(owner))
            }
            _ => (None, None),
        };
        if self.touch.owner.is_some() && self.touch.owner != owner {
            self.cancel_touches();
        }
        self.touch.owner = owner;
        let scale = self.window.as_ref().map_or(1., |w| w.scale_factor());
        let playing = self.touch_plays();
        self.touch
            .pad
            .arrange(Layout::new(self.opts.size, scale, seat), playing);
        seat
    }

    /// Another device is in use: the controls go and the mouse is captured again.
    fn leave_touch(&mut self) {
        self.cancel_touches();
        self.touch.pad.leave();
        self.draw_touch(false);
        self.hide_touch_cursor(false);
        self.sync_pointer_lock();
    }

    /// Lets go of everything without acting on it (focus lost, or the system took the touches).
    fn cancel_touches(&mut self) {
        self.touch.owner = None;
        self.touch.pad.clear();
        if let AppState::Battle(battle) = &mut self.state {
            battle.input.release_touch();
        }
        self.cancel_touch_press();
    }

    /// Ends a menu press where it is: no click, and a dragged slider keeps its last value.
    fn cancel_touch_press(&mut self) {
        if !std::mem::take(&mut self.touch.pressing) {
            return;
        }
        if let Some(ui) = &mut self.slint_ui {
            ui.cancel_pointer();
        }
        // The battle's own screens click on the press; this ends a drag or a held binding.
        if let AppState::Battle(battle) = &mut self.state {
            battle.handle_mouse_button(0, false, &mut self.settings);
        }
    }

    /// The language page is usable on touch screens even without battle touch controls.
    pub(super) fn language_touch(&mut self, event: &WindowEvent, el: &ActiveEventLoop) -> bool {
        use winit::event::TouchPhase;
        let WindowEvent::Touch(touch) = event else { return false };
        if !self.choosing_language() { return false; }
        if touch.phase == TouchPhase::Started && self.touch.language_finger.is_none() {
            self.touch.language_finger = Some(*touch);
        }
        if self.touch.language_finger.is_some_and(|finger| finger.id == touch.id) {
            if touch.phase == TouchPhase::Cancelled {
                self.touch_pointer([-1., -1.], el);
            } else {
                self.touch_pointer(touch.location.into(), el);
            }
            match touch.phase {
                TouchPhase::Started => self.touch_button(true, el),
                TouchPhase::Moved => {}
                TouchPhase::Cancelled | TouchPhase::Ended => {
                    self.touch.language_finger = None;
                    self.touch_button(false, el);
                }
            }
        }
        true
    }

    fn touch_pointer(&mut self, at: [f64; 2], el: &ActiveEventLoop) {
        self.touch_mouse(
            WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position: at.into(),
            },
            el,
        );
    }

    fn touch_button(&mut self, down: bool, el: &ActiveEventLoop) {
        if self.touch.pressing == down {
            return;
        }
        self.touch.pressing = down;
        let state = if down {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        self.touch_mouse(
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            },
            el,
        );
    }

    fn touch_mouse(&mut self, event: WindowEvent, el: &ActiveEventLoop) {
        if let Some(id) = self.window.as_ref().map(|w| w.id()) {
            self.touch.synthetic = true;
            self.window_event(el, id, event);
            self.touch.synthetic = false;
        }
    }

    /// The mouse is free while touch plays (see `sync_released_pointer_lock`), but not in the picture.
    fn hide_touch_cursor(&mut self, hide: bool) {
        let under = (self.pointer_locked, self.mission_cursor_hidden);
        let next = hide.then_some(under);
        if self.touch.hid_cursor == next {
            return;
        }
        self.touch.hid_cursor = next;
        if let Some(window) = &self.window {
            window.set_cursor_visible(!hide && !self.pointer_locked && !self.mission_cursor_hidden);
        }
    }

    fn draw_touch(&mut self, show: bool) {
        let scale = self.ui_scale();
        let Some(ui) = &self.slint_ui else { return };
        let model = ui.root.global::<TouchModel>();
        if show && !model.get_visible() {
            model.set_buttons(slint::ModelRc::from(
                self.touch.rows.get_or_init(Default::default).clone(),
            ));
        }
        if model.get_visible() != show {
            model.set_visible(show);
        }
        if !show {
            return;
        }
        let layout = *self.touch.pad.layout();
        let points = |v: f64| (v / scale) as f32;
        let drawn = Some((layout, self.touch.held(), scale));
        if self.touch.drawn != drawn {
            self.touch.drawn = drawn;
            let rows: Vec<_> = layout
                .buttons()
                .map(|b| TouchButtonItem {
                    x: points(b.at[0]),
                    y: points(b.at[1]),
                    radius: points(b.radius),
                    label: b.label.into(),
                    held: self.touch.pad.held(b.key),
                })
                .collect();
            sync_rows(self.touch.rows.get_or_init(Default::default), &rows);
        }
        let [middle, knob] = self.touch.pad.stick();
        model.set_steers(layout.steers());
        model.set_stick_radius(points(layout.stick_radius()));
        model.set_stick_x(points(middle[0]));
        model.set_stick_y(points(middle[1]));
        model.set_knob_x(points(knob[0]));
        model.set_knob_y(points(knob[1]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::event::{MouseScrollDelta, TouchPhase};

    #[test]
    fn a_held_menu_press_is_deaf_to_the_mouses_motion_and_ends_before_the_pads() {
        let device_id = DeviceId::dummy();
        let motion = WindowEvent::CursorMoved {
            device_id,
            position: [4., 5.].into(),
        };
        let press = WindowEvent::MouseInput {
            device_id,
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        assert_eq!(claim(&motion, false, true), Claim::Drop);
        assert_eq!(claim(&motion, false, false), Claim::Nothing);
        for pressing in [false, true] {
            assert_eq!(claim(&motion, true, pressing), Claim::TakeOver);
            for from_pad in [false, true] {
                assert_eq!(claim(&press, from_pad, pressing), Claim::TakeOver);
            }
            assert_eq!(
                claim(&WindowEvent::RedrawRequested, false, pressing),
                Claim::Nothing
            );
        }
    }

    // A press or the wheel is the mouse in use again. Its motion is not: X11 sends one with every
    // first finger, and it would hide the controls as they are touched.
    #[test]
    fn a_mouse_press_takes_over_and_the_motion_x11_sends_with_a_finger_does_not() {
        let device_id = DeviceId::dummy();
        let button = |state| WindowEvent::MouseInput {
            device_id,
            state,
            button: MouseButton::Left,
        };
        assert!(takes_over(&button(ElementState::Pressed)));
        assert!(!takes_over(&button(ElementState::Released)));
        let delta = MouseScrollDelta::LineDelta(0., 1.);
        assert!(takes_over(&WindowEvent::MouseWheel {
            device_id,
            delta,
            phase: TouchPhase::Moved
        }));
        assert!(!takes_over(&WindowEvent::CursorMoved {
            device_id,
            position: [4., 5.].into()
        }));
        assert!(!takes_over(&WindowEvent::Focused(true)));
    }
}
