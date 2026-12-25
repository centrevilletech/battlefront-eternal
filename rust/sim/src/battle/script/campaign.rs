//! Mission-controlled deployment and AI rules. These can change in a stage
//! callback, long after the initial team declarations have been consumed.
use super::adapter::{arg_flag, check_int, check_string, with_actions, ScriptCallCtx, ScriptError, ScriptValue};
use super::host_api::{arg_character, charge, record_rule_error, team_slot};
use super::state::{HostState, ListenerFamily, PendingEvent};
use crate::battle::rules::events::{MissionObjects, ObjectHandle, RuleError};
use crate::battle::spawning::TEAM_COUNT;
use crate::gen::{Character, F3UnitKey, FlightState, Post, Store};
use crate::store::{Ref, StrId};

#[derive(Debug, Default, PartialEq)]
pub(crate) struct CampaignRules {
    pub pending_delay: Option<(f64, f64)>,
    pub team_delay: [Option<(f64, f64)>; TEAM_COUNT],
    pub ai_spawn_disabled: [bool; TEAM_COUNT],
    pub difficulty: [Option<(f64, f64)>; 3],
    pub disable_balance: bool,
    pub unlock_hero: [bool; TEAM_COUNT],
    // Set during ScriptInit as well as after admission. Resolve against the
    // post list, including posts whose named object is their building.
    pub capture: Vec<(String, Option<Ref<Post>>, u8)>,
    pub unit_capture: std::collections::BTreeMap<u32, (F3UnitKey, bool)>,
    deployments: Vec<Option<Deployment>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Deployment {
    character: Ref<Character>,
    body: Option<F3UnitKey>,
    class: StrId,
    vehicle: Option<Craft>,
    landed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Craft {
    Hull(ObjectHandle),
    Flyer { slot: u32, generation: u32 },
}

// Space fighters can share a slot across distinct launches. A Lua value
// retained by an old callback must never start referring to the next life.
pub(super) const FLYER_TAG: u32 = 0x464c_5931;

impl Craft {
    pub(super) fn userdata(self, ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<ScriptValue, ScriptError> {
        let (slot, generation) = match self {
            Self::Hull(handle) => return super::events::ensure_object_userdata(ctx, handle),
            Self::Flyer { slot, generation } => (slot, generation),
        };
        let (vm, host) = ctx.split();
        if let Some(&(life, value)) = host.flyer_bindings.get(&slot) {
            if life == generation {
                return vm.get_ref(value).ok_or(ScriptError::InvalidHandle("flyer"));
            }
        }
        let key = bfe_wide::Wide::new(slot, generation);
        let value = ScriptValue::Userdata(vm.create_userdata(FLYER_TAG, key, None)?);
        let reference = vm.create_ref(value)?;
        if let Some((_, old)) = host.flyer_bindings.insert(slot, (generation, reference)) {
            vm.release_ref(old);
        }
        Ok(value)
    }
}

impl HostState {
    // The post rows keep their own names even where a script object lookup
    // would return a destructible building. Bind each new restriction once.
    pub(crate) fn bind_capture_rules(&mut self, objects: &MissionObjects) {
        let mut missing = 0;
        let mut ambiguous = 0;
        self.campaign.capture.retain_mut(|(name, id, _)| {
            if id.is_some() { return true; }
            let mut matches = objects.iter().filter_map(|row| {
                let ObjectHandle::Post(crate::gen::SpawnPost::Post(post)) = row.object else { return None };
                row.name.as_deref().is_some_and(|label| label.eq_ignore_ascii_case(name)).then_some(post)
            });
            *id = matches.next();
            if id.is_none() { missing += 1; return false; }
            if matches.next().is_some() { ambiguous += 1; return false; }
            true
        });
        self.diagnostics.missing_objects = self.diagnostics.missing_objects.saturating_add(missing);
        self.diagnostics.ambiguous_objects = self.diagnostics.ambiguous_objects.saturating_add(ambiguous);
    }

    // Observe successful lives after deployment, including the local player
    // already present on direct admission. A connection's reserved dead body
    // is not a spawn. Pool reuse can change the life without changing the slot.
    pub(crate) fn observe_deployments(
        &mut self, s: &Store, mut flyer: impl FnMut(Ref<Character>) -> Option<(u32, u32, bool)>,
    ) {
        use ListenerFamily::*;
        let watching = |family| !self.listener_bucket(family).is_empty();
        let spawn = watching(CharacterSpawn);
        let class = watching(CharacterChangeClass);
        let enter = watching(CharacterEnterVehicle);
        let land = watching(CharacterLandedFlyer);
        if !(spawn || class || enter || land) && !self.config.is_campaign {
            return;
        }
        let mut dropped = 0;
        for &character in &s.battle.characters {
            let Some(c) = s.character.get(character) else { continue };
            let slot = character.slot as usize;
            let current = c.unit.and_then(|r| s.unit.get(r).map(|u| (r, u)));
            let Some((body, u)) = current.filter(|(_, u)| u.alive && !u.removed && !u.combat.dead) else {
                if let Some(Some(previous)) = self.campaign.deployments.get_mut(slot) {
                    previous.body = None;
                    previous.vehicle = None;
                }
                continue;
            };
            let seat = u.seat.and_then(|r| s.seat_lease.get(r)).filter(|l| !l.released);
            let craft = seat.and_then(|l| l.vehicle).and_then(|vehicle| {
                let v = s.vehicle.get(vehicle)?;
                let handle = ObjectHandle::Vehicle { vehicle, life: v.target_generation };
                Some((Craft::Hull(handle), v.flight_state == Some(FlightState::Landed)))
            }).or_else(|| {
                let (slot, generation, landed) = flyer(character)?;
                Some((Craft::Flyer { slot, generation }, landed))
            });
            let landed = craft.as_ref().is_some_and(|(_, landed)| *landed);
            let vehicle = craft.map(|(handle, _)| handle);
            let current = Deployment {
                character, body: Some(F3UnitKey::of(body, u)), class: u.class_name, vehicle: vehicle.clone(), landed,
            };
            let history = &mut self.campaign.deployments;
            if slot >= history.len() { history.resize_with(slot + 1, || None); }
            let previous = history[slot].as_ref().filter(|d| d.character == character);
            let new_life = previous.is_none_or(|d| d.body != current.body);
            let changed = previous.is_some_and(|d| d.class != current.class);
            let boarded = vehicle.is_some() && (new_life || previous.is_some_and(|d| d.vehicle != vehicle));
            let touched_down = landed && !boarded && previous.is_some_and(|d| !d.landed);
            history[slot] = Some(current);
            let mut emit = |family, vehicle| {
                if !self.queue_delivery(PendingEvent::Character {
                    family, character, team: c.team as i32, human: c.human, vehicle,
                }) { dropped += 1; }
            };
            if spawn && new_life { emit(CharacterSpawn, None); }
            if class && changed { emit(CharacterChangeClass, None); }
            if enter && boarded { emit(CharacterEnterVehicle, vehicle.clone()); }
            if land && touched_down { emit(CharacterLandedFlyer, vehicle); }
        }
        if dropped > 0 { self.report_dropped_events(dropped); }
    }
}

pub(super) fn spawn_delay(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let wave = ctx.check_number(0)?;
    let stagger = ctx.check_number(1)?;
    let team = check_int(ctx, 2)?;
    if let Some(t) = team_slot(team).filter(|_| wave.is_finite() && wave >= 0. && stagger.is_finite() && stagger >= 0.) {
        ctx.host_mut().campaign.team_delay[t] = Some((wave.into(), stagger.into()));
    } else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetSpawnDelayTeam");
    }
    Ok(())
}

pub(super) fn unlock_hero(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    if let Some(t) = team_slot(check_int(ctx, 0)?) {
        ctx.host_mut().campaign.unlock_hero[t] = true;
    } else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "UnlockHeroForTeam");
    }
    Ok(())
}

pub(super) fn allow_spawn(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    if let Some(t) = team_slot(team) {
        ctx.host_mut().campaign.ai_spawn_disabled[t] = !arg_flag(ctx, 1, true);
    } else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "AllowAISpawn");
    }
    Ok(())
}

pub(super) fn force_ai_out_of_vehicles(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    if let Some(t) = team_slot(team).filter(|_| !ctx.arg(1).is_nil()) {
        ctx.host_mut().ai_vehicle_entry_disabled[t] = arg_flag(ctx, 1, true);
    } else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "ForceAIOutOfVehicles");
    }
    Ok(())
}

/// `SetAIDifficulty(player, enemy [, tier])`: the accuracy steps of one difficulty, or of all three when no
/// tier the game knows is named.
pub(super) fn difficulty(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    if !(2..=3).contains(&ctx.arg_count()) {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetAIDifficulty");
        return Ok(());
    }
    let player = ctx.check_number(0)?;
    let enemy = ctx.check_number(1)?;
    let tier = if ctx.arg_count() == 3 { check_string(ctx, 2)? } else { String::new() };
    if player.is_finite() && enemy.is_finite() {
        let named = ["easy", "medium", "hard"].iter().position(|t| tier.eq_ignore_ascii_case(t));
        for (index, steps) in ctx.host_mut().campaign.difficulty.iter_mut().enumerate() {
            if named.is_none_or(|n| n == index) { *steps = Some((player.into(), enemy.into())); }
        }
    } else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetAIDifficulty");
    }
    Ok(())
}

pub(super) fn capture(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let name = check_string(ctx, 0)?;
    let team = check_int(ctx, 1)?;
    let Some(t) = team_slot(team).filter(|_| !name.is_empty()) else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "AICanCaptureCP");
        return Ok(());
    };
    let allowed = arg_flag(ctx, 2, true);
    let rows = &mut ctx.host_mut().campaign.capture;
    if let Some(index) = rows.iter().position(|(n, _, _)| name.eq_ignore_ascii_case(n)) {
        if allowed {
            rows[index].2 &= !(1 << t);
            if rows[index].2 == 0 { rows.remove(index); }
        } else { rows[index].2 |= 1 << t; }
    } else if !allowed {
        if rows.len() >= super::MAX_LISTENERS {
            record_rule_error(ctx.host_mut(), RuleError::LimitReached, "AICanCaptureCP");
        } else {
            rows.push((name, None, 1 << t));
        }
    }
    Ok(())
}

const UNIT_TAG: u32 = 0x554e_4954;
const POINT_TAG: u32 = 0x5054_3031;

pub(super) fn character_unit(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let Some(who) = arg_character(ctx, 0) else { return ctx.push_return(ScriptValue::Nil) };
    let Some(key) = with_actions(|a| a.character_unit(who)).flatten() else { return ctx.push_return(ScriptValue::Nil) };
    let (vm, host) = ctx.split();
    if let Some((old, reference)) = host.unit_bindings.get(&who.slot) {
        if *old == key {
            let value = vm.get_ref(*reference).ok_or(ScriptError::InvalidHandle("unit"))?;
            return ctx.push_return(value);
        }
    }
    let id = bfe_wide::Wide::new(who.slot, who.gen);
    let value = ScriptValue::Userdata(vm.create_userdata(UNIT_TAG, id, None)?);
    let reference = vm.create_ref(value)?;
    if let Some((_, old)) = host.unit_bindings.insert(who.slot, (key, reference)) { vm.release_ref(old); }
    ctx.push_return(value)
}

// A pooled body can return to the same character. Both the cached Lua
// identity and that character's current life must still match.
pub(super) fn bound_unit(ctx: &ScriptCallCtx<'_, HostState>) -> Option<(u32, F3UnitKey)> {
    let ScriptValue::Userdata(id) = ctx.arg(0) else { return None };
    let (UNIT_TAG, payload) = ctx.vm().userdata_info(id)? else { return None };
    let who = Ref::new(payload.high(), payload.low());
    let (key, reference) = ctx.host().unit_bindings.get(&who.slot)?;
    if !matches!(ctx.vm().get_ref(*reference), Some(ScriptValue::Userdata(uid)) if uid == id)
        || with_actions(|a| a.character_unit(who)).flatten().as_ref() != Some(key) {
        return None;
    }
    Some((who.slot, key.clone()))
}

pub(super) fn set_unit_capture(ctx: &mut ScriptCallCtx<'_, HostState>) -> Option<bool> {
    let ScriptValue::String(key) = ctx.arg(1) else { return None };
    if !ctx.vm().string_bytes(key)?.eq_ignore_ascii_case(b"captureposts") { return None; }
    let (slot, key) = bound_unit(ctx)?;
    let allowed = arg_flag(ctx, 2, false);
    ctx.host_mut().campaign.unit_capture.insert(slot, (key, allowed));
    Some(true)
}

pub(super) fn spawn_path<'a>(host: &'a HostState, name: &str) -> Result<(usize, &'a [[f64; 4]]), RuleError> {
    let name = name.to_ascii_lowercase();
    let paths = &host.spawn_paths;
    let index = paths.partition_point(|(path, _)| path < &name);
    let (_, points) = paths.get(index).filter(|(n, _)| n == &name).ok_or(RuleError::UnknownName)?;
    if paths.get(index + 1).is_some_and(|(n, _)| n == &name) {
        return Err(RuleError::AmbiguousName);
    }
    Ok((index, points))
}

// The point is a reference to the admitted path, never arbitrary script coordinates.
pub(super) fn path_point(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let name = check_string(ctx, 0)?;
    let point = check_int(ctx, 1)? as usize;
    let index = match spawn_path(ctx.host(), &name).and_then(|(index, rows)| {
        if point < rows.len() { Ok(index) } else { Err(RuleError::UnknownName) }
    }) {
        Ok(index) => index,
        Err(error) => {
            record_rule_error(ctx.host_mut(), error, "GetPathPoint");
            return ctx.push_return(ScriptValue::Nil);
        }
    };
    let key = bfe_wide::Wide::new(index as u32, point as u32);
    let value = ctx.vm_mut().create_userdata(POINT_TAG, key, None)?;
    ctx.push_return(ScriptValue::Userdata(value))
}

pub(super) fn spawn_character(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let point = match ctx.arg(1) {
        ScriptValue::Userdata(id) => ctx.vm().userdata_info(id).and_then(|(tag, key)| {
            if tag != POINT_TAG { return None; }
            ctx.host().spawn_paths.get(key.high() as usize)?.1.get(key.low() as usize).copied()
        }),
        _ => None,
    };
    let (Some(who), Some(point)) = (arg_character(ctx, 0), point) else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SpawnCharacter");
        return ctx.push_return(ScriptValue::Bool(false));
    };
    match with_actions(|a| a.spawn_scripted(who, point)).unwrap_or(Err(RuleError::NotAvailable)) {
        Ok(spawned) => ctx.push_return(ScriptValue::Bool(spawned)),
        Err(e) => {
            record_rule_error(ctx.host_mut(), e, "SpawnCharacter");
            ctx.push_return(ScriptValue::Bool(false))
        }
    }
}
