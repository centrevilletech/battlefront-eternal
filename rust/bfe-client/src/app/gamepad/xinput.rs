//! Windows can expose a controller as both an idle raw interface and a working
//! XInput pad. A slot has to produce input before it can replace an idle device.
//! Once a path is in use the other path cannot replay its presses.
mod windows;
#[cfg(windows)]
pub(super) use windows::Windows;

use super::sony::{Change, Reader, State};
use super::{ignored, Input, Key};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const SLOTS: usize = 4;
type Ids = (u16, u16);

/// XINPUT_GAMEPAD uses positive Y for up. Convert before negating so that
/// moving fully down (-32768) is valid, and leave dead zones to the player.
fn reading(buttons: u16, triggers: [u8; 2], sticks: [i16; 4]) -> State {
    let mut held = 0;
    for (mask, key) in [
        (0x0001, Key::Up),
        (0x0002, Key::Down),
        (0x0004, Key::Left),
        (0x0008, Key::Right),
        (0x0010, Key::Start),
        (0x0020, Key::Back),
        (0x0040, Key::Ls),
        (0x0080, Key::Rs),
        (0x0100, Key::Lb),
        (0x0200, Key::Rb),
        (0x1000, Key::South),
        (0x2000, Key::East),
        (0x4000, Key::West),
        (0x8000, Key::North),
    ] {
        if buttons & mask != 0 {
            held |= 1 << key as u8;
        }
    }
    let [lx, ly, rx, ry] = sticks.map(|v| f32::from(v) / if v < 0 { 32768. } else { 32767. });
    State {
        held,
        sticks: [lx, -ly, rx, -ry],
        triggers: triggers.map(|v| f32::from(v) / 255.),
    }
}

fn permitted(ids: Option<Ids>, ignore: Option<&str>, except: Option<&str>) -> bool {
    match ids {
        Some((vendor, product)) => !ignored(ignore, except, vendor, product),
        // XInput doesn't guarantee hardware IDs. Never use an anonymous slot to
        // bypass a filter set by Steam Input or the player.
        None => [ignore, except]
            .into_iter()
            .flatten()
            .all(|list| list.trim().is_empty()),
    }
}

fn name(ids: Option<Ids>) -> &'static str {
    match ids {
        Some((0x37d7, 0x2401)) => "Flydigi Vader 5 Pro",
        Some((0x37d7, 0x2501)) => "Flydigi Apex 5",
        _ => "XInput Controller",
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    ids: Option<Ids>,
    state: State,
}

/// An idle receiver or a stick drifting at rest must never decide which pad
/// owns the seat. A first press, trigger pull or deliberate stick push can.
fn deliberate(old: State, state: State) -> bool {
    state.held & !old.held != 0
        || state
            .triggers
            .into_iter()
            .zip(old.triggers)
            .any(|(v, prev)| v >= 0.5 && prev < 0.5)
        || state
            .sticks
            .into_iter()
            .zip(old.sticks)
            .any(|(v, prev)| v.abs() > 0.55 && prev.abs() <= 0.55)
}

#[derive(Default)]
struct Slots {
    current: [Option<Sample>; SLOTS],
    active: Option<usize>,
    candidate: Option<(usize, Instant)>,
    reader: Reader,
    changes: Vec<Change>,
}

impl Slots {
    fn cancel(&mut self) {
        self.candidate = None;
        self.changes.clear();
    }

    fn update(
        &mut self,
        slot: usize,
        sample: Option<Sample>,
        available: bool,
        now: Instant,
        out: &mut VecDeque<Input>,
    ) {
        let old = std::mem::replace(&mut self.current[slot], sample);
        if let Some(active) = self.active {
            if slot == active {
                if let Some(pad) = sample {
                    self.reader.feed(&pad.state, &mut self.changes);
                } else {
                    self.reader.release(&mut self.changes);
                    self.active = None;
                }
                out.extend(self.changes.drain(..).map(Input::from));
                if sample.is_none() {
                    out.push_back(Input::Detached);
                }
            }
            return;
        }
        let Some(pad) = sample else {
            if self.candidate.is_some_and(|(id, ..)| id == slot) {
                self.cancel();
            }
            return;
        };
        if !available {
            return;
        }
        if self.candidate.is_none()
            && deliberate(old.map(|p| p.state).unwrap_or_default(), pad.state)
        {
            self.candidate = Some((slot, now));
            self.reader = Reader::default();
            // The triggers' rest is known, even when the first sample is a partial pull.
            self.reader.feed(&State::default(), &mut self.changes);
        }
        if self.candidate.is_some_and(|(id, _)| id == slot) {
            self.reader.feed(&pad.state, &mut self.changes);
        }
    }

    /// Give an existing standard controller a few Windows.Gaming.Input polls to
    /// claim its own press. Keep even a tap that ended during that interval.
    fn claim(
        &mut self,
        available: bool,
        standard: bool,
        now: Instant,
        out: &mut VecDeque<Input>,
    ) -> Option<&'static str> {
        if !available {
            self.cancel();
            return None;
        }
        let (slot, since) = self.candidate?;
        let ids = self.current[slot]?.ids;
        if standard
            && !matches!(ids, Some((0x37d7, _)))
            && now.duration_since(since) < Duration::from_millis(40)
        {
            return None;
        }
        self.candidate = None;
        self.active = Some(slot);
        if standard {
            out.push_back(Input::Detached);
        }
        out.push_back(Input::Attached);
        out.extend(self.changes.drain(..).map(Input::from));
        Some(name(ids))
    }
}

#[cfg(test)]
mod tests;
