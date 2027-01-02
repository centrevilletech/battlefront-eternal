//! Client-side 2005 hero melee combo prediction state and reconciliation against
//! the hero's own combo record (`0x0226`, kind 38, in his own datagram) when the
//! server writes it, else the shared `0x0205` display (`MeleePose`, `choked`), and
//! `0x0206` (`Throw`).
//!
//! Runs the simulation's own [`ComboMachine`] through
//! [`crate::combat::combo::step_soldier_combo_and_move_carrying`] without
//! allocating during gameplay frames.

use crate::combat::combo::{
    clip_playback_time, ButtonEventHistory, ComboButton, ComboCheckpoint, ComboMachine, ComboPosture,
    ComboState, StateId, ANIMATED_MOVE_BLEND_RATE, NO_STATE,
};
use crate::gen::{Air, Posture, Soldier};
use crate::movement::soldier::swbf2::State as Swbf2State;
use crate::units::infantry::{Controls, LifeButtons};
use crate::wire::melee::MeleePose;
use crate::wire::own_melee::OwnMelee;

const RING_LEN: usize = 128;
const RING_MASK: usize = RING_LEN - 1;
/// Maximum `eval_time` spread (seconds) within which a predicted non-looping swing
/// is treated as the same swing as the server's `0x0205` `MeleePose` and synced
/// in place instead of resetting `ButtonEventHistory`.
const SYNC_TOLERANCE_SECS: f64 = 0.08;
/// Maximum age (ticks) of a `BNS1` snapshot behind `authority_tick` to reconcile against.
const MAX_SUMMARY_LAG_TICKS: f64 = 12.0;
/// Within this many ticks the shared display's clock origin is the own record's (two entries of a
/// state are whole ticks apart).
const SAME_ORIGIN_TICKS: f64 = 1e-3;
/// The combo clock's sums kept by step count: the first ones (for a state's or a posture's own clock)
/// and the newest ones (for the times in his button history). A time older than these is read as its
/// seconds; nothing the combo compares it with is that close to it.
const RECENT_STEPS: u32 = 1024;
/// The most steps the combo clock is summed to, step by step; a longer clock (a life of more than nine
/// hours, or a hostile record) is read as its seconds.
const MAX_SUMMED_STEPS: u32 = 1 << 21;
/// One combo step's seconds: a battle tick.
const STEP: f64 = 1.0 / 60.0;
/// The combo's own time tolerance (seconds).
const CLOCK_EPS: f64 = 1e-6;

/// The battle's combo clock by step count, summed as the battle sums it (a tick's seconds added a step
/// from zero), so a time read from a count is the battle's to the last bit.
struct StepClock {
    /// The sums of the first steps, by count.
    first: Vec<f64>,
    /// The newest count summed, and the sums of the counts up to [`RECENT_STEPS`] before it (by count
    /// modulo their number).
    steps: u32,
    recent: Vec<f64>,
}

impl StepClock {
    fn new() -> Self {
        let mut first = Vec::with_capacity(RECENT_STEPS as usize);
        let mut clock = 0.0;
        for _ in 0..RECENT_STEPS {
            first.push(clock);
            clock += STEP;
        }
        Self { recent: first.clone(), first, steps: RECENT_STEPS - 1 }
    }

    /// Back to the first steps, for a clock that begins again (a new life, a tumble), without allocating.
    fn reset(&mut self) {
        self.recent.copy_from_slice(&self.first);
        self.steps = RECENT_STEPS - 1;
    }

    /// A clock that began on zero, `n` steps on (a state's or a posture's own).
    fn span(&self, n: u32) -> f64 {
        self.first.get(n as usize).copied().unwrap_or(f64::from(n) / 60.0)
    }

    /// His combo clock at step `n`.
    fn at(&mut self, n: u32) -> f64 {
        if n < RECENT_STEPS {
            return self.first[n as usize];
        }
        if n > MAX_SUMMED_STEPS || n + RECENT_STEPS <= self.steps {
            return f64::from(n) / 60.0;
        }
        let mut clock = self.recent[(self.steps % RECENT_STEPS) as usize];
        while self.steps < n {
            clock += STEP;
            self.steps += 1;
            self.recent[(self.steps % RECENT_STEPS) as usize] = clock;
        }
        self.recent[(n % RECENT_STEPS) as usize]
    }
}

/// Server-published combat facts (`0x0226`, `0x0205` and `0x0206`), supplied each frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Swbf2MeleeAuthority {
    /// Newest shared snapshot tick (`BNS1`) received so far.
    pub summary_tick: f64,
    /// Server's published melee pose (`0x0205`), if present for this life.
    pub melee: Option<MeleePose>,
    /// His own combo state from his own datagram (record kind 38, `wire::own_melee`) and the tick
    /// it stands at, his correction's. Present when the match names the record and he is a living
    /// hero with a combo machine; then his combo is restored from it at the correction's own tick,
    /// and the shared display serves only for what the record does not carry (the swing's turn).
    /// Without it, his combo reconciles against the shared display alone.
    pub own: Option<(f64, OwnMelee)>,
    /// Whether the hero is held by a Force choke (`0x0205`).
    pub choked: bool,
    /// Whether the hero's lightsaber is thrown or winding up (`0x0206`).
    pub saber_locked: bool,
}

/// Predicted hero melee pose read by character presentation, look scaling, and audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PredictedMelee {
    pub state: u16,
    pub anim_time: f64,
    pub blades_off: u8,
    pub swing_turn: f64,
    pub turn_factor: f64,
}

#[derive(Clone, Copy)]
struct ComboSnap {
    state: StateId,
    state_time: f64,
    eval_time: f64,
    anim_time: f64,
    state_origin_time: f64,
    posture_time: f64,
    grace_state: u16,
    grace_offset: f64,
    animated_move_stopped: bool,
    animated_move_blend: f64,
    gravity_target_latched: bool,
    align_stick: [f64; 2],
    deflecting: bool,
    blades_off_mask: u8,
    last_posture: ComboPosture,
    button_history: ButtonEventHistory,
}

impl ComboSnap {
    fn of(s: &ComboState) -> Self {
        Self {
            state: s.state,
            state_time: s.state_time,
            eval_time: s.eval_time,
            anim_time: s.anim_time,
            state_origin_time: s.state_origin_time,
            posture_time: s.posture_time,
            grace_state: s.grace_state,
            grace_offset: s.grace_offset,
            animated_move_stopped: s.animated_move_stopped,
            animated_move_blend: s.animated_move_blend,
            gravity_target_latched: s.gravity_target_latched,
            align_stick: s.align_stick,
            deflecting: s.deflecting,
            blades_off_mask: s.blades_off_mask,
            last_posture: s.last_posture,
            button_history: s.button_history,
        }
    }

    fn apply_to(self, dst: &mut ComboState) {
        dst.state = self.state;
        dst.state_time = self.state_time;
        dst.eval_time = self.eval_time;
        dst.anim_time = self.anim_time;
        dst.state_origin_time = self.state_origin_time;
        dst.posture_time = self.posture_time;
        dst.grace_state = self.grace_state;
        dst.grace_offset = self.grace_offset;
        dst.animated_move_stopped = self.animated_move_stopped;
        dst.animated_move_blend = self.animated_move_blend;
        dst.gravity_target_latched = self.gravity_target_latched;
        dst.align_stick = self.align_stick;
        dst.deflecting = self.deflecting;
        dst.blades_off_mask = self.blades_off_mask;
        dst.last_posture = self.last_posture;
        dst.button_history = self.button_history;
    }
}

#[derive(Clone, Copy)]
struct RingEntry {
    tick: f64,
    snap: ComboSnap,
    buttons: LifeButtons,
    swing_turn: f64,
    turn_factor: f64,
}

/// Retained per-class melee prediction owner inside [`super::ClientPrediction`].
pub(crate) struct Swbf2Melee {
    pub(crate) machine: ComboMachine,
    pub(crate) state: ComboState,
    pub(crate) buttons: LifeButtons,
    pub(crate) swing_turn: f64,
    pub(crate) turn_factor: f64,
    reconciled_summary_tick: f64,
    ring: Vec<Option<RingEntry>>,
    clock: StepClock,
}

impl Swbf2Melee {
    pub(crate) fn new(machine: ComboMachine) -> Self {
        let state = ComboState::new(&machine);
        let turn_factor = machine.active_turn_factor(&state);
        Self {
            machine,
            state,
            buttons: LifeButtons::default(),
            swing_turn: 0.0,
            turn_factor,
            reconciled_summary_tick: 0.0,
            ring: vec![None; RING_LEN],
            clock: StepClock::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn reset_for_new_session(&mut self) {
        self.state = ComboState::new(&self.machine);
        self.buttons = LifeButtons::default();
        self.swing_turn = 0.0;
        self.turn_factor = self.machine.active_turn_factor(&self.state);
        self.reconciled_summary_tick = 0.0;
        self.ring.fill(None);
        self.clock.reset();
    }

    pub(crate) fn predicted(&self) -> PredictedMelee {
        PredictedMelee {
            state: self.state.state.0,
            anim_time: self.state.anim_time,
            blades_off: self.state.blades_off_mask,
            swing_turn: self.swing_turn,
            turn_factor: self.turn_factor,
        }
    }

    pub(crate) fn record(&mut self, tick: f64) {
        if !tick.is_finite() || tick < 0.0 {
            return;
        }
        let slot = (tick as u32 as usize) & RING_MASK;
        self.ring[slot] = Some(RingEntry {
            tick,
            snap: ComboSnap::of(&self.state),
            buttons: self.buttons,
            swing_turn: self.swing_turn,
            turn_factor: self.turn_factor,
        });
    }

    fn ring_get(&self, tick: f64) -> Option<RingEntry> {
        if !tick.is_finite() || tick < 0.0 {
            return None;
        }
        let slot = (tick as u32 as usize) & RING_MASK;
        self.ring[slot].filter(|e| e.tick == tick)
    }

    fn restore_entry(&mut self, entry: RingEntry) {
        entry.snap.apply_to(&mut self.state);
        self.buttons = entry.buttons;
        self.swing_turn = entry.swing_turn;
        self.turn_factor = entry.turn_factor;
    }

    pub(crate) fn reset_for_tumble(&mut self) {
        self.state = ComboState::new(&self.machine);
        self.clock.reset();
        self.swing_turn = 0.0;
        self.turn_factor = 1.0;
    }

    /// Reconcile the predicted combo state at `authority_tick` when a new `0x82`
    /// own correction arrives, before pending commands `authority_tick + 1 ..= last`
    /// are replayed.
    pub(crate) fn reconcile(
        &mut self,
        same_life: bool,
        authority_tick: f64,
        authority: Option<Swbf2MeleeAuthority>,
        held_controls: Controls,
        soldier: &Soldier,
        move_state: &Swbf2State,
    ) {
        let record = authority.and_then(|a| a.own).filter(|(tick, _)| *tick == authority_tick).map(|(_, own)| own);
        let tumbling = move_state.tumble.is_some() || soldier.air == Some(Air::Thrown);
        if !same_life {
            self.ring.fill(None);
            self.buttons = LifeButtons::default();
            self.state = ComboState::new(&self.machine);
            self.swing_turn = 0.0;
            self.turn_factor = self.machine.active_turn_factor(&self.state);
            self.reconciled_summary_tick = 0.0;
            self.clock.reset();
            if record.is_some_and(|own| !tumbling && self.restore_record(authority_tick, own, authority)) {
                self.reconciled_summary_tick = authority_tick;
            } else if let Some(pose) = (!tumbling).then(|| authority.and_then(|a| a.melee)).flatten() {
                self.seed_from_pose(authority_tick, pose, held_controls, soldier, move_state, false);
                if let Some(auth) = authority.filter(|a| a.summary_tick <= authority_tick) {
                    self.reconciled_summary_tick = auth.summary_tick;
                }
            }
            self.record(authority_tick);
            return;
        }

        let pred_at_auth = self.ring_get(authority_tick);
        if tumbling {
            if let Some(entry) = pred_at_auth {
                self.buttons = entry.buttons;
            }
            self.reset_for_tumble();
            self.record(authority_tick);
            return;
        }

        if let Some(own) = record {
            if let Some(entry) = pred_at_auth {
                self.restore_entry(entry);
            }
            if self.restore_record(authority_tick, own, authority) {
                self.reconciled_summary_tick = authority_tick;
                self.record(authority_tick);
                return;
            }
        }

        if let Some((auth, pose)) = authority.and_then(|a| {
            (a.summary_tick > 0.0
                && a.summary_tick > self.reconciled_summary_tick
                && a.summary_tick >= authority_tick - MAX_SUMMARY_LAG_TICKS)
                .then_some(a.melee)
                .flatten()
                .map(|p| (a, p))
        }) {
            if auth.summary_tick <= authority_tick {
                self.reconciled_summary_tick = auth.summary_tick;
            }
            let check_tick = if auth.summary_tick <= authority_tick {
                auth.summary_tick
            } else if pose.origin <= authority_tick + 0.5 {
                authority_tick
            } else {
                auth.summary_tick
            };
            let direct_match = self
                .ring_get(check_tick)
                .is_some_and(|entry| pose_matches(&entry.snap, pose, check_tick));
            // If `BNS1` lags `BNO1` by 1-2 ticks right when a swing starts 1 tick late on the
            // server, the client's previous 1-2 ticks still match `pose`; keep the predicted swing
            // until the next `BNS1` confirms it instead of flickering back to idle.
            let boundary_shift = !direct_match
                && auth.summary_tick < authority_tick
                && (self.ring_get(check_tick - 1.0).is_some_and(|e| pose_matches(&e.snap, pose, check_tick))
                    || self.ring_get(check_tick - 2.0).is_some_and(|e| pose_matches(&e.snap, pose, check_tick)));

            if let Some(at_auth) = pred_at_auth.filter(|_| direct_match || boundary_shift) {
                self.restore_entry(at_auth);
                if direct_match && self.state.state.0 == pose.state {
                    let server_eval = v8math::max(0.0, (authority_tick - pose.origin) / 60.0);
                    let delta = server_eval - self.state.eval_time;
                    if v8math::abs(delta) <= SYNC_TOLERANCE_SECS && v8math::abs(delta) > 1e-4 {
                        self.state.eval_time = server_eval;
                        self.state.state_time = v8math::max(0.0, self.state.state_time + delta);
                        self.state.state_origin_time =
                            self.state.button_history.now - server_eval;
                        self.state.anim_time =
                            clip_playback_time(server_eval, pose.clip_len, pose.loop_mode);
                    }
                }
                self.record(authority_tick);
                return;
            }

            if auth.summary_tick > authority_tick && pose.origin > authority_tick + 0.5 {
                if let Some(at_auth) = pred_at_auth {
                    self.restore_entry(at_auth);
                }
                self.record(authority_tick);
                return;
            }

            if let Some(at_auth) = pred_at_auth {
                self.restore_entry(at_auth);
            }
            self.seed_from_pose(
                authority_tick,
                pose,
                held_controls,
                soldier,
                move_state,
                pred_at_auth.is_some(),
            );
            self.record(authority_tick);
            return;
        }

        if let Some(at_auth) = pred_at_auth {
            self.restore_entry(at_auth);
        }
        self.record(authority_tick);
    }

    /// Restores his combo from his own combo record (`own`) at the correction's own tick (`tick`): the server's
    /// combo there, every clock and every waiting press as the battle has them, so the replay of the commands the
    /// server has not taken goes on from where the server is. The swing's turn is the shared display's when it
    /// shows the same state from the same clock, else his prediction's at the tick. False, and nothing changed, when
    /// the record is not one of his machine at that tick.
    fn restore_record(&mut self, tick: f64, own: OwnMelee, authority: Option<Swbf2MeleeAuthority>) -> bool {
        let Some(def) = self.machine.states.get(usize::from(own.state)) else { return false };
        let (Some(now), Some(posture)) = (own.steps_at(tick), ComboPosture::from_u8(own.posture)) else { return false };
        // A carry-over from a state his machine has not is refused before the clock is read.
        if own.grace.is_some_and(|(state, _)| usize::from(state) >= self.machine.states.len()) {
            return false;
        }
        let clock = &mut self.clock;
        let Some(history) = own.history(now, |n| clock.at(n)) else { return false };
        let state_time = self.clock.span(now - own.entered);
        let (origin, eval) = match own.continued {
            Some(continued) => continued,
            None => (self.clock.at(own.entered), state_time),
        };
        // No clock a battle runs is earlier than its life's beginning or later than its clock now (within the
        // tolerance the combo's own restore allows a long life's sums).
        let tolerance = CLOCK_EPS * (1.0 + history.now / 1000.0);
        if origin < -tolerance || eval > history.now + tolerance || own.grace.is_some_and(|(_, offset)| offset > history.now + tolerance) {
            return false;
        }
        let clip_len = def.animation.and_then(|clip| self.machine.animations.get(clip.0 as usize)).map_or(0.0, |meta| meta.duration_secs);
        let origin_tick = tick - eval * 60.0;
        let turn = authority.and_then(|a| a.melee)
            .filter(|p| p.state == own.state && v8math::abs(p.origin - origin_tick) <= SAME_ORIGIN_TICKS)
            .map(|p| p.swing_turn);
        let align_stick = match turn {
            Some(turn) if v8math::abs(turn) > 1e-6 => [v8math::cos(turn), -v8math::sin(turn)],
            Some(_) => [0.0, 0.0],
            None => self.state.align_stick,
        };
        let (grace_state, grace_offset) = own.grace.unwrap_or((NO_STATE, 0.0));
        let restored = self.state.try_restore(&self.machine, ComboCheckpoint {
            state: StateId(own.state),
            state_time,
            eval_time: eval,
            anim_time: clip_playback_time(eval, clip_len, def.loop_mode),
            state_origin_time: origin,
            posture_time: self.clock.span(now - own.posture_since),
            grace_state,
            grace_offset,
            animated_move_stopped: own.animated_move_stopped,
            animated_move_blend: own.animated_move_blend,
            gravity_target_latched: own.gravity_target_latched,
            align_stick,
            deflecting: def.deflect.is_some(),
            blades_off_mask: def.turn_off_lightsaber,
            last_posture: posture,
            button_history: history,
            hit_history: self.state.hit_history,
        });
        if restored.is_err() {
            return false;
        }
        // Every button his combo holds, or has seen go down or up in this life, the server took a press or a release
        // of: it is armed, as on the server, so a level held since before his first correction of a life is held here.
        let timed = own.changed.iter().enumerate().fold(0u8, |mask, (i, &at)| mask | (u8::from(at != 0) << i));
        self.buttons.armed |= own.held | timed;
        if let Some(turn) = turn {
            self.swing_turn = turn;
        }
        self.turn_factor = self.machine.active_turn_factor(&self.state);
        true
    }

    fn seed_from_pose(
        &mut self,
        tick: f64,
        pose: MeleePose,
        held_controls: Controls,
        soldier: &Soldier,
        move_state: &Swbf2State,
        keep_clocks: bool,
    ) {
        let Some(def) = self.machine.states.get(usize::from(pose.state)) else {
            return;
        };
        let state_id = StateId(pose.state);
        let eval = v8math::max(0.0, (tick - pose.origin) / 60.0);
        let clip_len = def
            .animation
            .and_then(|clip| self.machine.animations.get(clip.0 as usize))
            .map_or(pose.clip_len, |meta| meta.duration_secs);
        let posture = body_posture(soldier, move_state);
        let prev_now = if keep_clocks { self.state.button_history.now } else { 0.0 };
        let prev_changed = if keep_clocks {
            self.state.button_history.changed_at
        } else {
            [0.0; ComboButton::COUNT]
        };
        let prev_posture_time = if keep_clocks && self.state.last_posture == posture {
            self.state.posture_time
        } else {
            0.0
        };

        let mut history = ButtonEventHistory::new();
        history.now = prev_now;
        history.changed_at = prev_changed;
        let held_mask = controls_held_mask(held_controls, self.buttons.armed);
        history.held_mask = held_mask;

        let gravity_latched = def.gravity.is_some_and(|grav| {
            if grav.impulse {
                eval > 0.0
            } else if let Some(target) = grav.velocity_target {
                if grav.scale > 0.0 {
                    soldier.velocity[1] <= target
                } else {
                    soldier.velocity[1] >= target
                }
            } else {
                false
            }
        });
        let animated_move_blend = if def.animated_move.is_some() {
            v8math::min(1.0, eval * ANIMATED_MOVE_BLEND_RATE)
        } else {
            0.0
        };
        let align_stick = if v8math::abs(pose.swing_turn) > 1e-6 {
            [v8math::cos(pose.swing_turn), -v8math::sin(pose.swing_turn)]
        } else {
            [0.0, 0.0]
        };

        self.state.state = state_id;
        self.state.state_time = eval;
        self.state.eval_time = eval;
        self.state.anim_time = clip_playback_time(eval, clip_len, def.loop_mode);
        self.state.state_origin_time = history.now - eval;
        self.state.posture_time = prev_posture_time;
        self.state.grace_state = NO_STATE;
        self.state.grace_offset = 0.0;
        self.state.animated_move_stopped = false;
        self.state.animated_move_blend = animated_move_blend;
        self.state.gravity_target_latched = gravity_latched;
        self.state.align_stick = align_stick;
        self.state.deflecting = def.deflect.is_some();
        self.state.blades_off_mask = pose.blades_off;
        self.state.last_posture = posture;
        self.state.button_history = history;
        self.swing_turn = pose.swing_turn;
        self.turn_factor = self.machine.active_turn_factor(&self.state);
    }
}

/// Whether the prediction's state at `tick` is the server's: the same state, its clock within
/// [`SYNC_TOLERANCE_SECS`]. A looping state is compared on its clock too: its time in the state rules
/// it (a 2005 guard's 20-frame minimum), not only its clip's phase.
fn pose_matches(snap: &ComboSnap, pose: MeleePose, tick: f64) -> bool {
    if snap.state.0 != pose.state {
        return false;
    }
    let server_eval = v8math::max(0.0, (tick - pose.origin) / 60.0);
    v8math::abs(snap.eval_time - server_eval) <= SYNC_TOLERANCE_SECS
}

fn body_posture(soldier: &Soldier, move_state: &Swbf2State) -> ComboPosture {
    if move_state.roll.is_some() {
        return ComboPosture::Roll;
    }
    match soldier.air {
        Some(Air::Jet) => ComboPosture::Jet,
        Some(_) => ComboPosture::Jump,
        None => match soldier.posture {
            Posture::Crouch | Posture::Prone => ComboPosture::Crouch,
            Posture::Stand => {
                if move_state.sprint_time.is_some() {
                    ComboPosture::Sprint
                } else {
                    ComboPosture::Stand
                }
            }
        },
    }
}

fn controls_held_mask(controls: Controls, armed: u8) -> u8 {
    let block = ComboButton::FireSecondary.bit();
    let held = (controls.melee_held & !block) | if controls.block { block } else { 0 };
    let valid = (1u8 << ComboButton::COUNT) - 1;
    held & armed & valid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::combo::{LoopMode, WeaponMeleeSpec, COMBO_ANIM_FPS};

    fn machine() -> ComboMachine {
        ComboMachine::from_json_value(
            &crate::test_json(r#"{"nameHash": "5d1e7a23", "states": [
                {"name": "IDLE", "children": [{"key": "Duration", "values": [0.0]}]},
                {"name": "ATTACK1", "children": [{"key": "Animation", "values": ["swing"]}, {"key": "Transition", "values": ["IDLE"]}]}
            ]}"#),
            &WeaponMeleeSpec::default(),
            COMBO_ANIM_FPS,
            |_| Some(0.5),
        )
        .unwrap()
    }

    /// The server's combo after 100 steps: in ATTACK1 since step 90, Fire pressed again on step 95 and held,
    /// that press waiting.
    fn server(machine: &ComboMachine) -> ComboState {
        let mut combo = ComboState::new(machine);
        for step in 1..=100u32 {
            let fire = ComboButton::Fire.bit();
            combo.button_history.update(STEP, if step == 95 { fire } else { 0 }, if step >= 95 { fire } else { 0 });
            combo.posture_time += STEP;
        }
        combo.state = StateId(1);
        combo.state_time = (0..10).fold(0.0, |clock, _| clock + STEP);
        combo.eval_time = combo.state_time;
        combo.state_origin_time = (0..90).fold(0.0, |clock, _| clock + STEP);
        combo.anim_time = clip_playback_time(combo.eval_time, 0.5, machine.state(StateId(1)).loop_mode);
        combo
    }

    // His combo restored from the record is the server's to the bit, every clock and the waiting press with it; a
    // display of the same state from the same clock gives its swing turn, one of another clock does not; a record
    // of a state his machine has not, or whose times come after its tick, is not taken and changes nothing.
    #[test]
    fn a_hero_combo_record_restores_the_servers_combo_to_the_bit() {
        let machine = machine();
        let server = server(&machine);
        let own = OwnMelee::of(&server, 1000.).unwrap();
        let mut melee = Swbf2Melee::new(machine.clone());
        let shown = MeleePose { state: 1, origin: 990., loop_mode: LoopMode::None, clip_len: 0.5, blades_off: 0, reaction: None, swing_turn: 0.25 };
        let authority = |melee: Option<MeleePose>| Some(Swbf2MeleeAuthority { summary_tick: 990., melee, own: None, choked: false, saber_locked: false });
        assert!(melee.restore_record(1000., own, authority(Some(MeleePose { origin: 987., ..shown }))));
        let (got, want) = (melee.state.checkpoint(), server.checkpoint());
        assert_eq!((got.state, got.state_time, got.eval_time, got.anim_time, got.state_origin_time, got.posture_time, got.last_posture),
            (want.state, want.state_time, want.eval_time, want.anim_time, want.state_origin_time, want.posture_time, want.last_posture));
        assert_eq!(got.button_history, want.button_history);
        assert_ne!(melee.buttons.armed & ComboButton::Fire.bit(), 0, "the Fire he holds is armed, as on the server");
        assert_eq!(melee.swing_turn, 0.0, "another clock's turn is not taken");
        assert!(melee.restore_record(1000., own, authority(Some(shown))));
        assert_eq!(melee.swing_turn, 0.25);
        let before = melee.state;
        assert!(!melee.restore_record(1000., OwnMelee { state: 9, ..own }, None), "a state his machine has not");
        assert!(!melee.restore_record(994., own, None), "times after the record's tick");
        assert_eq!(melee.state, before);
    }

    // The clock reads the battle's own sums from a count; a hostile record's clock (a life of years) is read as its
    // seconds at once, never summed step by step.
    #[test]
    fn the_combo_clock_reads_the_battles_sums_and_a_hostile_one_neither_hangs_nor_breaks_the_prediction() {
        let mut clock = StepClock::new();
        let summed = |n: u32| (0..n).fold(0.0, |clock, _| clock + STEP);
        for n in [0, 27, 1023, 1024, 5000, 4000, 3977] {
            assert_eq!(clock.at(n), summed(n), "step {n}");
        }
        assert_eq!(clock.at(100_000), summed(100_000));
        assert_eq!(clock.at(5000), 5000.0 / 60.0, "an old step is read as its seconds");
        assert_eq!(clock.at(u32::MAX), f64::from(u32::MAX) / 60.0);
        assert_eq!(clock.span(27), summed(27));
        let mut melee = Swbf2Melee::new(machine());
        assert!(melee.restore_record(4_000_000_000., OwnMelee::plain(1, 0, 3_999_999_990), None));
        assert_eq!(melee.state.state, StateId(1));
        // Clocks no battle runs (before his life began, a carry-over older than it) and a carry-over from a state his
        // machine has not: not taken.
        let mut melee = Swbf2Melee::new(machine());
        let fresh = OwnMelee::plain(1, 1001, 0);
        for (hostile, what) in [
            (OwnMelee { continued: Some((-1e308, 1e308)), ..fresh }, "a clock before his life began"),
            (OwnMelee { grace: Some((0, 1e308)), ..fresh }, "a carry-over older than his life"),
            (OwnMelee { grace: Some((9, 0.)), ..fresh }, "a carry-over from a state his machine has not"),
        ] {
            assert!(!melee.restore_record(1000., hostile, None), "{what}");
        }
        assert!(melee.restore_record(1000., fresh, None));
    }

    /// The server's combo standing in IDLE since his life began, `steps` steps on, Reload tapped on steps 1051 and
    /// 1052 and never used (IDLE takes no Reload).
    fn idle_with_a_tap(machine: &ComboMachine, steps: u32) -> ComboState {
        let mut combo = ComboState::new(machine);
        let reload = ComboButton::Reload.bit();
        for step in 1..=steps {
            let pressed = if step == 1051 { reload } else { 0 };
            combo.button_history.update(STEP, pressed, pressed);
            combo.state_time += STEP;
            combo.eval_time += STEP;
            combo.posture_time += STEP;
        }
        combo
    }

    // A waiting tap older than the clock's newest sums reads as the same time as its button's last edge whatever the
    // clock read last (the record's own step is read first): taken on every publication of a clean channel.
    #[test]
    fn a_record_with_an_old_waiting_tap_is_restored_on_every_publication() {
        let machine = machine();
        let mut melee = Swbf2Melee::new(machine.clone());
        for tick in [2070u32, 2073, 2076, 2079] {
            let own = OwnMelee::of(&idle_with_a_tap(&machine, tick + 1), f64::from(tick)).unwrap();
            assert_eq!(own.event_count, 2);
            assert!(melee.restore_record(f64::from(tick), own, None), "tick {tick}");
        }
    }
}
