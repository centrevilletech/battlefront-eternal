//! A 2005 hero's own combo state as a personal field in his own datagram (`BNO1`, record kind
//! 38, `OWN_MELEE`): everything his combo machine decides by, as the battle has it at the tick of
//! his own correction. The state; the combo clock (the step it began on, the step the state began
//! on, the step his posture last changed on); the carry-over a chain window past the previous
//! state's end keeps open; the animated move's blend and flags; and the button history: which
//! buttons are held, held long or tapped, when each last went down or up, and the presses, taps,
//! holds and releases still waiting, each with its step.
//!
//! His prediction restores his combo from it at the correction's own tick and replays the commands
//! the server has not taken yet, so it is the server's on every tick the server took his inputs as
//! he made them, and from the first correction after the server took a late one. Without it the
//! only combo pose he gets is the shared 20 Hz display (`0x0205`), of an earlier tick than the
//! correction whenever the two do not coincide, and without the presses the server holds.
//!
//! Every time is a count of combo steps: the combo clock adds a tick's seconds each step, so a
//! count gives the battle's own sum to the last bit, and a count stays the same number from tick
//! to tick. The record is byte-identical while nothing in the combo changes (no edge, no new state,
//! no posture change, no blend ramp), and the codec drops a field equal to the acknowledged
//! baseline's: it is on the wire only until the client has acknowledged a change.
//!
//! It never travels in the shared world snapshot (`BNS1`), never reaches watchers or other
//! players, and is written only for a living, unseated hero with a combo machine (no machine, no
//! field). Its id is the soldier's own (`melee::ID_BASE` plus the unit slot) and its generation his
//! life, so a new life is a new field. A client built without kind 38 skips it inside `BNO1` with
//! no fault; a server that does not name kind 38 never writes it, and its clients reconcile from
//! the shared display as before.

use crate::combat::combo::{ButtonEvent, ButtonEventHistory, ComboButton, ComboPosture, ComboState, MAX_BUTTON_EVENTS, NO_STATE};

/// Personal field schema: kind 38 (`0x0200 + kind`).
pub const SCHEMA: f64 = 550.;
pub const REVISION: u16 = 1;
/// The shortest record: revision, state, the clock's base tick, the state's and the posture's steps, the flags and
/// the posture, the four button masks, the mask of buttons with a time and the event count.
pub const MIN_LEN: usize = 24;
/// The longest: a continued clock, a carry-over, a blend, every button's time and a full history.
pub const MAX_LEN: usize = MIN_LEN + 16 + 10 + 8 + 4 * ComboButton::COUNT + 5 * MAX_BUTTON_EVENTS;
/// One combo step's seconds: a battle tick.
const STEP: f64 = 1.0 / 60.0;

const CONTINUED: u8 = 1;
const GRACE: u8 = 2;
const STOPPED: u8 = 4;
const LATCHED: u8 = 8;
const BLEND_FULL: u8 = 16;
const BLEND_PART: u8 = 32;
const FLAGS: u8 = 63;
const BUTTONS: u8 = (1 << ComboButton::COUNT) - 1;

/// The hero's own combo state at his correction's tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnMelee {
    /// Index of the active state in his class's combo machine.
    pub state: u16,
    /// The battle tick his combo clock took its first step on: it takes a step a tick, that tick's included, so at
    /// the record's tick it has taken that tick, plus one, less this many.
    pub base: u32,
    /// The clock's step count when the state began.
    pub entered: u32,
    /// A state that continued the previous one's clip: its clock origin and its clock at the record's tick, exactly
    /// (otherwise its clock began at zero on `entered`).
    pub continued: Option<(f64, f64)>,
    /// The posture his combo last saw (`ComboPosture`) and the step count it began on.
    pub posture: u8,
    pub posture_since: u32,
    /// The state a chain window past its end still carries over from, and the offset of its origin.
    pub grace: Option<(u16, f64)>,
    pub animated_move_stopped: bool,
    pub gravity_target_latched: bool,
    pub animated_move_blend: f64,
    /// Button masks (bit per `ComboButton`): held, held past a hold, in a double press, tapped.
    pub held: u8,
    pub hold_emitted: u8,
    pub double: u8,
    pub tap: u8,
    /// The step count of each button's last edge (zero: none since the clock began).
    pub changed: [u32; ComboButton::COUNT],
    /// The events still waiting, oldest first: button, flags, step count.
    pub events: [(u8, u8, u32); MAX_BUTTON_EVENTS],
    pub event_count: u8,
}

/// A combo time as the step count the battle took to reach it (its clock adds a tick's seconds a step).
fn steps(seconds: f64) -> Option<u32> {
    let n = jsrt::js_round(seconds * 60.0);
    (seconds.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&n)).then_some(n as u32)
}

impl OwnMelee {
    /// A record of `state` begun at step `entered` of a clock based on tick `base`, standing, nothing held or
    /// waiting, no carry-over.
    pub const fn plain(state: u16, base: u32, entered: u32) -> Self {
        Self {
            state, base, entered, continued: None, posture: 0, posture_since: 0, grace: None, animated_move_stopped: false,
            gravity_target_latched: false, animated_move_blend: 0.0, held: 0, hold_emitted: 0, double: 0, tap: 0,
            changed: [0; ComboButton::COUNT], events: [(0, 0, 0); MAX_BUTTON_EVENTS], event_count: 0,
        }
    }

    /// The record of `combo` at battle tick `tick` (after that tick's step); none when a clock is not finite or its
    /// count would come before the battle's first tick.
    pub fn of(combo: &ComboState, tick: f64) -> Option<Self> {
        let history = &combo.button_history;
        let now = steps(history.now)?;
        let base = steps(tick / 60.0)?.checked_add(1)?.checked_sub(now)?;
        let entered = now.checked_sub(steps(combo.state_time)?)?;
        let continued = (combo.eval_time.to_bits() != combo.state_time.to_bits()).then_some((combo.state_origin_time, combo.eval_time));
        let posture_since = now.checked_sub(steps(combo.posture_time)?)?;
        let mut changed = [0; ComboButton::COUNT];
        for (out, &at) in changed.iter_mut().zip(&history.changed_at) {
            *out = steps(at)?;
        }
        let mut events = [(0, 0, 0); MAX_BUTTON_EVENTS];
        for (out, e) in events.iter_mut().zip(history.events()) {
            *out = (e.button as u8, e.flags, steps(e.event_time)?);
        }
        Some(Self {
            state: combo.state.0,
            base,
            entered,
            continued,
            posture: combo.last_posture as u8,
            posture_since,
            grace: (combo.grace_state != NO_STATE).then_some((combo.grace_state, combo.grace_offset)),
            animated_move_stopped: combo.animated_move_stopped,
            gravity_target_latched: combo.gravity_target_latched,
            animated_move_blend: combo.animated_move_blend,
            held: history.held_mask,
            hold_emitted: history.hold_emitted_mask,
            double: history.double_mask,
            tap: history.tap_mask,
            changed,
            events,
            event_count: history.len() as u8,
        })
    }

    /// The record as one field's payload.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend(REVISION.to_le_bytes());
        out.extend(self.state.to_le_bytes());
        out.extend(self.base.to_le_bytes());
        out.extend(self.entered.to_le_bytes());
        out.extend(self.posture_since.to_le_bytes());
        let blend = self.animated_move_blend;
        let flags = (u8::from(self.continued.is_some()) * CONTINUED)
            | (u8::from(self.grace.is_some()) * GRACE)
            | (u8::from(self.animated_move_stopped) * STOPPED)
            | (u8::from(self.gravity_target_latched) * LATCHED)
            | (u8::from(blend == 1.0) * BLEND_FULL)
            | (u8::from(blend != 0.0 && blend != 1.0) * BLEND_PART);
        out.push(flags);
        out.push(self.posture);
        if let Some((origin, eval)) = self.continued {
            out.extend(origin.to_le_bytes());
            out.extend(eval.to_le_bytes());
        }
        if let Some((state, offset)) = self.grace {
            out.extend(state.to_le_bytes());
            out.extend(offset.to_le_bytes());
        }
        if flags & BLEND_PART != 0 {
            out.extend(blend.to_le_bytes());
        }
        out.extend([self.held, self.hold_emitted, self.double, self.tap]);
        let timed = self.changed.iter().enumerate().fold(0u8, |mask, (i, &at)| mask | u8::from(at != 0) << i);
        out.push(timed);
        for &at in self.changed.iter().filter(|&&at| at != 0) {
            out.extend(at.to_le_bytes());
        }
        out.push(self.event_count);
        for &(button, flags, at) in &self.events[..usize::from(self.event_count)] {
            out.push(button | flags << 3);
            out.extend(at.to_le_bytes());
        }
    }

    /// The record from a whole payload (revision first); none when it is not exactly one revision 1 record: its
    /// length that of its flags, masks and counts, its posture, buttons and event flags in range, its clocks finite.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut at = 0;
        let mut take = |n: usize| -> Option<&[u8]> {
            let part = bytes.get(at..at + n)?;
            at += n;
            Some(part)
        };
        let u16_at = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);
        let u32_at = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let f64_at = |b: &[u8]| f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        if u16_at(take(2)?) != REVISION {
            return None;
        }
        let state = u16_at(take(2)?);
        let (base, entered, posture_since) = (u32_at(take(4)?), u32_at(take(4)?), u32_at(take(4)?));
        let (flags, posture) = (take(1)?[0], take(1)?[0]);
        if flags & !FLAGS != 0 || flags & BLEND_FULL != 0 && flags & BLEND_PART != 0 || ComboPosture::from_u8(posture).is_none() {
            return None;
        }
        let continued = if flags & CONTINUED != 0 { Some((f64_at(take(8)?), f64_at(take(8)?))) } else { None };
        let grace = if flags & GRACE != 0 { Some((u16_at(take(2)?), f64_at(take(8)?))) } else { None };
        let animated_move_blend = if flags & BLEND_PART != 0 { f64_at(take(8)?) } else { f64::from(u8::from(flags & BLEND_FULL != 0)) };
        let masks = take(4)?;
        let (held, hold_emitted, double, tap) = (masks[0], masks[1], masks[2], masks[3]);
        let timed = take(1)?[0];
        if (held | hold_emitted | double | tap | timed) & !BUTTONS != 0 {
            return None;
        }
        let mut changed = [0; ComboButton::COUNT];
        for (i, out) in changed.iter_mut().enumerate() {
            if timed & (1 << i) != 0 {
                // A button named with a time has one (step zero is no edge, and is never sent).
                *out = u32_at(take(4)?);
                if *out == 0 {
                    return None;
                }
            }
        }
        let event_count = take(1)?[0];
        if usize::from(event_count) > MAX_BUTTON_EVENTS {
            return None;
        }
        let mut events = [(0, 0, 0); MAX_BUTTON_EVENTS];
        for out in events.iter_mut().take(usize::from(event_count)) {
            let packed = take(1)?[0];
            *out = (packed & 7, packed >> 3, u32_at(take(4)?));
            if ComboButton::from_index(usize::from(out.0)).is_none() || out.1 > ButtonEvent::FLAG_DOUBLE_HOLD_RELEASE {
                return None;
            }
        }
        // Finite clocks, a carry-over of a state, and a blend sent as a value only when it is between its ends: the one
        // form the encoder writes.
        let finite = continued.is_none_or(|(origin, eval)| origin.is_finite() && eval.is_finite() && eval >= 0.0)
            && grace.is_none_or(|(state, offset)| state != NO_STATE && offset.is_finite() && offset >= 0.0)
            && if flags & BLEND_PART != 0 { animated_move_blend > 0.0 && animated_move_blend < 1.0 } else { (0.0..=1.0).contains(&animated_move_blend) };
        (at == bytes.len() && finite).then_some(Self {
            state, base, entered, continued, posture, posture_since, grace,
            animated_move_stopped: flags & STOPPED != 0, gravity_target_latched: flags & LATCHED != 0, animated_move_blend,
            held, hold_emitted, double, tap, changed, events, event_count,
        })
    }

    /// The step count his combo clock has reached at battle tick `tick` (the record's own); none when the clock would
    /// have begun after it, or any count in the record comes after it.
    pub fn steps_at(&self, tick: f64) -> Option<u32> {
        let now = steps(tick / 60.0)?.checked_add(1)?.checked_sub(self.base)?;
        let counts = [self.entered, self.posture_since].into_iter()
            .chain(self.changed)
            .chain(self.events[..usize::from(self.event_count)].iter().map(|e| e.2));
        counts.max().is_none_or(|latest| latest <= now).then_some(now)
    }

    /// His button history, with each count read as the clock's seconds by `clock`, at the clock's step `now`. The
    /// clock is read at `now` first, so a clock that keeps only its newest sums reads every older count of the record
    /// the same way (an event and its button's last edge are one time, to the bit).
    pub fn history(&self, now: u32, mut clock: impl FnMut(u32) -> f64) -> Option<ButtonEventHistory> {
        let now = clock(now);
        let mut events = [ButtonEvent { button: ComboButton::Fire, flags: 0, event_time: 0.0 }; MAX_BUTTON_EVENTS];
        for (out, &(button, flags, at)) in events.iter_mut().zip(&self.events[..usize::from(self.event_count)]) {
            *out = ButtonEvent { button: ComboButton::from_index(usize::from(button))?, flags, event_time: clock(at) };
        }
        let mut history = ButtonEventHistory::from_parts(now, self.held, self.hold_emitted, &events[..usize::from(self.event_count)])?;
        history.double_mask = self.double;
        history.tap_mask = self.tap;
        for (out, &at) in history.changed_at.iter_mut().zip(&self.changed) {
            *out = clock(at);
        }
        Some(history)
    }
}

/// The combo clock after `n` steps as the battle sums it, a tick's seconds added a step from zero.
pub fn summed(n: u32) -> f64 {
    let mut clock = 0.0;
    for _ in 0..n {
        clock += STEP;
    }
    clock
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::combo::StateId;

    fn sample() -> ComboState {
        let mut history = ButtonEventHistory::new();
        for tick in 0..90u32 {
            let fire = ComboButton::Fire.bit();
            let block = ComboButton::FireSecondary.bit();
            let pressed = if tick == 40 || tick == 70 { fire } else { 0 } | if tick == 60 { block } else { 0 };
            let held = if (40..44).contains(&tick) || (70..90).contains(&tick) { fire } else { 0 } | if tick >= 60 { block } else { 0 };
            history.update(STEP, pressed, held);
        }
        let mut combo = ComboState { state: StateId(3), button_history: history, ..idle_combo() };
        combo.state_time = summed(12);
        combo.eval_time = combo.state_time;
        combo.state_origin_time = summed(78);
        combo.posture_time = summed(30);
        combo.last_posture = ComboPosture::Crouch;
        combo.grace_state = 2;
        combo.grace_offset = 0.4;
        combo.animated_move_blend = 0.25;
        combo
    }

    fn idle_combo() -> ComboState {
        let machine = crate::combat::combo::ComboMachine::from_json_value(
            &crate::test_json(r#"{"nameHash": "00000001", "states": [{"name": "IDLE", "children": [{"key": "Duration", "values": [0.0]}]}]}"#),
            &crate::combat::combo::WeaponMeleeSpec::default(),
            crate::combat::combo::COMBO_ANIM_FPS,
            |_| None,
        )
        .unwrap();
        ComboState::new(&machine)
    }

    #[test]
    fn a_hero_combo_record_round_trips_and_a_bad_one_is_refused() {
        let combo = sample();
        let record = OwnMelee::of(&combo, 1000.).unwrap();
        assert_eq!((record.base, record.entered, record.posture_since, record.event_count), (911, 78, 60, 6));
        let mut out = Vec::new();
        record.encode_into(&mut out);
        assert!((MIN_LEN..=MAX_LEN).contains(&out.len()));
        assert_eq!(OwnMelee::decode(&out), Some(record));
        // The history reads back to the bit on the battle's own sums.
        let now = record.steps_at(1000.).unwrap();
        assert_eq!(record.history(now, summed), Some(combo.button_history));
        let mut bad = out.clone();
        bad[0] = 2;
        assert_eq!(OwnMelee::decode(&bad), None, "another revision");
        assert_eq!(OwnMelee::decode(&out[..out.len() - 1]), None, "a byte short");
        assert_eq!(OwnMelee::decode(&[out.as_slice(), &[0]].concat()), None, "a byte long");
        bad = out.clone();
        bad[17] = 7;
        assert_eq!(OwnMelee::decode(&bad), None, "a posture past the last");
        bad = out.clone();
        bad[16] |= 64;
        assert_eq!(OwnMelee::decode(&bad), None, "an unknown flag");
        bad = out.clone();
        let count_at = out.len() - 1 - 5 * 6;
        bad[count_at] = 9;
        assert_eq!(OwnMelee::decode(&bad), None, "more events than a history holds");
        bad = out.clone();
        bad[count_at + 1] = 6;
        assert_eq!(OwnMelee::decode(&bad), None, "a button past the last");
        // Only the form the encoder writes: a carry-over names a state, a blend sent as a value is between its ends, a
        // button named with a time has one (bytes 18 to 28 the carry-over, 28 to 36 the blend, 41 to 45 Fire's time).
        bad = out.clone();
        bad[18..20].copy_from_slice(&NO_STATE.to_le_bytes());
        assert_eq!(OwnMelee::decode(&bad), None, "a carry-over of no state");
        for blend in [0.0, -0.0, 1.0] {
            bad = out.clone();
            bad[28..36].copy_from_slice(&f64::to_le_bytes(blend));
            assert_eq!(OwnMelee::decode(&bad), None, "a blend of {blend} sent as a value");
        }
        bad = out.clone();
        bad[41..45].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(OwnMelee::decode(&bad), None, "a timed button without a time");
        // A record whose counts come after its tick, or whose clock began after it, is not of that tick.
        assert_eq!(record.steps_at(990.), None);
        assert_eq!(record.steps_at(900.), None);
        // The shortest record: nothing held, nothing waiting.
        let mut short = Vec::new();
        OwnMelee::of(&idle_combo(), 0.).unwrap().encode_into(&mut short);
        assert_eq!(short.len(), MIN_LEN);
        assert_eq!(MAX_LEN, 122);
    }

    // The record stays byte-identical from tick to tick while nothing in the combo changes, its clock running on.
    #[test]
    fn a_running_state_keeps_one_record() {
        let mut combo = sample();
        combo.animated_move_blend = 1.0;
        let mut seen = Vec::new();
        for tick in 1000..1200u32 {
            let mut out = Vec::new();
            OwnMelee::of(&combo, f64::from(tick)).unwrap().encode_into(&mut out);
            seen.push(out);
            combo.button_history.update(STEP, 0, combo.button_history.held_mask);
            combo.state_time += STEP;
            combo.eval_time = combo.state_time;
            combo.posture_time += STEP;
        }
        seen.dedup();
        assert_eq!(seen.len(), 1);
    }
}
