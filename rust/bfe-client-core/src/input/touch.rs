//! A touch screen's contacts as one more way to play: a stick under the left thumb, a view that
//! turns with a drag, and round buttons on the right with the console layout's actions.
//!
//! winit reports every finger as [`WindowEvent::Touch`](winit::event::WindowEvent::Touch) on
//! Windows, X11 and Wayland. Nothing here opens a window: [`TouchPad`] turns those events into
//! acts, and drives [`BattleInput::touch`], a [`Controller`](super::controller::Controller) of its
//! own beside the player's pad, so sampling, seats and both games' rules are the pad's.
use super::{
    controller::{binding, Binding, PadKey},
    Action, BattleInput, FlightAction,
};
use bfe_family::GameFamily;
use bfe_interface::hotkeys::ControlContext;
use winit::event::{Touch, TouchPhase};

/// The seat whose buttons are shown; none while watching (only the pause button is left).
pub type Seat = Option<(GameFamily, ControlContext)>;

/// A button's radius: this share of the window's height, up to this many points (window pixels
/// at 100% display scale), so a large touch monitor does not get buttons the size of a hand.
const UNIT_SHARE: f64 = 0.06;
const UNIT_POINTS: f64 = 48.;
/// How far from its middle the stick is fully over, in button radii.
const STICK_REACH: f64 = 2.2;
/// Keep the resting stick beside the radar or weapon display in the lower left.
const STICK_REST: [f64; 2] = [0.32, 0.76];
/// The stick's part of the window: left of the first, below the second.
const STICK_AREA: [f64; 2] = [0.45, 0.25];
/// Mouse counts of a drag as long as the window is high: about half a turn on foot at the
/// default mouse sensitivity, which scales and inverts a drag as it does the mouse.
const LOOK_COUNTS: f64 = 1700.;
/// A finger on a button turns the view too once it has moved this far (in button radii): the
/// thumb that fires can aim, and a plain tap never moves the view.
const DRAG_SLOP: f64 = 0.35;
/// A finger may miss a button's edge by this much.
const FORGIVENESS: f64 = 1.12;

/// A button's place from the lower right corner, and its radius, in button radii.
struct Place(PadKey, [f64; 2], f64);

const PLACES: [Place; 11] = [
    Place(PadKey::Rt, [3.2, 4.2], 1.5),
    Place(PadKey::Lt, [6.3, 3.2], 1.15),
    Place(PadKey::South, [1.4, 1.6], 1.),
    Place(PadKey::East, [3.9, 1.4], 1.),
    Place(PadKey::West, [8.4, 2.1], 0.9),
    Place(PadKey::North, [8.6, 4.2], 0.95),
    Place(PadKey::Rs, [1.3, 6.4], 0.9),
    Place(PadKey::Rb, [3.7, 7.], 0.9),
    Place(PadKey::Lb, [6.1, 6.], 0.9),
    Place(PadKey::Ls, [8.6, 6.9], 0.9),
    // Pause sits between the team scores and the upper-right HUD, at this share of the width.
    Place(PadKey::Start, [0.75, 1.3], 0.8),
];

/// What a button says in a seat; none for a button the seat has no use for.
fn caption(game: GameFamily, seat: ControlContext, key: PadKey) -> Option<&'static str> {
    Some(match binding(game, seat, key) {
        Binding::Fire(0) => "FIRE",
        Binding::Fire(_) => "ALT FIRE",
        Binding::Press(Action::Jump) => "JUMP",
        Binding::Press(Action::Crouch) => "CROUCH",
        Binding::Press(Action::Use) => "USE",
        Binding::Press(Action::Reload) => "RELOAD",
        Binding::Press(Action::Zoom) => "ZOOM",
        Binding::Press(Action::NextPrimary) if seat == ControlContext::Infantry => "WEAPON",
        Binding::Press(Action::NextPrimary) => "SEAT",
        Binding::Press(Action::NextSecondary) if seat == ControlContext::Jedi => "POWER",
        Binding::Press(Action::NextSecondary) => "NEXT ALT",
        Binding::Flight(FlightAction::Takeoff) => "TAKE OFF",
        Binding::Flight(FlightAction::Trick) => "EVADE",
        Binding::Flight(FlightAction::Immelmann) => "LOOP",
        Binding::Flight(FlightAction::TargetLock) | Binding::Lock => "TARGET",
        Binding::Sprint => "SPRINT",
        Binding::Boost => "BOOST",
        Binding::Brake => "BRAKE",
        Binding::Block => "BLOCK",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchButton {
    pub key: PadKey,
    pub label: &'static str,
    pub at: [f64; 2],
    pub radius: f64,
}

/// Where everything is for a window and a seat, in window pixels. Drawing and hit testing both
/// read this one answer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Layout {
    size: [f64; 2],
    unit: f64,
    seat: Seat,
    buttons: [Option<TouchButton>; PLACES.len()],
}

impl Layout {
    pub fn new(size: [i32; 2], scale: f64, seat: Seat) -> Self {
        let [w, h] = size.map(|side| f64::from(side.max(1)));
        let scale = if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        };
        let unit = (UNIT_SHARE * h.min(w * 0.75)).min(UNIT_POINTS * scale);
        let buttons = PLACES.map(|Place(key, [x, y], radius)| {
            let pause = key == PadKey::Start;
            let label = if pause {
                "PAUSE"
            } else {
                seat.and_then(|(game, seat)| caption(game, seat, key))?
            };
            let at = if pause {
                [x * w, y * unit]
            } else {
                [w - x * unit, h - y * unit]
            };
            Some(TouchButton {
                key,
                label,
                at,
                radius: radius * unit,
            })
        });
        Self {
            size: [w, h],
            unit,
            seat,
            buttons,
        }
    }

    pub fn buttons(&self) -> impl Iterator<Item = &TouchButton> {
        self.buttons.iter().flatten()
    }

    /// Whether there is a stick (and a view to turn).
    pub fn steers(&self) -> bool {
        self.seat.is_some()
    }

    pub fn stick_radius(&self) -> f64 {
        STICK_REACH * self.unit
    }

    fn button_at(&self, at: [f64; 2]) -> Option<PadKey> {
        let reach = |b: &TouchButton| distance(b.at, at) / b.radius;
        self.buttons()
            .filter(|b| reach(b) <= FORGIVENESS)
            .min_by(|a, b| reach(a).total_cmp(&reach(b)))
            .map(|b| b.key)
    }

    fn on_stick(&self, [x, y]: [f64; 2]) -> bool {
        x < STICK_AREA[0] * self.size[0] && y > STICK_AREA[1] * self.size[1]
    }

    /// The stick's middle for a thumb put down here: under it, but whole on the screen, so a
    /// thumb at the very edge can still push outward.
    fn stick_middle(&self, at: [f64; 2]) -> [f64; 2] {
        let r = self.stick_radius();
        std::array::from_fn(|i| at[i].min(self.size[i] - r).max(r))
    }
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// Moves; the stick's middle.
    Stick([f64; 2]),
    Look,
    Button(PadKey),
    /// Over a menu one finger is the mouse pointer.
    Pointer,
}

impl Role {
    fn same(self, other: Self) -> bool {
        matches!((self, other), (Self::Stick(_), Self::Stick(_))) || self == other
    }
}

#[derive(Clone, Copy, Debug)]
struct Contact {
    id: u32,
    role: Role,
    start: [f64; 2],
    at: [f64; 2],
    dragging: bool,
}

/// What one touch event asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    None,
    /// A finger went down on this button. Letting go is read from [`TouchPad::held`].
    Press(PadKey),
    /// The view turns by this many window pixels.
    Look([f64; 2]),
    PointerDown([f64; 2]),
    PointerMove([f64; 2]),
    PointerUp([f64; 2]),
    /// The system took the touches for itself: nothing they did may count as a tap.
    Cancel,
}

/// How a touch event finds the screen ([`TouchPad::meet`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Meet {
    /// The rest of a finger from before another device took over: nothing to do with it.
    Stale,
    /// The new finger that makes touch the device in use.
    First,
    InUse,
}

#[derive(Default)]
pub struct TouchPad {
    layout: Layout,
    /// Touch is the device in use.
    active: bool,
    playing: bool,
    contacts: Vec<Contact>,
}

impl TouchPad {
    /// The screen as it is now. When play stops, the fingers that were playing are forgotten: held
    /// through a menu, they neither press it nor act again when it closes.
    pub fn arrange(&mut self, layout: Layout, playing: bool) {
        if !playing || !layout.steers() || layout.seat != self.layout.seat {
            self.contacts.retain(|c| c.role == Role::Pointer);
        }
        self.layout = layout;
        self.playing = playing;
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn active(&self) -> bool {
        self.active
    }

    /// Only a finger put down makes touch the device in use. One still on the glass when another
    /// device took over moves and lifts unheard, or its end would take that device's sticks.
    pub fn meet(&mut self, phase: TouchPhase) -> Meet {
        match (self.active, phase) {
            (true, _) => Meet::InUse,
            (false, TouchPhase::Started) => {
                self.active = true;
                Meet::First
            }
            _ => Meet::Stale,
        }
    }

    /// Another device is in use.
    pub fn leave(&mut self) {
        self.clear();
        self.active = false;
    }

    pub fn clear(&mut self) {
        self.contacts.clear();
    }

    pub fn held(&self, key: PadKey) -> bool {
        self.contacts.iter().any(|c| c.role == Role::Button(key))
    }

    /// The stick's middle and its knob, for drawing.
    pub fn stick(&self) -> [[f64; 2]; 2] {
        let (middle, push) = self.push().unwrap_or_else(|| {
            let [w, h] = self.layout.size;
            ([w * STICK_REST[0], h * STICK_REST[1]], [0.; 2])
        });
        let r = self.layout.stick_radius();
        [middle, [middle[0] + push[0] * r, middle[1] + push[1] * r]]
    }

    /// The stick's middle and how far it is over, each way up to 1 and down positive as on a pad.
    fn push(&self) -> Option<([f64; 2], [f64; 2])> {
        self.contacts.iter().find_map(|c| match c.role {
            Role::Stick(middle) => {
                let r = distance(c.at, middle)
                    .max(self.layout.stick_radius())
                    .max(1.);
                Some((
                    middle,
                    [(c.at[0] - middle[0]) / r, (c.at[1] - middle[1]) / r],
                ))
            }
            _ => None,
        })
    }

    pub fn event(&mut self, touch: &Touch) -> Act {
        // Every desktop backend's finger number is 32 bits wide.
        let id = touch.id as u32;
        let at = [touch.location.x, touch.location.y];
        let known = self.contacts.iter().position(|c| c.id == id);
        match touch.phase {
            TouchPhase::Started if at.iter().all(|v| v.is_finite()) => self.start(id, at),
            TouchPhase::Moved if at.iter().all(|v| v.is_finite()) => {
                known.map_or(Act::None, |i| self.moved(i, at))
            }
            TouchPhase::Ended => match known.map(|i| self.contacts.swap_remove(i)) {
                // Some systems end a contact without a usable place.
                Some(c) if c.role == Role::Pointer => {
                    Act::PointerUp(if at.iter().all(|v| v.is_finite()) {
                        at
                    } else {
                        c.at
                    })
                }
                _ => Act::None,
            },
            TouchPhase::Cancelled if known.is_some() => {
                self.contacts.clear();
                Act::Cancel
            }
            _ => Act::None,
        }
    }

    fn start(&mut self, id: u32, at: [f64; 2]) -> Act {
        let button = self.layout.button_at(at);
        let role = if !self.playing {
            Role::Pointer
        } else if button == Some(PadKey::Start) {
            // Acts at once and leaves nothing held: the pause menu is up by the time it is let go.
            return Act::Press(PadKey::Start);
        } else if let Some(key) = button {
            Role::Button(key)
        } else if !self.layout.steers() {
            return Act::None;
        } else if self.layout.on_stick(at) {
            Role::Stick(self.layout.stick_middle(at))
        } else {
            Role::Look
        };
        // Duplicate down reports for a held button must not create more fire edges.
        if matches!(role, Role::Button(_))
            && self.contacts.iter().any(|c| c.id == id && c.role == role)
        {
            return Act::None;
        }
        // The newest finger has the role. One whose end the system never reported cannot keep it.
        self.contacts.retain(|c| c.id != id && !c.role.same(role));
        self.contacts.push(Contact {
            id,
            role,
            start: at,
            at,
            dragging: false,
        });
        match role {
            Role::Button(key) => Act::Press(key),
            Role::Pointer => Act::PointerDown(at),
            _ => Act::None,
        }
    }

    fn moved(&mut self, i: usize, at: [f64; 2]) -> Act {
        let slop = DRAG_SLOP * self.layout.unit;
        let contact = &mut self.contacts[i];
        let by = [at[0] - contact.at[0], at[1] - contact.at[1]];
        contact.at = at;
        match contact.role {
            Role::Stick(_) => Act::None,
            Role::Pointer => Act::PointerMove(at),
            Role::Look => Act::Look(by),
            Role::Button(_) if contact.dragging => Act::Look(by),
            Role::Button(_) => {
                contact.dragging = distance(contact.start, at) > slop;
                Act::None
            }
        }
    }

    /// Puts an act and what is held now into the battle's input for a seat. Without a seat there
    /// is nothing to steer.
    pub fn drive(&self, act: Act, seat: Seat, input: &mut BattleInput) {
        let Some((game, context)) = seat.filter(|_| self.active && self.playing) else {
            input.release_touch();
            return;
        };
        if input.touch.seat != Some((game, context)) {
            // Not only the pad's own state: a press no command has taken yet is the old seat's too.
            input.release_touch();
            // The battle hears of a new 2005 seat with its next command, and drops the presses made
            // until then. It hears now, before this seat's first press.
            input.set_context(context);
        }
        input.touch.occupy(game, context);
        match act {
            Act::Press(key) => {
                // A press by a second finger on a button still down is a press of its own.
                input.touch_button(key, false);
                input.touch_button(key, true);
            }
            Act::Look(by) => {
                let [x, y] = by.map(|v| v * LOOK_COUNTS / self.layout.size[1].max(1.));
                input.motion(x, y);
            }
            _ => {}
        }
        for Place(key, ..) in PLACES {
            if !self.held(key) {
                input.touch_button(key, false);
            }
        }
        let [x, y] = self
            .push()
            .map_or([0.; 2], |(_, push)| push)
            .map(|v| v as f32);
        // A pilot's left stick would steer. There the drag does, as the mouse does, and the stick
        // is the throttle and roll of the keys.
        input.touch.axes = if context == ControlContext::Starfighter {
            [0., 0., x, y]
        } else {
            [x, y, 0., 0.]
        };
    }
}

#[cfg(test)]
#[path = "touch_tests.rs"]
mod tests;
