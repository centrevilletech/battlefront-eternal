//! Battle-local prediction state, independent of the authoritative store.
//! A frame imports facts once and replays its entire command stream without
//! invoking JavaScript. Input clocks and transport keep their host lifetime.

pub mod resources;
pub mod shots;
pub mod timing;
use crate::collision::State;
use crate::combat::defs::K;
use crate::combat::weapons::{Arsenal, ShotKind};
use crate::gen::{ClientMode, ClientActorKind, Air, ClientAction as Action, ClientCommand, ClientCrowd, ClientFrame,
    ClientLook, ClientResult, ClientShot, ClientMuzzles, ClientMount, ClientHeld, Droideka, Kick, MoveInput, Posture, Soldier, UnitBody, LastGun};
use crate::movement::soldier::V3;
use crate::movement::soldier::swbf2::{body as swbf2_body, Actions as Swbf2Actions, State as Swbf2State, Step as Swbf2Step, Tuning as Swbf2Tuning};
use crate::prediction::{actors, corrections, weapons};
use crate::units::infantry::{cloak::FieldClock, stealth_field_put_away, CloakDef};
use three::clamp;

pub mod hulls;
mod recon;
mod commands;
mod hull_state;
mod hull_correction;
mod melee;
pub use melee::{PredictedMelee, Swbf2MeleeAuthority};
pub use recon::ReconShot;
#[cfg(test)]
mod swbf2_tests;
#[cfg(test)]
mod mounted_tests;

const INVALID: &str = "invalid prediction session frame";
// PredictionWindow.begin retains a continuation when its authority is too old
// to replay safely. Keep its 120-tick horizon in simulation ticks, not frames.
const LIMIT: f64 = 120.0;
const SOLDIER: u32 = ClientActorKind::Soldier as u32;
const DROIDEKA: u32 = ClientActorKind::Droideka as u32;
// The internal proven kernels predate this frame ABI. Name their commands so
// the client operation codes cannot be confused with a weapon restore or tick.
const WEAPON_CONFIGURE: u32 = 0;
const WEAPON_RESTORE: u32 = 1;
const WEAPON_STEP: u32 = 2;
const WEAPON_MOUNTED_STEP: u32 = 3;

/// World key groups, resolved by the client before the frame boundary. Separate
/// positive and negative bits retain cancellation when both keys are held.
pub const FORWARD: u32 = 1 << ClientHeld::Forward as u8;
pub const BACKWARD: u32 = 1 << ClientHeld::Backward as u8;
pub const RIGHT: u32 = 1 << ClientHeld::Right as u8;
pub const LEFT: u32 = 1 << ClientHeld::Left as u8;
pub const TURN_RIGHT: u32 = 1 << ClientHeld::TurnRight as u8;
pub const TURN_LEFT: u32 = 1 << ClientHeld::TurnLeft as u8;
pub const PRIMARY: u32 = 1 << ClientHeld::Primary as u8;
pub const SECONDARY: u32 = 1 << ClientHeld::Secondary as u8;
/// A 2005 soldier's held sprint (no 2004 command sets it).
pub const SPRINT: u32 = 1 << ClientHeld::Sprint as u8;

// CommandControls.take/axis consumed world-key groups in replayTicks. Separate
// bits preserve cancellation; consuming an action never clears a held key.
fn action(bits: u32, key: Action) -> bool { bits & (1 << key as u8) != 0 }
fn axis(bits: u32, plus: u32, minus: u32) -> f64 {
    f64::from(bits & plus != 0) - f64::from(bits & minus != 0)
}

fn movement_keys(held: u32) -> [f64; 2] {
    [axis(held, FORWARD, BACKWARD), axis(held, RIGHT, LEFT)]
}

/// The same bounded input reaches the soldier and the local turn preview.
pub fn infantry_movement(held: u32, stick: [f64; 2]) -> [f64; 2] {
    crate::players::commands::foot_movement(movement_keys(held), stick)
}

// The client describes subranges, not borrowed JavaScript arrays. Check both
// overflow and the final bound before any command may mutate the session.
fn span(words: &[f64], at: u32, count: u32, stride: usize) -> Result<&[f64], &'static str> {
    let end = (count as usize).checked_mul(stride).and_then(|n| (at as usize).checked_add(n)).ok_or(INVALID)?;
    words.get(at as usize..end).ok_or(INVALID)
}
// replayPrediction published full-precision poses at effect boundaries.
// These fixed records have no heap fields: the empty heap never allocates, and
// the retained output vectors grow only when their high-water mark increases.
fn append_record<T>(out: &mut Vec<f64>, n: usize, value: &T, put: fn(&T, &mut [f64], &mut Vec<f64>)) -> u32 {
    let at = out.len(); out.resize(at + n, 0.0); put(value, &mut out[at..], &mut Vec::new()); at as u32
}
fn append_actor(out: &mut Vec<f64>, body: &UnitBody) -> u32 {
    match body {
        UnitBody::Soldier(s) => append_record(out, Soldier::WORDS, s, Soldier::put),
        UnitBody::Droideka(d) => append_record(out, Droideka::WORDS, d, Droideka::put),
    }
}

/// One predicted 2005 soldier tick's presentation pose recorded during `swbf2_predict_frame`.
#[derive(Clone, Copy, Debug)]
pub struct Swbf2StepPose {
    pub tick: f64,
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub aim_yaw: f64,
    pub aim_pitch: f64,
    pub posture: usize,
    pub air: u8,
    pub sprint: bool,
    pub roll: Option<crate::movement::soldier::swbf2::Roll>,
    pub zoomed: bool,
}

// A correction can replay a pending press at a later simulation tick. Keep
// the original command stamp and the interval already shown for this gun.
#[derive(Clone, Copy, Default)]
struct MountedPresentation {
    through: f64,
    edge: Option<(f64, f64)>,
}

// PredictionWindow, InfantryPrediction and WeaponPrediction had separate JS
// owners. Their continuation state now shares this battle-local lifetime; none
// of these vectors or actor/arsenal rows belongs to the authoritative world.
// Input/output and notice storage retain capacity across corrections and lives.
#[derive(Default)]
pub struct ClientPrediction {
    pub input: Vec<f64>,
    pub output: Vec<f64>,
    command_rows: Vec<f64>,
    actor: actors::Session,
    arsenal: weapons::Session,
    online_spread: bool,
    hull: Option<hulls::Session>,
    recon: Option<recon::Session>,
    kind: u32,
    configured: bool,
    life: Option<[f64; 4]>,
    authority_tick: f64,
    tick: f64,
    sequence: f64,
    held: u32,
    foot_axes: [f64; 2],
    presented: f64,
    // Each mounted trigger can fire independently, even on the same tick.
    mounted_presented: [MountedPresentation; 2],
    mounted_life: Option<[f64; 5]>,
    flags: Vec<u8>,
    barrels: Vec<u32>,
    correction: Vec<u8>,
    // The crowd as this replay has pushed it: the world moves both bodies of
    // a contact apart, so the other one must give way here too.
    crowd: Vec<f64>,
    notices: Vec<f64>,
    before: Vec<f64>,
    /// A 2005 soldier's class tuning and the replay's copy of his energy,
    /// sprint and roll; restored from the soldier body 0x82 with the rest of the body.
    swbf2: Option<(Swbf2Tuning, Swbf2State)>,
    /// Optional 2005 hero melee combo machine and reconciliation history.
    swbf2_melee: Option<Box<melee::Swbf2Melee>>,
    /// Last acknowledged held 2005 controls at `authority_tick` supplied for the current frame.
    swbf2_frame_held_controls: crate::units::infantry::Controls,
    /// Running held 2005 controls carried across continuation frames.
    swbf2_controls_held: crate::units::infantry::Controls,
    /// Per-command 2005 controls aligned 1-to-1 with `commands` in the current frame.
    swbf2_cmd_controls: Vec<crate::units::infantry::Controls>,
    /// Server-published `0x0205`/`0x0206` combat facts for zero-wire-change reconciliation.
    swbf2_authority: Option<Swbf2MeleeAuthority>,
    /// The player holds Endurance's bonus (his published tally): his energy comes back as the
    /// authority's does, 1.5 times as fast.
    swbf2_endurance: bool,
    swbf2_steps: Vec<Swbf2StepPose>,
    /// His class's stealth field, if it has one.
    swbf2_stealth: Option<CloakDef>,
    /// That field as replayed so far: restored with each correction, then
    /// stepped as the authority steps it.
    swbf2_stealth_clock: FieldClock,
}

impl ClientPrediction {
    /// InfantryPrediction / DroidekaPrediction constructors resolved class
    /// clips once per body. Load them here, never while pending ticks replay.
    pub fn configure_actor(&mut self, input: &[f64]) -> Result<(), &'static str> {
        self.configure_actor_for_family(input, self.actor.family())
    }

    pub fn configure_actor_for_family(&mut self, input: &[f64], family: bfe_family::GameFamily) -> Result<(), &'static str> {
        commands::reserve(&mut self.command_rows);
        self.kind = match input.first() { Some(n) if *n == f64::from(SOLDIER) => SOLDIER, Some(n) if *n == f64::from(DROIDEKA) => DROIDEKA, _ => return Err(INVALID) };
        self.actor.configure_for_family(input, family)?;
        self.configured = true; self.life = None;
        if let Some(h) = &mut self.hull { h.reset(); }
        self.swbf2 = None;
        self.swbf2_stealth = None;
        self.swbf2_melee = None;
        self.swbf2_authority = None;
        self.swbf2_frame_held_controls = Default::default();
        self.swbf2_controls_held = Default::default();
        self.swbf2_steps.clear();
        self.arsenal.soldier_abilities = false;
        Ok(())
    }
    /// A 2005 soldier's class tuning, after `configure_actor_for_family`.
    /// Its corrections then carry the soldier body 0x82 and its replay steps the 2005 profile.
    pub fn configure_swbf2(&mut self, tuning: Swbf2Tuning) -> Result<(), &'static str> {
        if self.kind != SOLDIER || self.actor.family() != bfe_family::GameFamily::Swbf2 { return Err(INVALID); }
        tuning.validate().map_err(|e| e.message())?;
        self.swbf2 = Some((tuning, Swbf2State::new(&tuning)));
        self.swbf2_stealth = None;
        self.swbf2_melee = None;
        self.swbf2_authority = None;
        self.swbf2_frame_held_controls = Default::default();
        self.swbf2_controls_held = Default::default();
        self.swbf2_steps.clear();
        self.arsenal.soldier_abilities = true;
        self.life = None;
        Ok(())
    }
    /// Whether the player holds Endurance's bonus, from his own row of the published players'
    /// stats; the replay then steps his energy as the authority does.
    pub fn set_swbf2_endurance(&mut self, held: bool) {
        self.swbf2_endurance = held;
    }
    /// The stealth field of the player's class, after `configure_swbf2`. Whether
    /// it is on and how far along come with each correction, on its device.
    pub fn set_swbf2_stealth(&mut self, field: Option<CloakDef>) {
        self.swbf2_stealth = field;
    }
    /// Install (or clear) the active 2005 class's melee [`crate::combat::combo::ComboMachine`]
    /// so own-hero swings, lunges, stick locks, and jump slams are predicted through the
    /// simulation's own combo step.
    pub fn configure_swbf2_melee(&mut self, machine: Option<crate::combat::combo::ComboMachine>) {
        self.swbf2_melee = machine.map(|m| Box::new(melee::Swbf2Melee::new(m)));
        self.swbf2_authority = None;
        self.life = None;
    }

    /// Reset a configured 2005 melee prediction session for a fresh run while
    /// retaining its allocated command, collision, combo-machine and clock storage.
    #[cfg(test)]
    pub(crate) fn reset_swbf2_melee_session(&mut self, tuning: Swbf2Tuning) {
        self.input.clear();
        self.output.clear();
        self.command_rows.clear();
        self.actor.unit = Default::default();
        self.actor.combat = Default::default();
        self.actor.configure_for_family(&[0.0], bfe_family::GameFamily::Swbf2).unwrap();
        self.arsenal.input.clear();
        self.arsenal.output.clear();
        self.arsenal.weapons.clear();
        self.arsenal.selected = [0.0; 2];
        self.arsenal.zoom = 0.0;
        self.arsenal.soldier_abilities = true;
        self.arsenal.online_tick = None;
        self.arsenal.pending = [false; 2];
        self.arsenal.stealth_pressed = false;
        self.arsenal.shots.clear();
        self.online_spread = false;
        self.life = None;
        self.authority_tick = 0.0;
        self.tick = 0.0;
        self.sequence = 0.0;
        self.held = 0;
        self.foot_axes = [0.0; 2];
        self.presented = 0.0;
        self.mounted_presented = [MountedPresentation::default(); 2];
        self.mounted_life = None;
        self.flags.clear();
        self.barrels.clear();
        self.correction.clear();
        self.crowd.clear();
        self.notices.clear();
        self.before.clear();
        self.swbf2 = Some((tuning, Swbf2State::new(&tuning)));
        if let Some(melee) = self.swbf2_melee.as_deref_mut() {
            melee.reset_for_new_session();
        }
        self.swbf2_frame_held_controls = Default::default();
        self.swbf2_controls_held = Default::default();
        self.swbf2_cmd_controls.clear();
        self.swbf2_authority = None;
        self.swbf2_endurance = false;
        self.swbf2_steps.clear();
        self.swbf2_stealth = None;
        self.swbf2_stealth_clock = FieldClock::default();
    }
    /// Draw local scatter for unseeded 2005 infantry bolts while waiting for an online launch.
    pub fn set_online_spread(&mut self, online: bool) { self.online_spread = online; }

    /// Supply per-command 2005 soldier controls (aligned with `commands`) and the newest
    /// published `0x0205`/`0x0206` authority facts before calling `predict_session`.
    pub fn set_swbf2_frame_inputs(
        &mut self,
        held: crate::units::infantry::Controls,
        commands: &[crate::units::infantry::Controls],
        authority: Option<Swbf2MeleeAuthority>,
    ) {
        self.swbf2_frame_held_controls = held_controls_only(held);
        self.swbf2_cmd_controls.clear();
        self.swbf2_cmd_controls.extend_from_slice(commands);
        self.swbf2_authority = authority;
    }
    /// The replay's current 2005 movement state (energy for the HUD).
    pub fn swbf2_state(&self) -> Option<&Swbf2State> { self.swbf2.as_ref().map(|(_, state)| state) }
    /// Predicted 2005 soldier tick poses from the last `swbf2_predict_frame` call.
    pub fn swbf2_steps(&self) -> &[Swbf2StepPose] { &self.swbf2_steps }
    /// Predicted 2005 weapon rows and selected slots from the last replay.
    pub fn swbf2_weapons(&self) -> (&[crate::gen::Weapon], [f64; 2]) {
        (&self.arsenal.weapons, self.arsenal.selected)
    }
    /// The replay's current predicted 2005 hero melee pose, if a melee class is configured.
    pub fn swbf2_melee(&self) -> Option<PredictedMelee> {
        self.swbf2_melee.as_deref().map(melee::Swbf2Melee::predicted)
    }
    /// The yaw multiplier the next look of the replayed 2005 soldier gets: his class's row for the state
    /// he is in (a thrown, tumbling or sliding one turns at the tumble row, the stand-up is a lock),
    /// times any active melee combo's turn factor. None for a 2004 soldier, a droideka, or before any correction.
    pub fn swbf2_look_scale(&self) -> Option<f64> {
        let (tuning, state) = self.swbf2.as_ref()?;
        let UnitBody::Soldier(s) = &self.actor.unit.soldier else { return None };
        let combo_turn = match self.swbf2_melee.as_deref() {
            Some(melee) if state.tumble.is_none() => melee.turn_factor,
            _ => 1.0,
        };
        Some(crate::units::infantry::look_turn_scale(
            tuning.turn_scales(),
            s.posture,
            s.air,
            state.sprint_time.is_some(),
            state.roll.is_some(),
            state.is_tumble_look(),
            combo_turn,
        ))
    }
    // WeaponPrediction.begin resolved the arsenal's definitions before ticks.
    // Loading the same IDs here lets the proven weapon kernel keep its class
    // handles instead of rebuilding a property tree for each replayed shot.
    pub fn configure_weapon(&mut self, input: &[f64]) -> Result<(), &'static str> {
        self.arsenal.input.clear(); self.arsenal.input.extend_from_slice(input);
        self.arsenal.run(WEAPON_CONFIGURE)
    }
    // Droideka.nextVisualGun needs every gun's barrel count, not rendered
    // muzzle transforms. Keep that immutable topology with the private body.
    pub fn configure_muzzles(&mut self, input: &[f64]) -> Result<(), &'static str> {
        if input.len() < ClientMuzzles::WORDS { return Err(INVALID); }
        self.barrels = ClientMuzzles::take(input, &input[ClientMuzzles::WORDS..]).barrels;
        Ok(())
    }
    // PredictionWindow.reset discards eligibility, not the allocated body or
    // weapon tables. A later frame must restore its authority checkpoint.
    pub fn reset(&mut self) { self.life = None; self.mounted_life = None; self.swbf2_steps.clear(); if let Some(h) = &mut self.hull { h.reset(); } }

    /// Body tables finish admission after private class sessions are born.
    /// Refresh their retained query reservations before any pending frame.
    pub fn prepare_native_collision(&mut self,state:&mut State){if let Some(hull)=&mut self.hull{hull.prepare_native_collision(state);}}
    /// Native display packs the existing private hull publication directly
    /// into its one generated frame, beside pending commands and wire bytes.
    pub fn native_hull_frame(&self,words:&mut Vec<f64>,schema:u32,level:f64)->Result<u32,&'static str>{self.hull.as_ref().ok_or(INVALID)?.native_frame(words,schema,level)}
    /// Native admission uses Weapon::create for the definition's exact initial
    /// checkpoint, including player spread and nullable override defaults.
    pub fn initial_weapon(&self, id: crate::store::DefId) -> Option<crate::gen::Weapon> {
        if !self.arsenal.defs.has(id) { return None; }
        let mut weapon = crate::gen::Weapon::create(id, &self.arsenal.defs, true);
        weapon.prepare_melee(self.arsenal.defs.class(id));
        Some(weapon)
    }
    /// A native join knows its maximum command and arsenal budgets before it
    /// opens the socket. Reserve restore and result banks at that cold boundary.
    pub fn reserve_native(&mut self, bodies: usize, weapons: usize) {
        self.output.reserve(32768); self.before.reserve(4096);
        self.flags.reserve(bodies); self.correction.reserve(2200);
        self.notices.reserve(16384); self.barrels.reserve(128); self.crowd.reserve(1024 * ClientCrowd::WORDS);
        self.swbf2_cmd_controls.reserve(128);
        self.swbf2_steps.reserve(128);
        self.arsenal.reserve_native(weapons);
    }

    /// Cold snapshot-body bindings belong to the private query environment.
    pub fn bind_native_collider(&mut self,body:u32,collider:crate::vehicles::native::Collider){if let Some(hull)=&mut self.hull{hull.bind_native_collider(body,collider);}}
    /// Cold map admission seals private infantry gather storage too.
    pub fn prepare_actor_collision(&mut self,state:&State,world:u32){self.actor.reserve_collision(state,world as usize);}
    /// predictionVehicle construction for native hosts and synthetic fixtures.
    /// The caller transfers a private owner, never an authoritative pool row.
    /// The installed hull's flight environment, replaced when the match's
    /// authority names its ceiling.
    pub fn set_hull_environment(&mut self, environment: crate::flight::Environment) {
        if let Some(hull) = &mut self.hull { hull.set_environment(environment); }
    }
    pub fn install_hull(&mut self, owner: hulls::Session) {
        commands::reserve(&mut self.command_rows);
        self.hull = Some(owner); self.life = None; self.configured = true;
    }

    // Recon has its own bounded mutable context, while collision geometry
    // stays in this module's shared world. Setup never installs authority.
    pub fn configure_recon(&mut self, words: &[f64], family: bfe_family::GameFamily) -> Result<(), &'static str> {
        commands::reserve(&mut self.command_rows);
        self.recon = Some(recon::Session::new(words, family)?);
        self.configured = true;
        self.output.reserve(4096);
        Ok(())
    }

    /// The battlefield's water cells, which lift a droid over them. Their
    /// level comes with every frame (`ClientReconState::water_level`).
    pub fn set_recon_water(&mut self, water: Option<crate::vehicles::native::Water>) {
        if let Some(recon) = &mut self.recon {
            recon.set_water(water);
        }
    }

    /// Shots of the last `ClientMode::Recon` replay that no earlier replay
    /// of this droid returned: each round comes back once, however often
    /// corrections move the press that fires it.
    pub fn recon_shots(&self) -> &[ReconShot] {
        self.recon.as_ref().map_or(&[], recon::Session::shots)
    }

    /// Initial weapon state for one of the configured recon droid's weapons.
    pub fn recon_initial_weapon(&self, id: crate::store::DefId) -> Option<crate::gen::Weapon> {
        self.recon.as_ref()?.initial_weapon(id)
    }

    /// replayPrediction: continuation selection, correction restore,
    /// replayTicks ordering, look, movement, crowd push, kick and weapons.
    pub fn predict_session(&mut self, words: &[f64], collision: &mut State) -> Result<(), &'static str> {
        if !self.configured || words.len() < ClientFrame::WORDS { return Err(INVALID); }
        let frame = ClientFrame::take(words, &[]);
        // A 2005 soldier steps with his class's tuning or not at all.
        if frame.mode == ClientMode::Actor && !frame.dead && self.kind == SOLDIER
            && self.actor.family() == bfe_family::GameFamily::Swbf2 && self.swbf2.is_none() {
            return Err(crate::movement::ProfileError::MissingStep.message());
        }
        if frame.merge_commands {
            let mut rows=std::mem::take(&mut self.command_rows);
            let merged=commands::assemble(words,&frame,&mut rows);
            let answer=match merged {Ok(())=>self.predict_frame(&frame,words,&rows,collision),Err(error)=>Err(error)};
            self.command_rows=rows;return answer;
        }
        let rows=span(words,frame.commands_at,frame.commands_count,ClientCommand::WORDS)?;
        self.predict_frame(&frame,words,rows,collision)
    }
    fn predict_frame(&mut self,frame:&ClientFrame,words:&[f64],commands:&[f64],collision:&mut State)->Result<(),&'static str>{
        if self.swbf2.is_none() {
            self.released_predict_frame(frame, words, commands, collision)
        } else {
            self.swbf2_predict_frame(frame, words, commands, collision)
        }
    }
    fn released_predict_frame(&mut self,frame:&ClientFrame,words:&[f64],commands:&[f64],collision:&mut State)->Result<(),&'static str>{
        self.swbf2_steps.clear();
        if frame.mode == ClientMode::Recon {
            // Recon restores its full checkpoint every frame. Invalidating the
            // other continuations here avoids a separate host reset crossing.
            self.life=None;if let Some(h)=&mut self.hull{h.reset();}
            return self.recon.as_mut().ok_or(INVALID)?.predict(frame, words, commands, collision, &mut self.output);
        }
        if !frame.authority_tick.is_finite() || frame.authority_tick.fract() != 0.0
            || !frame.ignored.is_finite() || frame.ignored < -1.0 || frame.ignored.fract() != 0.0 { return Err(INVALID); }
        // MountedWeaponPrediction.predict shares weapon replay, but has no
        // infantry body, collision flags or actor continuation to restore.
        if frame.mode == ClientMode::Mounted { self.life = None; return self.predict_mounted(frame, words, commands, None, None); }
        if frame.mode == ClientMode::Hull {
            self.life = None;
            // predictVehicle completed movement/targeting before the old
            // mounted timer replay. Publish both from this private owner.
            self.output.clear(); self.output.resize(ClientResult::WORDS, 0.0);
            let mut result = ClientResult::default();
            let hull = self.hull.as_mut().ok_or(INVALID)?;
            hull.predict(frame, words, commands, collision, &mut result, &mut self.output)?;
            let lock = hull.flight_lock();
            return self.predict_mounted(frame, words, commands, Some(result), lock);
        }
        let crowd = span(words, frame.crowd_at, frame.crowd_count, ClientCrowd::WORDS)?;
        let flags = span(words, frame.flags_at, frame.flags_count, 1)?;
        if collision.worlds.get(frame.world as usize).map(|w| w.order.len()) != Some(flags.len()) { return Err(INVALID); }
        // Validate the full input before advancing any retained state.
        for row in commands.chunks_exact(ClientCommand::WORDS) {
            let c = ClientCommand::take(row, &[]);
            if !c.tick.is_finite() || c.tick.fract() != 0.0 { return Err(INVALID); }
            span(words, c.look_at, c.look_count, ClientLook::WORDS)?;
        }
        self.flags.clear();
        for &flag in flags { if flag != 0.0 && flag != 1.0 { return Err(INVALID); } self.flags.push(flag as u8); }
        // PredictionWindow.begin keys the continuation by battle, unit, life
        // and body/arsenal source. Reused unit IDs cannot inherit an old life.
        // Kept quirk: the same authority, or one over 120 ticks behind our
        // continuation, keeps the private state instead of rewinding it.
        let life = [frame.epoch, frame.identity, frame.generation, frame.source];
        let same_life = self.life == Some(life);
        let continued = same_life && (frame.authority_tick == self.authority_tick || frame.authority_tick < self.tick - LIMIT);
        if frame.dead { self.life = None; self.output.clear(); return Ok(()); }
        // A fresh authority brings the others' places with it; a kept
        // continuation keeps the places it has pushed them to.
        if !continued || self.crowd.len() != crowd.len() { self.crowd.clear(); self.crowd.extend_from_slice(crowd); }
        // restorePrediction restored the compact body and arsenal together.
        // The generated body row supplies prerequisites; correction bytes own
        // the exact solver fields and reset local interpolation/look history.
        if !continued {
            let row = span(words, frame.actor_at, frame.actor_words, 1)?;
            self.actor.unit.soldier = match self.kind {
                SOLDIER if row.len() == Soldier::WORDS => UnitBody::Soldier(Soldier::take(row, &[])),
                DROIDEKA if row.len() == Droideka::WORDS => UnitBody::Droideka(Droideka::take(row, &[])),
                _ => return Err(INVALID),
            };
            // The frame packs four little-endian correction bytes per f64.
            // Ignore padding in its final word; the wire checkpoint itself is
            // unchanged, including optional settled, dive, shield and gun data.
            self.correction.clear();
            for &word in span(words, frame.correction_at, frame.correction_bytes.div_ceil(4), 1)? {
                if !word.is_finite() || word < 0.0 || word > u32::MAX as f64 || word.fract() != 0.0 { return Err(INVALID); }
                for byte in (word as u32).to_le_bytes() {
                    if self.correction.len() < frame.correction_bytes as usize { self.correction.push(byte); }
                }
            }
            restore(&mut self.actor.unit.soldier, &self.correction)?;
            self.actor.combat.kick = Kick { rate: frame.kick[0], hold: frame.kick[1], offset: frame.kick[2] };
            self.arsenal.input.clear();
            self.arsenal.input.extend_from_slice(span(words, frame.weapons_at, frame.weapons_words, 1)?);
            self.arsenal.run(WEAPON_RESTORE)?;
            self.tick = frame.authority_tick; self.held = frame.held;
            self.foot_axes = frame.foot_axes;
            self.sequence = 0.0;
        }
        // WeaponPrediction.presentedThrough prevents duplicated cosmetics
        // after rollback. Authority may consume or reject a predicted shot,
        // but restoring an old checkpoint must never show that shot twice.
        if !same_life { self.presented = frame.authority_tick; }
        self.presented = self.presented.max(frame.authority_tick).max(frame.presented_through);
        self.life = Some(life); self.authority_tick = frame.authority_tick;
        // Cosmetic admission is a client-frame fact. Replaying ticks cannot
        // call the renderer or ask JavaScript to admit a predicted projectile.
        // The resulting notice keeps the exact tick, press and barrel identity.
        let mut cosmetic_slots = frame.cosmetic_slots;
        let from = self.tick;
        let after = if continued { self.sequence } else { -1.0 };
        let mut last = from;
        let mut mine = false;
        let mut checkpoint_held = self.held;
        for row in commands.chunks_exact(ClientCommand::WORDS) {
            let c = ClientCommand::take(row, &[]);
            if c.sequence <= after { continue; }
            // PredictionWindow.save takes the final pending sequence, even
            // when it belongs to another generation.
            self.sequence = c.sequence;
            checkpoint_held = c.held;
            if c.generation == frame.generation { mine = true; last = last.max(c.tick); }
        }
        // replayTicks still ran one tick when all this life's pending inputs
        // were rolled back to the starting tick. Preserve that unusual case:
        // held keys and weapon timers still advance without a fresh command.
        if mine && last == from { last = from + 1.0; }
        let mut index = 0;
        let mut mouse_scale = frame.mouse_scale;
        let mut invert = frame.invert;
        self.notices.clear(); self.before.clear();
        let mut result = ClientResult { tick: from, continued, sequence: self.sequence, held: self.held, ..ClientResult::default() };
        let mut tick = from + 1.0;
        // replayTicks visits ticks at 1/60 in pending-command order. The
        // actor kernel retains the movement solver's two 1/120 substeps.
        // No eligibility, body, weapon or collision callback crosses to JS.
        while mine && tick <= last {
            // CommandControls.accept keeps the last sent held state, while
            // action edges accumulate across every command consumed here.
            // A late or unsent command therefore is not interchangeable with
            // dropping that command from the block.
            let start = index;
            let mut actions = 0;
            let mut counts = [0u32; 2];
            let mut ids = [0.0; 2];
            let mut press_sequences = [0.0; 2];
            let mut tick_sequence = 0.0;
            while index < commands.len() / ClientCommand::WORDS {
                let at = index * ClientCommand::WORDS;
                let c = ClientCommand::take(&commands[at..], &[]);
                if c.sequence <= after { index += 1; continue; }
                if c.tick > tick { break; }
                index += 1;
                if c.generation != frame.generation { continue; }
                actions |= c.actions;
                // predictedPress rejects collapsed same-channel taps as a
                // unique cosmetic identity. Keep both the count and final ID;
                // a single press's sequence seeds the authoritative fire cycle.
                for (channel, (n, id)) in [(c.primary_count, c.primary_id), (c.secondary_count, c.secondary_id)].into_iter().enumerate() {
                    counts[channel] = counts[channel].saturating_add(n); if n != 0 { ids[channel] = id; press_sequences[channel] = c.sequence; }
                }
                if c.tick == tick && tick_sequence == 0.0 { tick_sequence = c.sequence; }
                if c.sent {
                    self.held = c.held;
                    self.foot_axes = c.foot_axes;
                    if c.has_mouse_scale { mouse_scale = c.mouse_scale; }
                    invert = c.invert.unwrap_or(invert);
                }
            }
            // presentation.beforeStep previously saved the pose just before
            // the last replayed tick. Save its notice index too, so JS can
            // restore that endpoint between earlier and final-tick effects.
            if tick == last {
                append_actor(&mut self.before, &self.actor.unit.soldier);
                let actor_words = if self.kind == SOLDIER { Soldier::WORDS } else { Droideka::WORDS };
                result.before_shot = (self.notices.len() / (ClientShot::WORDS + actor_words)) as u32;
            }
            let yaw_before = self.actor.unit.aim_yaw();
            // replayPrediction applied look before controls and
            // movement. Its current weapon zoom scales each raw mouse count;
            // clamping or summing those counts in another order changes aim.
            let zoom = self.zoom();
            for row in commands[start * ClientCommand::WORDS..index * ClientCommand::WORDS].chunks_exact(ClientCommand::WORDS) {
                let c = ClientCommand::take(row, &[]);
                if c.sequence <= after || c.generation != frame.generation || !c.sent { continue; }
                for row in span(words, c.look_at, c.look_count, ClientLook::WORDS)?.chunks_exact(ClientLook::WORDS) {
                    let look = ClientLook::take(row, &[]);
                    let x = clamp(look.x, -10000.0, 10000.0) / zoom;
                    let y = clamp(look.y, -10000.0, 10000.0) / zoom;
                    let scale = v8math::min(mouse_scale, 2.0);
                    match &mut self.actor.unit.soldier {
                        UnitBody::Soldier(s) => s.look_raw(x, y, scale, invert),
                        UnitBody::Droideka(d) => d.look(x, y, scale, invert),
                    }
                }
            }
            let look_yaw = self.actor.unit.aim_yaw() - yaw_before;
            let jump = action(actions, Action::Jump);
            let [forward, right] = if self.kind == SOLDIER {
                infantry_movement(self.held, self.foot_axes)
            } else {
                movement_keys(self.held)
            };
            self.actor.unit.input = MoveInput { forward, right, turn: axis(self.held, TURN_RIGHT, TURN_LEFT),
                jump, crouch: action(actions, Action::Crouch),
                prone: action(actions, Action::Prone), r#use: action(actions, Action::Use), ..MoveInput::default() };
            // DroidekaPrediction.step used its own roll/shield eligibility;
            // InfantryPrediction.step used the pre-movement air/dive/lock.
            // Keep those facts from the same tick, before either body moves.
            let (airborne, dive, lock) = match &self.actor.unit.soldier {
                UnitBody::Soldier(s) => (s.air.is_some_and(|a| a != Air::Jet), s.dive != 0.0, s.lock),
                UnitBody::Droideka(_) => (false, false, 0.0),
            };
            self.actor.step(collision, frame.world as usize, frame.ignored as i64, &self.flags,
                1.0 / 60.0, (0.0, V3::ZERO, false), frame.movement, frame.shield,
                frame.underwater, action(actions, Action::FireSecondary), airborne, dive, lock, None)?;
            // separatePredictedSoldier ran after movement and before weapons.
            // Only this private body moves; remote actors are frozen facts for
            // the client frame, regardless of how many pending ticks replay.
            separate(&mut self.actor.unit.soldier, frame.identity, &mut self.crowd);
            if !action(actions, Action::FirePrimary) { counts[0] = 0; }
            if !action(actions, Action::FireSecondary) { counts[1] = 0; }
            self.released_step_weapons(frame, actions, forward, right, counts, ids)?;
            // WeaponPrediction.step delivered notices after timer/ammo state
            // advanced. Capture their pose here; presentation may later reject
            // a cosmetic, but cannot change this session's simulated arsenal.
            if tick > self.presented {
                for shot in &self.arsenal.shots {
                    let w = &self.arsenal.weapons[shot.weapon as usize];
                    let channel = w.channel(&self.arsenal.defs) as usize;
                    if channel > 1 { continue; }
                    // Collapsed same-channel taps (several presses in the
                    // commands this tick consumed, as slow frames stamp
                    // together) have no unique press identity: the round
                    // still draws ahead as held fire, claimed by its tick,
                    // instead of not drawing ahead at all.
                    let pressed = counts[channel] == 1 && action(actions, if channel == 0 { Action::FirePrimary } else { Action::FireSecondary });
                    let mut notice = ClientShot { tick, weapon: shot.weapon, level: w.level, button: channel as u32,
                        sequence: if pressed { press_sequences[channel] } else { tick_sequence },
                        press: if pressed { ids[channel] } else { 0.0 }, held: !pressed, ..ClientShot::default() };
                    // Keep the existing onPredictedShot kind codes and their
                    // payloads. Repairs and melee transitions have identity
                    // too, even though they do not create an ordinary round.
                    match shot.kind {
                        ShotKind::Round { yaw, pitch, charge, target_id, target_generation, .. } => {
                            notice.yaw = yaw; notice.pitch = pitch; notice.charge = charge;
                            notice.target = target_id; notice.target_generation = target_generation;
                        }
                        ShotKind::Repair => notice.kind = 1,
                        ShotKind::MeleeStart { swing } => { notice.kind = 2; notice.swing = swing; }
                        ShotKind::MeleeHit => notice.kind = 3,
                        ShotKind::MeleeEnd => notice.kind = 4,
                    }
                    if cosmetic_slots > 0 && w.level(self.arsenal.defs.class(w.def)).cosmetic_round {
                        cosmetic_slots -= 1;
                        if let UnitBody::Droideka(d) = &mut self.actor.unit.soldier {
                            // nextVisualGun: cosmetic admission is a
                            // frame fact; the shared checkpoint owns the cursor.
                            let guns = self.barrels.len() as f64;
                            if guns != 0.0 {
                                let index = d.gun % guns;
                                let barrels = self.barrels[index as usize].max(1) as f64;
                                let selected = LastGun { index, barrel: (d.gun / guns).floor() % barrels };
                                d.gun = (d.gun + 1.0) % (guns * 2.0);
                                d.last_gun = Some(selected.clone()); notice.visual_gun = Some(selected);
                            }
                        }
                    }
                    notice.actor_at = ClientShot::WORDS as u32;
                    append_record(&mut self.notices, ClientShot::WORDS, &notice, ClientShot::put);
                    append_actor(&mut self.notices, &self.actor.unit.soldier);
                }
            }
            // replayPrediction clamped pitch after weapon replay.
            // Moving the clamp earlier changes a boundary-angle shot's aim.
            // Likewise, only a fresh replay supplies the correction probe pose.
            self.presented = self.presented.max(tick);
            match &mut self.actor.unit.soldier {
                UnitBody::Soldier(s) => { let [lo, hi] = s.pitch_range(); s.aim_pitch = clamp(s.aim_pitch, lo, hi); }
                UnitBody::Droideka(d) => { let [lo, hi] = d.pitch_range(); d.aim_pitch = clamp(d.aim_pitch, lo, hi); }
            }
            if !continued && tick == frame.check_tick { result.check_found = true; result.check_position = { let p = self.actor.unit.position(); [p.x, p.y, p.z] }; }
            if tick == last { result.look_yaw = look_yaw; }
            self.tick = tick; result.ticks += 1; tick += 1.0;
        }
        // PredictionWindow.save and WeaponPrediction.checkpoint publish one
        // final continuation, including the final command's held state. The
        // before-pose and shot poses are presentation data in the same block.
        self.output.clear(); self.output.resize(ClientResult::WORDS, 0.0);
        self.held = checkpoint_held;
        result.tick = self.tick; result.held = self.held;
        result.actor_at = append_actor(&mut self.output, &self.actor.unit.soldier);
        result.actor_words = match self.kind { SOLDIER => Soldier::WORDS, _ => Droideka::WORDS } as u32;
        result.before_at = self.output.len() as u32; self.output.extend_from_slice(&self.before);
        capture(&self.actor.unit.soldier, &mut self.correction)?;
        result.correction_at = self.output.len() as u32; result.correction_bytes = self.correction.len() as u32;
        // Four unchanged correction bytes per numeric word, with zero padding.
        // This avoids widening each byte to eight bytes at the phase boundary.
        for bytes in self.correction.chunks(4) {
            let mut packed = [0u8; 4]; packed[..bytes.len()].copy_from_slice(bytes);
            self.output.push(u32::from_le_bytes(packed) as f64);
        }
        // The final arsenal is the exact continuation, including seeded salvo
        // cursors, while the compact checkpoint keeps the existing wire format.
        result.weapons_at = self.output.len() as u32;
        self.output.extend_from_slice(&self.arsenal.output);
        result.weapons_words = self.arsenal.output.len() as u32;
        result.shots_at = self.output.len() as u32;
        result.shots_count = (self.notices.len() / (ClientShot::WORDS + result.actor_words as usize)) as u32;
        // Copying into one retained vector makes the returned block stable
        // until the next frame. JS need not cross once per effect or weapon.
        self.output.extend_from_slice(&self.notices);
        let kick = &self.actor.combat.kick; result.kick = [kick.rate, kick.hold, kick.offset];
        result.put(&mut self.output, &mut Vec::new());
        Ok(())
    }
    fn record_swbf2_step(&mut self, tick: f64) {
        let zoomed = self.zoom() > 1.0;
        let (UnitBody::Soldier(s), Some((_, state))) = (&self.actor.unit.soldier, &self.swbf2) else {
            return;
        };
        self.swbf2_steps.push(Swbf2StepPose {
            tick,
            position: s.position,
            velocity: s.velocity,
            aim_yaw: s.aim_yaw,
            aim_pitch: s.aim_pitch,
            posture: s.posture as usize,
            air: s.air.map_or(0, |a| a as u8 + 1),
            sprint: state.sprint_time.is_some(),
            roll: state.roll,
            zoomed,
        });
    }

    fn swbf2_predict_frame(&mut self,frame:&ClientFrame,words:&[f64],commands:&[f64],collision:&mut State)->Result<(),&'static str>{
        self.swbf2_steps.clear();
        if frame.mode == ClientMode::Recon {
            self.life=None;if let Some(h)=&mut self.hull{h.reset();}
            return self.recon.as_mut().ok_or(INVALID)?.predict(frame, words, commands, collision, &mut self.output);
        }
        if !frame.authority_tick.is_finite() || frame.authority_tick.fract() != 0.0
            || !frame.ignored.is_finite() || frame.ignored < -1.0 || frame.ignored.fract() != 0.0 { return Err(INVALID); }
        if frame.mode == ClientMode::Mounted { self.life = None; return self.predict_mounted(frame, words, commands, None, None); }
        if frame.mode == ClientMode::Hull {
            self.life = None;
            self.output.clear(); self.output.resize(ClientResult::WORDS, 0.0);
            let mut result = ClientResult::default();
            let hull = self.hull.as_mut().ok_or(INVALID)?;
            hull.predict(frame, words, commands, collision, &mut result, &mut self.output)?;
            let lock = hull.flight_lock();
            return self.predict_mounted(frame, words, commands, Some(result), lock);
        }
        let crowd = span(words, frame.crowd_at, frame.crowd_count, ClientCrowd::WORDS)?;
        let flags = span(words, frame.flags_at, frame.flags_count, 1)?;
        if collision.worlds.get(frame.world as usize).map(|w| w.order.len()) != Some(flags.len()) { return Err(INVALID); }
        for row in commands.chunks_exact(ClientCommand::WORDS) {
            let c = ClientCommand::take(row, &[]);
            if !c.tick.is_finite() || c.tick.fract() != 0.0 { return Err(INVALID); }
            span(words, c.look_at, c.look_count, ClientLook::WORDS)?;
        }
        self.flags.clear();
        for &flag in flags { if flag != 0.0 && flag != 1.0 { return Err(INVALID); } self.flags.push(flag as u8); }
        let life = [frame.epoch, frame.identity, frame.generation, frame.source];
        let same_life = self.life == Some(life);
        let continued = same_life && (frame.authority_tick == self.authority_tick || frame.authority_tick < self.tick - LIMIT);
        if frame.dead { self.life = None; self.output.clear(); return Ok(()); }
        if !continued || self.crowd.len() != crowd.len() { self.crowd.clear(); self.crowd.extend_from_slice(crowd); }
        if !continued {
            let row = span(words, frame.actor_at, frame.actor_words, 1)?;
            self.actor.unit.soldier = match self.kind {
                SOLDIER if row.len() == Soldier::WORDS => UnitBody::Soldier(Soldier::take(row, &[])),
                DROIDEKA if row.len() == Droideka::WORDS => UnitBody::Droideka(Droideka::take(row, &[])),
                _ => return Err(INVALID),
            };
            self.correction.clear();
            for &word in span(words, frame.correction_at, frame.correction_bytes.div_ceil(4), 1)? {
                if !word.is_finite() || word < 0.0 || word > u32::MAX as f64 || word.fract() != 0.0 { return Err(INVALID); }
                for byte in (word as u32).to_le_bytes() {
                    if self.correction.len() < frame.correction_bytes as usize { self.correction.push(byte); }
                }
            }
            let swbf2 = self.swbf2.as_mut().expect("swbf2 prediction state");
            let waiting = restore_swbf2(&mut self.actor.unit.soldier, &self.correction, swbf2)?;
            self.swbf2_controls_held = self.swbf2_frame_held_controls;
            if let (Some(melee), UnitBody::Soldier(s)) = (self.swbf2_melee.as_deref_mut(), &self.actor.unit.soldier) {
                melee.reconcile(
                    same_life,
                    frame.authority_tick,
                    self.swbf2_authority,
                    self.swbf2_controls_held,
                    s,
                    &swbf2.1,
                );
            }
            self.actor.combat.kick = Kick { rate: frame.kick[0], hold: frame.kick[1], offset: frame.kick[2] };
            self.arsenal.input.clear();
            self.arsenal.input.extend_from_slice(span(words, frame.weapons_at, frame.weapons_words, 1)?);
            self.arsenal.run(WEAPON_RESTORE)?;
            // The authority's waiting presses at that tick, beside its weapons.
            self.arsenal.pending = waiting;
            if self.swbf2_stealth.is_some() {
                self.swbf2_stealth_clock = FieldClock::restore(&self.arsenal.weapons, &self.arsenal.defs);
            }
            self.tick = frame.authority_tick; self.held = frame.held;
            self.foot_axes = frame.foot_axes;
            self.sequence = 0.0;
        }
        if !same_life { self.presented = frame.authority_tick; }
        self.presented = self.presented.max(frame.authority_tick).max(frame.presented_through);
        self.life = Some(life); self.authority_tick = frame.authority_tick;
        let mut cosmetic_slots = frame.cosmetic_slots;
        let from = self.tick;
        let after = if continued { self.sequence } else { -1.0 };
        let mut last = from;
        let mut mine = false;
        let mut checkpoint_held = self.held;
        let mut checkpoint_controls = self.swbf2_controls_held;
        let has_cmd_controls = self.swbf2_cmd_controls.len() == commands.len() / ClientCommand::WORDS;
        for (cmd_idx, row) in commands.chunks_exact(ClientCommand::WORDS).enumerate() {
            let c = ClientCommand::take(row, &[]);
            if c.sequence <= after { continue; }
            self.sequence = c.sequence;
            checkpoint_held = c.held;
            if has_cmd_controls {
                checkpoint_controls = held_controls_only(self.swbf2_cmd_controls[cmd_idx]);
                if c.held & (1 << ClientHeld::Primary as u32) == 0 {
                    checkpoint_controls.melee_held &= !crate::combat::combo::ComboButton::Fire.bit();
                }
            }
            if c.generation == frame.generation { mine = true; last = last.max(c.tick); }
        }
        if mine && last == from { last = from + 1.0; }
        let mut index = 0;
        let mut mouse_scale = frame.mouse_scale;
        let mut invert = frame.invert;
        self.notices.clear(); self.before.clear();
        let mut result = ClientResult { tick: from, continued, sequence: self.sequence, held: self.held, ..ClientResult::default() };
        if !continued && frame.check_tick == frame.authority_tick {
            result.check_found = true;
            result.check_position = { let p = self.actor.unit.position(); [p.x, p.y, p.z] };
        }
        self.record_swbf2_step(from);
        let mut tick = from + 1.0;
        while mine && tick <= last {
            let start = index;
            let mut actions = 0;
            let mut counts = [0u32; 2];
            let mut ids = [0.0; 2];
            let mut press_sequences = [0.0; 2];
            let mut tick_sequence = 0.0;
            let mut tick_controls = held_controls_only(self.swbf2_controls_held);
            while index < commands.len() / ClientCommand::WORDS {
                let cmd_idx = index;
                let at = cmd_idx * ClientCommand::WORDS;
                let c = ClientCommand::take(&commands[at..], &[]);
                if c.sequence <= after { index += 1; continue; }
                if c.tick > tick { break; }
                index += 1;
                if c.generation != frame.generation { continue; }
                actions |= c.actions;
                for (channel, (n, id)) in [(c.primary_count, c.primary_id), (c.secondary_count, c.secondary_id)].into_iter().enumerate() {
                    counts[channel] = counts[channel].saturating_add(n); if n != 0 { ids[channel] = id; press_sequences[channel] = c.sequence; }
                }
                if c.tick == tick && tick_sequence == 0.0 { tick_sequence = c.sequence; }
                if has_cmd_controls {
                    let cc = self.swbf2_cmd_controls[cmd_idx];
                    tick_controls.roll |= cc.roll;
                    tick_controls.block_pressed |= cc.block_pressed;
                    tick_controls.lock_pressed |= cc.lock_pressed;
                    tick_controls.melee_pressed |= cc.melee_pressed;
                    tick_controls.offhand_pressed |= cc.offhand_pressed;
                    if c.sent {
                        let mut held_c = held_controls_only(cc);
                        tick_controls.sprint = held_c.sprint;
                        tick_controls.block = held_c.block;
                        tick_controls.hold_to_block = held_c.hold_to_block;
                        tick_controls.melee_held = held_c.melee_held;
                        // A single-tick click leaves Primary up on the held bitmap, so subsequent
                        // idle gap ticks must not keep Fire latched.
                        if c.held & (1 << ClientHeld::Primary as u32) == 0 {
                            held_c.melee_held &= !crate::combat::combo::ComboButton::Fire.bit();
                        }
                        self.swbf2_controls_held = held_c;
                    }
                }
                if c.sent {
                    self.held = c.held;
                    self.foot_axes = c.foot_axes;
                    if c.has_mouse_scale { mouse_scale = c.mouse_scale; }
                    invert = c.invert.unwrap_or(invert);
                }
            }
            if !has_cmd_controls {
                tick_controls.sprint = self.held & SPRINT != 0;
                tick_controls.roll = action(actions, Action::Roll);
            }
            if tick == last {
                append_actor(&mut self.before, &self.actor.unit.soldier);
                let actor_words = if self.kind == SOLDIER { Soldier::WORDS } else { Droideka::WORDS };
                result.before_shot = (self.notices.len() / (ClientShot::WORDS + actor_words)) as u32;
            }
            let yaw_before = self.actor.unit.aim_yaw();
            let zoom = self.zoom();
            // The authority turns a 2005 soldier's look by the class's row for the state he is in as the
            // tick begins (`look_turn_scale`); the state is the one replayed so far.
            let turn_scale = self.swbf2_look_scale();
            for row in commands[start * ClientCommand::WORDS..index * ClientCommand::WORDS].chunks_exact(ClientCommand::WORDS) {
                let c = ClientCommand::take(row, &[]);
                if c.sequence <= after || c.generation != frame.generation || !c.sent { continue; }
                for row in span(words, c.look_at, c.look_count, ClientLook::WORDS)?.chunks_exact(ClientLook::WORDS) {
                    let look = ClientLook::take(row, &[]);
                    let x = clamp(look.x, -10000.0, 10000.0) / zoom;
                    let y = clamp(look.y, -10000.0, 10000.0) / zoom;
                    let scale = v8math::min(mouse_scale, 2.0);
                    match &mut self.actor.unit.soldier {
                        UnitBody::Soldier(s) => match turn_scale {
                            Some(turn) => s.look_raw_scaled(x, y, scale, invert, turn),
                            None => s.look_raw(x, y, scale, invert),
                        },
                        UnitBody::Droideka(d) => d.look(x, y, scale, invert),
                    }
                }
            }
            let look_yaw = self.actor.unit.aim_yaw() - yaw_before;
            let [forward, right] = infantry_movement(self.held, self.foot_axes);
            self.actor.unit.input = MoveInput { forward, right, turn: axis(self.held, TURN_RIGHT, TURN_LEFT),
                jump: action(actions, Action::Jump), crouch: action(actions, Action::Crouch),
                prone: false, r#use: action(actions, Action::Use), ..MoveInput::default() };
            let (airborne, dive, lock) = match &self.actor.unit.soldier {
                UnitBody::Soldier(s) => (s.air.is_some_and(|a| a != Air::Jet), s.dive != 0.0, s.lock),
                UnitBody::Droideka(_) => (false, false, 0.0),
            };
            // A 2005 soldier: the held sprint, roll, and (for melee heroes) combo controls,
            // run through the exact same movement and combo step as the authority.
            let (tuning, state) = self.swbf2.as_mut().expect("swbf2 prediction state");
            let tuning = &tuning.with_endurance(self.swbf2_endurance);
            if let UnitBody::Soldier(s) = &self.actor.unit.soldier {
                state.end_windows_the_body_left(crate::units::soldier::body_facts(s));
            }
            let tumbling = state.tumble.is_some()
                || matches!(&self.actor.unit.soldier, UnitBody::Soldier(s) if s.air == Some(Air::Thrown));
            let choked = !tumbling && self.swbf2_authority.is_some_and(|a| a.choked);
            if tumbling {
                self.actor.unit.input.forward = 0.0;
                self.actor.unit.input.right = 0.0;
                self.actor.unit.input.turn = 0.0;
                self.actor.unit.input.pitch = 0.0;
                self.actor.unit.input.jump = false;
                self.actor.unit.input.crouch = false;
                self.actor.unit.input.prone = false;
                tick_controls = crate::units::infantry::Controls::default();
                if let Some(melee) = self.swbf2_melee.as_deref_mut() {
                    melee.reset_for_tumble();
                }
            } else if choked {
                self.actor.unit.input.forward = 0.0;
                self.actor.unit.input.right = 0.0;
                self.actor.unit.input.jump = false;
                self.actor.unit.input.crouch = false;
                tick_controls = crate::units::infantry::Controls {
                    hold_to_block: tick_controls.hold_to_block,
                    ..crate::units::infantry::Controls::default()
                };
            }
            let can_fire = if self.kind == SOLDIER && !tumbling && self.swbf2_melee.is_some() {
                let melee = self.swbf2_melee.as_deref_mut().expect("checked");
                let base = crate::units::soldier::profile_input(&self.actor.unit.input, true);
                let mut cmd = melee.buttons.input(tick_controls, base.forward, base.right);
                if self.swbf2_authority.is_some_and(|a| a.saber_locked) {
                    let fire = crate::combat::combo::ComboButton::Fire.bit()
                        | crate::combat::combo::ComboButton::FireSecondary.bit();
                    cmd.buttons_held &= !fire;
                    cmd.buttons_pressed &= !fire;
                }
                let actions_swbf2 = Swbf2Actions {
                    sprint: tick_controls.sprint,
                    roll: tick_controls.roll,
                    ai: false,
                };
                let (out, permission) = self.actor.step_swbf2_combo(
                    collision,
                    actors::ComboStep {
                        world: frame.world as usize,
                        ignored: frame.ignored as i32,
                        flags: &self.flags,
                        dt: 1.0 / 60.0,
                        machine: &melee.machine,
                        combo_input: &cmd,
                        tuning,
                        actions: actions_swbf2,
                        carrying: false,
                    },
                    &mut melee.state,
                    state,
                )?;
                melee.swing_turn = out.swing_turn;
                melee.turn_factor = melee.machine.active_turn_factor(&melee.state);
                melee.record(tick);
                permission
            } else {
                use crate::combat::shared_rules::{fire_ends_sprint, weapons_busy};
                let fire_suppresses_sprint = self.swbf2_melee.is_none()
                    && fire_ends_sprint([self.held & PRIMARY != 0, self.held & SECONDARY != 0],
                        [action(actions, Action::FirePrimary), action(actions, Action::FireSecondary)],
                        weapons_busy(&self.arsenal.weapons));
                let sprint = tick_controls.sprint && !fire_suppresses_sprint;
                let swbf2 = Some(Swbf2Step {
                    // The predicted soldier is the player's own: a player's turn rows, never a bot's.
                    actions: Swbf2Actions { sprint, roll: tick_controls.roll, ai: false },
                    tuning, state, override_: None });
                let permission = self.actor.step(collision, frame.world as usize, frame.ignored as i64, &self.flags,
                    1.0 / 60.0, (0.0, V3::ZERO, false), frame.movement, frame.shield,
                    frame.underwater, action(actions, Action::FireSecondary), airborne, dive, lock, swbf2)?;
                if let Some(melee) = self.swbf2_melee.as_deref_mut() {
                    melee.record(tick);
                }
                permission
            };
            // A 2005 soldier's completed movement tick decides whether his
            // firearms may fire in it, as on the authority.
            let fire_refused = !can_fire;
            // Nor may he start a reload in a landing's lock, as on the authority.
            let lock_after = match &self.actor.unit.soldier { UnitBody::Soldier(s) => s.lock, UnitBody::Droideka(_) => 0.0 };
            let reload_refused = !crate::units::infantry::reload_allowed(lock > 0.0, lock_after);
            separate(&mut self.actor.unit.soldier, frame.identity, &mut self.crowd);
            if !action(actions, Action::FirePrimary) { counts[0] = 0; }
            if !action(actions, Action::FireSecondary) { counts[1] = 0; }
            self.arsenal.online_tick = self.online_spread.then_some(tick);
            self.swbf2_step_weapons(frame, actions, forward, right, counts, ids, fire_refused, reload_refused)?;
            // His stealth field after his weapons, as the authority's pass runs
            // after his combat: this tick's press, then whether another primary
            // has been in hand too long, then the stamina it uses.
            if let Some(def) = self.swbf2_stealth {
                let (_, state) = self.swbf2.as_mut().expect("swbf2 prediction state");
                let clock = &mut self.swbf2_stealth_clock;
                if tumbling || choked {
                    *clock = FieldClock::default();
                } else {
                    let pressed = self.arsenal.stealth_pressed;
                    let overheated = pressed && self.arsenal.stealth_device().is_some_and(|w| w.overheated);
                    let away = clock.active && stealth_field_put_away(&self.arsenal.weapons, self.arsenal.selected, &self.arsenal.defs);
                    clock.tick(&def, 1. / 60., pressed, overheated, away, state, tuning);
                }
                clock.publish(&mut self.arsenal.weapons, &self.arsenal.defs);
            }
            if tick > self.presented {
                for shot in &self.arsenal.shots {
                    let w = &self.arsenal.weapons[shot.weapon as usize];
                    let channel = w.channel(&self.arsenal.defs) as usize;
                    if channel > 1 { continue; }
                    // Collapsed same-channel taps (several presses in the
                    // commands this tick consumed, as slow frames stamp
                    // together) have no unique press identity: the round
                    // still draws ahead as held fire, claimed by its tick,
                    // instead of not drawing ahead at all.
                    let pressed = counts[channel] == 1 && action(actions, if channel == 0 { Action::FirePrimary } else { Action::FireSecondary });
                    let mut notice = ClientShot { tick, weapon: shot.weapon, level: w.level, button: channel as u32,
                        sequence: if pressed { press_sequences[channel] } else { tick_sequence },
                        press: if pressed { ids[channel] } else { 0.0 }, held: !pressed, ..ClientShot::default() };
                    match shot.kind {
                        ShotKind::Round { yaw, pitch, charge, target_id, target_generation, .. } => {
                            notice.yaw = yaw; notice.pitch = pitch; notice.charge = charge;
                            notice.target = target_id; notice.target_generation = target_generation;
                        }
                        ShotKind::Repair => notice.kind = 1,
                        ShotKind::MeleeStart { swing } => { notice.kind = 2; notice.swing = swing; }
                        ShotKind::MeleeHit => notice.kind = 3,
                        ShotKind::MeleeEnd => notice.kind = 4,
                    }
                    if cosmetic_slots > 0 && w.level(self.arsenal.defs.class(w.def)).cosmetic_round {
                        cosmetic_slots -= 1;
                        if let UnitBody::Droideka(d) = &mut self.actor.unit.soldier {
                            let guns = self.barrels.len() as f64;
                            if guns != 0.0 {
                                let index = d.gun % guns;
                                let barrels = self.barrels[index as usize].max(1) as f64;
                                let selected = LastGun { index, barrel: (d.gun / guns).floor() % barrels };
                                d.gun = (d.gun + 1.0) % (guns * 2.0);
                                d.last_gun = Some(selected.clone()); notice.visual_gun = Some(selected);
                            }
                        }
                    }
                    notice.actor_at = ClientShot::WORDS as u32;
                    append_record(&mut self.notices, ClientShot::WORDS, &notice, ClientShot::put);
                    append_actor(&mut self.notices, &self.actor.unit.soldier);
                }
            }
            self.presented = self.presented.max(tick);
            match &mut self.actor.unit.soldier {
                UnitBody::Soldier(s) => { let [lo, hi] = s.pitch_range(); s.aim_pitch = clamp(s.aim_pitch, lo, hi); }
                UnitBody::Droideka(d) => { let [lo, hi] = d.pitch_range(); d.aim_pitch = clamp(d.aim_pitch, lo, hi); }
            }
            if !continued && tick == frame.check_tick { result.check_found = true; result.check_position = { let p = self.actor.unit.position(); [p.x, p.y, p.z] }; }
            if tick == last { result.look_yaw = look_yaw; }
            self.record_swbf2_step(tick);
            self.tick = tick; result.ticks += 1; tick += 1.0;
        }
        self.output.clear(); self.output.resize(ClientResult::WORDS, 0.0);
        self.held = checkpoint_held;
        self.swbf2_controls_held = checkpoint_controls;
        result.tick = self.tick; result.held = self.held;
        result.actor_at = append_actor(&mut self.output, &self.actor.unit.soldier);
        result.actor_words = match self.kind { SOLDIER => Soldier::WORDS, _ => Droideka::WORDS } as u32;
        result.before_at = self.output.len() as u32; self.output.extend_from_slice(&self.before);
        let (_, state) = self.swbf2.as_ref().expect("swbf2 prediction state");
        capture_swbf2(&self.actor.unit.soldier, &mut self.correction, state, self.arsenal.pending)?;
        result.correction_at = self.output.len() as u32; result.correction_bytes = self.correction.len() as u32;
        for bytes in self.correction.chunks(4) {
            let mut packed = [0u8; 4]; packed[..bytes.len()].copy_from_slice(bytes);
            self.output.push(u32::from_le_bytes(packed) as f64);
        }
        // The field runs after the arsenal writes its rows. Include its final
        // clock in the predicted weapon just as in the next correction.
        if self.swbf2_stealth.is_some() { self.arsenal.write(); }
        result.weapons_at = self.output.len() as u32;
        self.output.extend_from_slice(&self.arsenal.output);
        result.weapons_words = self.arsenal.output.len() as u32;
        result.shots_at = self.output.len() as u32;
        result.shots_count = (self.notices.len() / (ClientShot::WORDS + result.actor_words as usize)) as u32;
        self.output.extend_from_slice(&self.notices);
        let kick = &self.actor.combat.kick; result.kick = [kick.rate, kick.hold, kick.offset];
        result.put(&mut self.output, &mut Vec::new());
        Ok(())
    }

    /// MountedWeaponPrediction.predict: replay timers, ammunition, heat and
    /// barrel progression without emitting authoritative rounds or callbacks.
    fn predict_mounted(&mut self, frame: &ClientFrame, words: &[f64], commands:&[f64], existing: Option<ClientResult>, flight_lock: Option<crate::flight::state::Lock>) -> Result<(), &'static str> {
        let mounts = span(words, frame.mounts_at, frame.mounts_count, ClientMount::WORDS)?;
        self.arsenal.input.clear();
        self.arsenal.input.extend_from_slice(span(words, frame.weapons_at, frame.weapons_words, 1)?);
        self.arsenal.run(WEAPON_RESTORE)?;
        // The mounted checkpoint has at most two slots. Its barrel cursors
        // follow the generated weapon rows and selection/zoom tail.
        let count = self.arsenal.weapons.len();
        if count != frame.mounts_count as usize || count > 2 { return Err(INVALID); }
        let at = crate::gen::ClientWeapons::WORDS + count * crate::gen::Weapon::WORDS + crate::gen::ClientArsenalTail::WORDS;
        let mut barrels = [0.; 2];
        barrels[..count].copy_from_slice(self.arsenal.input.get(at..at + count).ok_or(INVALID)?);
        // updateFlightTarget formerly wrote the clone's shared weapon array.
        // Keep those predicted HUD/lock fields on the borrowed weapon view;
        // the authoritative arsenal is restored after presentation as usual.
        if let Some(lock) = flight_lock {
            for w in &mut self.arsenal.weapons {
                w.lock_target_id = lock.target_id; w.lock_generation = lock.generation;
                w.lock_elapsed = lock.elapsed; w.lock_complete = lock.complete;
            }
        }
        // The host changes source with the mount lease (kind, entity life
        // and seat). A new occupant or gun starts its own notice history.
        let mounted_life = [frame.epoch, frame.identity, frame.generation, frame.source, f64::from(frame.mode == ClientMode::Hull)];
        if self.mounted_life != Some(mounted_life) {
            self.mounted_life = Some(mounted_life);
            self.mounted_presented = [MountedPresentation::default(); 2];
        }
        for shown in &mut self.mounted_presented {
            shown.through = v8math::max(shown.through, frame.authority_tick);
        }
        self.notices.clear();
        let mut last = frame.authority_tick;
        let mut mine = false;
        for row in commands.chunks_exact(ClientCommand::WORDS) {
            let c = ClientCommand::take(row, &[]);
            if c.generation == frame.generation { mine = true; last = last.max(c.tick); }
        }
        // Late input still needs one step to apply its edges. An idle step
        // has no claim on the next live tick, nor can it extend held fire.
        let synthetic = mine && last == frame.authority_tick;
        if synthetic { last += 1.0; }
        let mut latest_edges = self.mounted_presented.map(|shown| shown.edge);
        let mut held = frame.held;
        let mut index = 0;
        let mut result = ClientResult { tick: frame.authority_tick, ..ClientResult::default() };
        let mut tick = frame.authority_tick + 1.0;
        while mine && tick <= last {
            let mut actions = 0;
            let mut edges = [None; 2];
            while index < commands.len() / ClientCommand::WORDS {
                let c = ClientCommand::take(&commands[index * ClientCommand::WORDS..], &[]);
                if c.tick > tick { break; }
                index += 1;
                if c.generation != frame.generation { continue; }
                actions |= c.actions;
                for (slot, (button, bit)) in [(Action::FirePrimary, PRIMARY), (Action::FireSecondary, SECONDARY)].into_iter().enumerate() {
                    // A release folded into a still-pending press must keep
                    // that press's identity when a correction moves it.
                    let changed = c.sent && (held ^ c.held) & bit != 0;
                    if action(c.actions, button) || (changed && (c.held & bit != 0 || edges[slot].is_none())) {
                        edges[slot] = Some((c.tick, c.sequence));
                        // A cooldown can defer the first round past its press.
                        if edges[slot] > latest_edges[slot] { latest_edges[slot] = edges[slot]; }
                    }
                }
                if c.sent { held = c.held; }
            }
            // Vehicle.fireSeat uses two channels and freezes a tow-held gun.
            // Advance-enabled entries alone change barrel cursors; takeoff
            // eligibility was already decided once by the client's mount owner.
            self.arsenal.input.clear(); self.arsenal.input.push(frame.mounts_count as f64);
            for (i, row) in mounts.chunks_exact(ClientMount::WORDS).enumerate() {
                let m = ClientMount::take(row, &[]);
                let pressed = action(actions, if i == 0 { Action::FirePrimary } else { Action::FireSecondary });
                self.arsenal.input.extend([i as f64, i as f64, f64::from(m.advance), f64::from(m.tow),
                    f64::from(pressed), f64::from(held & if i == 0 { PRIMARY } else { SECONDARY } != 0),
                    f64::from(action(actions, Action::Reload))]);
            }
            self.arsenal.run(WEAPON_MOUNTED_STEP)?;
            // Decide against the state before this tick so every round of
            // a multi-projectile shot keeps its own muzzle and spread.
            let previous = self.mounted_presented;
            for shot in &self.arsenal.shots {
                let slot = shot.weapon as usize;
                let barrel = barrels[slot];
                if ClientMount::take(&mounts[slot * ClientMount::WORDS..], &[]).advance {
                    barrels[slot] += 1.;
                }
                let edge = edges[slot];
                if tick <= previous[slot].through || (synthetic && edge.is_none())
                    || (edge.is_some() && edge <= previous[slot].edge) {
                    continue;
                }
                // Firing admission assigns an absent or null definition
                // channel from its seat slot. A missing JS number would
                // otherwise cast to zero, misattributing secondary bolts.
                let w = &self.arsenal.weapons[slot];
                let authored = self.arsenal.defs.class(w.def).base().get(K::Channel);
                let channel = if authored.is_nullish() { slot as f64 } else { authored.num() };
                if channel != 0. && channel != 1. { continue; }
                self.mounted_presented[slot] = MountedPresentation { through: tick, edge: latest_edges[slot] };
                let mut notice = ClientShot { tick, weapon: shot.weapon, level: w.level, button: channel as u32,
                    visual_gun: Some(LastGun { index: slot as f64, barrel }),
                    sequence: tick, press: 0.0, held: true, ..ClientShot::default() };
                match shot.kind {
                    ShotKind::Round { yaw, pitch, charge, target_id, target_generation, .. } => {
                        notice.yaw = yaw; notice.pitch = pitch; notice.charge = charge;
                        notice.target = target_id; notice.target_generation = target_generation;
                    }
                    ShotKind::Repair => notice.kind = 1,
                    ShotKind::MeleeStart { swing } => { notice.kind = 2; notice.swing = swing; }
                    ShotKind::MeleeHit => notice.kind = 3,
                    ShotKind::MeleeEnd => notice.kind = 4,
                }
                append_record(&mut self.notices, ClientShot::WORDS, &notice, ClientShot::put);
            }
            result.tick = tick; result.ticks += 1; tick += 1.0;
        }
        // Correcting an unacknowledged salvo can shift the next held shot
        // within an interval already drawn. Cover that interval only for
        // guns with pending rounds. An idle gun can still take its first edge.
        if !synthetic {
            for shown in &mut self.mounted_presented {
                if shown.through > frame.authority_tick { shown.through = v8math::max(shown.through, last); }
            }
        }
        if existing.is_none() { self.output.clear(); self.output.resize(ClientResult::WORDS, 0.0); }
        let mut result = existing.unwrap_or(result);
        result.weapons_at = self.output.len() as u32;
        self.output.extend_from_slice(&self.arsenal.output);
        result.weapons_words = self.arsenal.output.len() as u32;
        result.shots_at = self.output.len() as u32;
        result.shots_count = (self.notices.len() / ClientShot::WORDS) as u32;
        self.output.extend_from_slice(&self.notices);
        result.put(&mut self.output, &mut Vec::new());
        Ok(())
    }
    // PlayerCombat.zooms and its zoom getter supplied replayPrediction's look
    // scale. Keep ascending levels and the continuous ZoomRate exception;
    // an invalid selection behaves as unzoomed. Public for the display: a
    // frame drawn between two ticks turns the view by this same zoom.
    pub fn zoom(&mut self) -> f64 {
        let a = Arsenal { weapons: &mut self.arsenal.weapons, selected: &mut self.arsenal.selected };
        let Some(i) = a.current(&self.arsenal.defs, 0) else { return 1.0 };
        if self.arsenal.zoom == 0.0 { return 1.0; }
        let w = &a.weapons[i]; let def = w.level(self.arsenal.defs.class(w.def));
        let mut zooms = [1.0; 3]; let mut n = 1;
        for z in [def.get(K::ZoomMin).or(1.0), if def.get(K::ZoomRate).truthy() { 0.0 } else { def.get(K::ZoomMax).or(1.0) }] {
            if z > zooms[n - 1] { zooms[n] = z; n += 1; }
        }
        let z = self.arsenal.zoom;
        if z >= 0.0 && z.fract() == 0.0 && z < n as f64 { zooms[z as usize] } else { 1.0 }
    }
    // WeaponPrediction.step supplied Arsenal.update with this exact context:
    // posture and pre-tick eligibility, then one seed for each unique press.
    // The proven arsenal kernel also owns kick decay and selection/zoom edges.
    fn released_step_weapons(&mut self, f: &ClientFrame, actions: u32, forward: f64, right: f64, counts: [u32; 2], ids: [f64; 2]) -> Result<(), &'static str> {
        let (posture, air, dive, lock, rolled) = match &self.actor.unit.soldier {
            UnitBody::Soldier(s) => (s.posture as u8 as f64, weapon_air_word(s.air), s.dive != 0.0, s.lock, false),
            UnitBody::Droideka(d) => (if d.rolled() { -1.0 } else { 0.0 }, -1.0, false, 0.0, d.rolled()),
        };
        let b = |x| f64::from(x);
        self.arsenal.input.clear();
        self.arsenal.input.extend([f.identity, f.generation, b(action(actions, Action::FirePrimary)), b(self.held & PRIMARY != 0),
            b(action(actions, Action::FireSecondary)), b(self.held & SECONDARY != 0),
            b(action(actions, Action::Reload)), b(action(actions, Action::NextPrimary)), b(action(actions, Action::PreviousPrimary)),
            b(action(actions, Action::NextSecondary)), b(action(actions, Action::Zoom)), forward, right, posture, air, b(dive), lock, b(rolled), b(f.underwater),
            b(counts[0] == 1 && ids[0] != 0.0), ids[0], b(counts[1] == 1 && ids[1] != 0.0), ids[1]]);
        self.arsenal.run(WEAPON_STEP)
    }
    fn swbf2_step_weapons(&mut self, f: &ClientFrame, actions: u32, forward: f64, right: f64, counts: [u32; 2], ids: [f64; 2],
        fire_refused: bool, reload_refused: bool) -> Result<(), &'static str> {
        let (posture, air, dive, lock, rolled) = match &self.actor.unit.soldier {
            UnitBody::Soldier(s) => (s.posture as u8 as f64, weapon_air_word(s.air), s.dive != 0.0, s.lock, false),
            UnitBody::Droideka(d) => (if d.rolled() { -1.0 } else { 0.0 }, -1.0, false, 0.0, d.rolled()),
        };
        // A 2005 soldier who may not fire has his guns held, as his authority
        // holds them; a press he keeps the button down on waits (`Session`).
        let primary = action(actions, Action::FirePrimary); let secondary = action(actions, Action::FireSecondary);
        let b = |x| f64::from(x);
        self.arsenal.input.clear();
        self.arsenal.input.extend([f.identity, f.generation, b(primary), b(self.held & PRIMARY != 0), b(secondary), b(self.held & SECONDARY != 0),
            b(action(actions, Action::Reload) && !reload_refused), b(action(actions, Action::NextPrimary)), b(action(actions, Action::PreviousPrimary)),
            b(action(actions, Action::NextSecondary)), b(action(actions, Action::Zoom)), forward, right, posture, air, b(dive), lock, b(rolled || fire_refused), b(f.underwater),
            b(counts[0] == 1 && ids[0] != 0.0), ids[0], b(counts[1] == 1 && ids[1] != 0.0), ids[1]]);
        self.arsenal.run(WEAPON_STEP)
    }
}

/// Encode the battle's gun rule for the predicted arsenal after movement.
pub(crate) fn weapon_air_word(air: Option<Air>) -> f64 {
    use weapons::air_word;
    match air {
        None => air_word::GROUND,
        Some(_) if crate::combat::shared_rules::air_holds_guns(air) => air_word::BLOCKED,
        Some(_) => air_word::JET,
    }
}

/// The crowd push on the owned body, in roster order, against the remote
/// poses of the frame (separatePredictedSoldier). The other body of a
/// contact gives way in this replay's own copy, as it does in the world.
fn separate(body: &mut UnitBody, identity: f64, crowd: &mut [f64]) {
    let (p, shape) = match body {
        UnitBody::Soldier(s) => (&mut s.position, if s.dive != 0.0 { [0.45, 1.45, 0.65] } else if s.air.is_some() { [0.57, 1.65, 0.9] } else { match s.posture { Posture::Stand => [0.57, 1.65, 0.9], Posture::Crouch => [0.45, 1.45, 0.65], Posture::Prone => [0.8, 0.45, 0.25] } }),
        UnitBody::Droideka(d) => (&mut d.position, [1.0, 2.0, 1.0]),
    };
    // separatePredictedSoldier uses a dive's crouch shape before airborne
    // standing shape, the world's vertical overlap test and its
    // volume-weighted share.
    let [r, h, y] = shape;
    let volume = std::f64::consts::PI * r * r * h;
    let bottom = p[1] + y - h / 2.0; let top = p[1] + y + h / 2.0;
    let far = (r + 1.0) * (r + 1.0);
    for row in crowd.chunks_exact_mut(ClientCrowd::WORDS) {
        let other = ClientCrowd::take(row, &[]); let o = other.position;
        let mut dx = p[0] - o[0]; let mut dz = p[2] - o[2]; let d2 = dx * dx + dz * dz;
        if d2 >= far || top <= o[1] + other.center - other.height / 2.0 || o[1] + other.center + other.height / 2.0 <= bottom { continue; }
        let reach = r + other.radius; if d2 >= reach * reach { continue; }
        let mut d = v8math::sqrt(d2);
        // Kept overlap quirk: identity chooses a deterministic direction
        // when the two horizontal centers coincide. Do not draw randomness.
        if d < 1e-4 { dx = v8math::sin(identity); dz = v8math::cos(identity); d = 1.0; }
        let ov = std::f64::consts::PI * other.radius * other.radius * other.height;
        let overlap = (reach - v8math::sqrt(d2)) / (volume + ov);
        let share = overlap * ov;
        p[0] += (dx / d) * share; p[2] += (dz / d) * share;
        // separateSoldiers moves the other body the rest of the way. Only
        // this replay's copy of it moves: the client's stays where it was told.
        row[ClientCrowd::POSITION] -= (dx / d) * overlap * volume;
        row[ClientCrowd::POSITION + 2] -= (dz / d) * overlap * volume;
    }
}

/// The authority's turn multiplier of a 2005 soldier's look at the start of a tick (`look_turn_scale`).
#[cfg(test)]
pub(crate) fn look_scale(tuning: &Swbf2Tuning, state: &Swbf2State, soldier: &Soldier) -> f64 {
    crate::units::infantry::look_turn_scale(
        tuning.turn_scales(), soldier.posture, soldier.air,
        state.sprint_time.is_some(), state.roll.is_some(), state.is_tumble_look(), 1.0)
}

fn held_controls_only(controls: crate::units::infantry::Controls) -> crate::units::infantry::Controls {
    crate::units::infantry::Controls {
        sprint: controls.sprint,
        block: controls.block,
        hold_to_block: controls.hold_to_block,
        melee_held: controls.melee_held,
        ..Default::default()
    }
}

// restoreCompactSoldier / restoreDroidekaState decode the existing wire
// formats. Reset only local history and solver scratch; never import another
// page's smoothing displacement or enable/disable a shared collision body.
/// A 2005 soldier's body: its revision, the compact body and his life's
/// movement state, read together and installed only when all are valid. The
/// presses still waiting on his triggers at that tick, for his weapons.
pub(crate) fn restore_swbf2(body: &mut UnitBody, bytes: &[u8], swbf2: &mut (Swbf2Tuning, Swbf2State)) -> Result<[bool; 2], &'static str> {
    let UnitBody::Soldier(_) = body else { return Err(INVALID) };
    let bytes = swbf2_body::revision_body(bytes)?;
    let (compact, suffix) = bytes.split_at_checked(swbf2_body::compact_len(bytes).ok_or(INVALID)?).ok_or(INVALID)?;
    let c = corrections::decode_compact_soldier_fixed(Some(compact), &[true; 6])?;
    // His power lock, after the movement state, is the HUD's, not the replay's.
    let (suffix, _lock) = swbf2_body::split_lock(suffix)?;
    let state = swbf2_body::read_suffix(suffix, &swbf2.0, swbf2_body::Body::of(&c))?;
    let waiting = swbf2_body::waiting(suffix)?;
    restore(body, compact)?;
    swbf2.1 = state;
    Ok(waiting)
}
pub(crate) fn restore(body: &mut UnitBody, bytes: &[u8]) -> Result<(), &'static str> {
    match body {
        UnitBody::Soldier(s) => {
            let c = corrections::decode_compact_soldier_fixed(Some(bytes), &[true; 6])?;
            s.fuel = c.numbers[0]; s.aim_yaw = c.numbers[1]; s.aim_pitch = c.numbers[2]; s.dive = c.numbers[3]; s.state_time = c.numbers[4]; s.lock = c.numbers[5];
            s.position = c.vectors[0]; s.velocity = c.vectors[1]; s.normal = c.vectors[2];
            s.settled = if c.flags & 1 != 0 { c.vectors[3] } else { s.position }; s.previous = s.position;
            s.look_x = 0.0; s.look_y = 0.0;
            s.posture = Posture::from_u8(c.posture).ok_or(INVALID)?;
            s.air = if c.air == 0 { None } else { Some(Air::from_u8(c.air - 1).ok_or(INVALID)?) };
            s.grounded = c.grounded; s.dive_from = Posture::from_u8(c.dive_from).ok_or(INVALID)?;
        }
        UnitBody::Droideka(d) => {
            let c = corrections::decode_droideka(Some(bytes))?;
            d.mode = c.mode as f64; d.grounded = c.flags & 1 != 0; d.reverse = c.flags & 2 != 0; d.dead = c.flags & 4 != 0;
            let n = c.numbers;
            d.aim_yaw = n[0]; d.aim_pitch = n[1]; d.state_time = n[2]; d.time = n[3]; d.legs = n[4]; d.spin = n[5]; d.roll = n[6]; d.lean = n[7]; d.blast_clock = n[8]; d.look_x = n[9]; d.look_y = n[10]; d.gun = n[11];
            d.position = c.vectors[0]; d.velocity = c.vectors[1]; d.avoidance = c.vectors[2]; d.previous = d.position; d.settled = d.position;
            if let (Some(shield), Some(value)) = (&mut d.shield, c.shield) { shield.value = value; shield.on = c.flags & 16 != 0; }
            d.last_gun = c.last_gun.map(|g| LastGun { index: g[0], barrel: g[1] });
        }
    }
    Ok(())
}
// captureCompactSoldier and captureDroidekaState reject nonfinite doubles.
// Preserve their raw IEEE bits and little-endian order, including signed zero.
fn number(out: &mut Vec<u8>, x: f64) -> Result<(), &'static str> {
    if !x.is_finite() { return Err(INVALID); } out.extend(x.to_le_bytes()); Ok(())
}
// The continuation checkpoint is also the authority wire format. Optional
// fields retain the JS capture functions' exact presence rules; generating a
// different compact representation here would invalidate reconnect/rollback.
/// A 2005 soldier's body: its revision, the compact body, then his life's
/// movement state and the presses waiting on his triggers.
pub(crate) fn capture_swbf2(body: &UnitBody, out: &mut Vec<u8>, state: &Swbf2State, waiting: [bool; 2]) -> Result<(), &'static str> {
    let UnitBody::Soldier(_) = body else { return Err(INVALID) };
    capture(body, out)?;
    out.splice(0..0, swbf2_body::REVISION.to_le_bytes());
    swbf2_body::write_suffix(state, waiting, out)
}
pub(crate) fn capture(body: &UnitBody, out: &mut Vec<u8>) -> Result<(), &'static str> {
    out.clear();
    match body {
        UnitBody::Soldier(s) => {
            // Object.is distinguished signed zero in captureCompactSoldier.
            // Numeric equality here would silently omit a required settled
            // vector, changing checkpoint bytes despite an identical pose.
            let settled = s.position.iter().zip(s.settled).any(|(a, b)| a.to_bits() != b.to_bits());
            let diving = s.dive != 0.0;
            out.extend([u8::from(settled) | (u8::from(diving) << 1), s.posture as u8, s.air.map_or(0, |a| a as u8 + 1), u8::from(s.grounded)]);
            for n in [s.fuel, s.aim_yaw, s.aim_pitch, s.dive, s.state_time, s.lock] { number(out, n)?; }
            for v in [s.position, s.velocity, s.normal] { for n in v { number(out, n)?; } }
            if settled { for n in s.settled { number(out, n)?; } }
            if diving { out.push(s.dive_from as u8); }
        }
        UnitBody::Droideka(d) => {
            let mut flags = u8::from(d.grounded) | (u8::from(d.reverse) << 1) | (u8::from(d.dead) << 2);
            if let Some(s) = &d.shield { flags |= 8 | (u8::from(s.on) << 4); }
            if d.last_gun.is_some() { flags |= 32; }
            out.extend([d.mode as u8, flags]);
            for n in [d.aim_yaw, d.aim_pitch, d.state_time, d.time, d.legs, d.spin, d.roll, d.lean, d.blast_clock, d.look_x, d.look_y, d.gun] { number(out, n)?; }
            for v in [d.position, d.velocity, d.avoidance] { for n in v { number(out, n)?; } }
            if let Some(s) = &d.shield { number(out, s.value)?; }
            if let Some(g) = &d.last_gun { number(out, g.index)?; number(out, g.barrel)?; }
        }
    }
    Ok(())
}

// createClientPrediction owns this ABI handle for one page battle. Setup
// operations load immutable facts; client_predict_session is the sole hot
// crossing and returns all poses, weapon state and notices in one allocation.


#[cfg(test)]
mod family_tests {
    use super::*;
    use crate::collision::CollisionOwner;
    use bfe_family::GameFamily;

    #[test]
    fn missing_profile_leaves_prediction_continuation_untouched() {
        let mut session = ClientPrediction::default();
        session.configure_actor_for_family(&[0.], GameFamily::Swbf2).unwrap();
        session.life = Some([1., 2., 3., 4.]);
        session.tick = 11.;
        session.authority_tick = 10.;
        session.held = LEFT;
        session.sequence = 5.;
        session.presented = 8.;
        session.output = vec![13.];
        let mut collision = CollisionOwner::new();
        let frame = ClientFrame {
            world: collision.world_new(0, -1, -1), ignored: -1., authority_tick: 10.,
            epoch: 1., identity: 2., generation: 3., source: 4., presented_through: 12.,
            commands_at: ClientFrame::WORDS as u32, commands_count: 1, ..Default::default()
        };
        let command = ClientCommand { generation: 3., sequence: 6., tick: 12., held: RIGHT, ..Default::default() };
        let mut words = vec![0.; ClientFrame::WORDS + ClientCommand::WORDS];
        frame.put(&mut words, &mut Vec::new());
        command.put(&mut words[ClientFrame::WORDS..], &mut Vec::new());
        for _ in 0..2 {
            assert_eq!(session.predict_session(&words, &mut collision.state),
                Err(crate::movement::ProfileError::MissingStep.message()));
            assert_eq!((session.tick, session.authority_tick, session.held, session.sequence,
                session.presented), (11., 10., LEFT, 5., 8.));
            assert_eq!(session.life, Some([1., 2., 3., 4.]));
            assert_eq!(session.output, [13.]);
        }
    }
}
