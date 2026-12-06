//! Client-side 2005 hero melee combo prediction state and reconciliation against
//! the hero's own combo record (`0x0226`, kind 38, in his own datagram) when the
//! server writes it, else the shared `0x0205` display (`MeleePose`, `choked`), and
//! `0x0206` (`Throw`).
//!
//! Runs the simulation's own [`ComboMachine`] through
//! [`crate::combat::combo::step_soldier_combo_and_move_carrying`] without
//! allocating during gameplay frames.

use crate::combat::combo::{
    clip_playback_time, ButtonEventHistory, ComboButton, ComboMachine, ComboPosture, ComboState,
    StateId, ANIMATED_MOVE_BLEND_RATE, NO_STATE,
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
/// Within this many ticks the shared display's clock origin is the own record's (the record's is
/// rounded to 1/65,536 of a tick; two entries of a state are whole ticks apart).
const SAME_ORIGIN_TICKS: f64 = 1e-3;

/// Server-published combat facts (`0x0226`, `0x0205` and `0x0206`), supplied each frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Swbf2MeleeAuthority {
    /// Newest shared snapshot tick (`BNS1`) received so far.
    pub summary_tick: f64,
    /// Server's published melee pose (`0x0205`), if present for this life.
    pub melee: Option<MeleePose>,
    /// His own combo state from his own datagram (record kind 38, `wire::own_melee`) and the tick
    /// it stands at, his correction's. Present when the match names the record and he is a living
    /// saber hero; then his combo reconciles against it, at the correction's own tick, and the
    /// shared display serves only for what the record does not carry (the swing's turn). Without
    /// it, against the shared display alone.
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
        }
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
        let (authority, turn_known) = self.with_own_record(authority, authority_tick);
        let tumbling = move_state.tumble.is_some() || soldier.air == Some(Air::Thrown);
        if !same_life {
            self.ring.fill(None);
            self.buttons = LifeButtons::default();
            self.state = ComboState::new(&self.machine);
            self.swing_turn = 0.0;
            self.turn_factor = self.machine.active_turn_factor(&self.state);
            self.reconciled_summary_tick = 0.0;
            if let Some(pose) = (!tumbling).then(|| authority.and_then(|a| a.melee)).flatten() {
                self.seed_from_pose(authority_tick, pose, turn_known, held_controls, soldier, move_state, false);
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
                turn_known,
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

    /// The authority to reconcile against: with his own combo record of the correction's tick, the
    /// server's pose at that tick (the record's state and clock; the state's own loop, clip and
    /// blade mask; the shared display's swing turn when the display shows the same state from the
    /// same clock), as if a display of the correction's own tick had come; else as it came. Whether
    /// the pose's swing turn is the server's.
    fn with_own_record(&self, authority: Option<Swbf2MeleeAuthority>, authority_tick: f64) -> (Option<Swbf2MeleeAuthority>, bool) {
        let Some(a) = authority else { return (None, true) };
        let Some((tick, own)) = a.own.filter(|(tick, _)| *tick == authority_tick) else { return (authority, true) };
        let Some(def) = self.machine.states.get(usize::from(own.state)) else { return (authority, true) };
        let shown = a.melee.filter(|p| p.state == own.state && v8math::abs(p.origin - own.origin) <= SAME_ORIGIN_TICKS);
        let pose = shown.unwrap_or(MeleePose {
            state: own.state,
            origin: own.origin,
            loop_mode: def.loop_mode,
            clip_len: def.animation.and_then(|clip| self.machine.animations.get(clip.0 as usize)).map_or(0.0, |meta| meta.duration_secs),
            blades_off: def.turn_off_lightsaber,
            reaction: None,
            swing_turn: 0.0,
        });
        (Some(Swbf2MeleeAuthority { summary_tick: tick, melee: Some(pose), ..a }), shown.is_some())
    }

    /// Sets the combo to `pose` at `tick`. Without the server's swing turn (`turn_known` false) the
    /// swing aligns to his own stick, as his prediction last had it.
    #[allow(clippy::too_many_arguments)]
    fn seed_from_pose(
        &mut self,
        tick: f64,
        pose: MeleePose,
        turn_known: bool,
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
        let (align_stick, swing_turn) = if !turn_known {
            (self.state.align_stick, self.swing_turn)
        } else if v8math::abs(pose.swing_turn) > 1e-6 {
            ([v8math::cos(pose.swing_turn), -v8math::sin(pose.swing_turn)], pose.swing_turn)
        } else {
            ([0.0, 0.0], pose.swing_turn)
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
        self.swing_turn = swing_turn;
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
