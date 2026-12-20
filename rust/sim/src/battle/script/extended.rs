//! Extended Battlefront II (2005) mission host functions served on demand
//! through the unknown-global handler, so stock missions that never call them
//! keep identical VM state and digests.

use super::adapter::{
    check_int, check_string, opt_string, with_actions, ScriptCallCtx, ScriptError, ScriptValue,
};
use super::events::ensure_object_userdata;
use super::host_api::{
    arg_character, charge, host_get_object_ptr, host_on_enter_region, host_play_animation,
    host_rewind_animation, push_character, record_rule_error, region_or_record, register_listener,
    release_listener_family, resolve_authoritative_object,
};
use super::state::{HostState, ListenerFamily, ScriptPhase};
use crate::battle::rules::events::{FlyerCommand, FlyerTarget, ObjectHandle, RuleError};

/// Deterministic non-zero 23-bit identifier for a class name (ASCII case-insensitive),
/// always representable exactly as a Lua 5.0 `f32` number.
pub(crate) fn entity_class_id(name: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        hash ^= u32::from(b.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash & 0x007f_ffff) | 1
}

/// Deterministic non-zero 23-bit identifier for a UTF-16 class name (ASCII case-insensitive),
/// matching [`entity_class_id`] without allocating a temporary `String`.
pub(crate) fn entity_class_id_utf16(units: &[u16]) -> Option<u32> {
    if units.is_empty() {
        return None;
    }
    let mut hash: u32 = 0x811c_9dc5;
    let mut any = false;
    for &u in units {
        if let Some(ch) = char::from_u32(u32::from(u)) {
            let mut buf = [0u8; 4];
            for b in ch.to_ascii_lowercase().encode_utf8(&mut buf).as_bytes() {
                hash ^= u32::from(*b);
                hash = hash.wrapping_mul(0x0100_0193);
                any = true;
            }
        }
    }
    any.then_some((hash & 0x007f_ffff) | 1)
}

/// Decode a UTF-16 simulation identifier into an ASCII-lowercased String.
pub(crate) fn utf16_to_ascii_lower(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    for &u in units {
        if let Some(ch) = char::from_u32(u32::from(u)) {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

/// Extended 2005 mission functions served by name on first call.
pub(super) fn dispatch(
    ctx: &mut ScriptCallCtx<'_, HostState>,
    name: &str,
) -> Option<Result<(), ScriptError>> {
    Some(match name {
        // Entity, vehicle and class queries
        "FindEntityClass" | "GetEntityClassPtr" => find_entity_class(ctx),
        "GetEntityClass" => get_entity_class(ctx),
        "GetCharacterVehicle" => get_character_vehicle(ctx),
        "GetEntityPtr" => host_get_object_ptr(ctx),
        "GetCharacterUnit" => super::campaign::character_unit(ctx),
        "GetPathPoint" => super::campaign::path_point(ctx),
        "EnableFlyerPath" => enable_flyer_path(ctx),
        "SpawnCharacter" => super::campaign::spawn_character(ctx),
        "EntityFlyerLand" => command_flyer(ctx, name, FlyerCommand::Land),
        "EntityFlyerTakeOff" => command_flyer(ctx, name, FlyerCommand::TakeOff),
        "EntityFlyerInitAsLanded" => command_flyer(ctx, name, FlyerCommand::InitAsLanded),
        "GetEntityMatrix" | "GetObjectLastHitWeaponClass" => {
            not_implemented_nil(ctx, name)
        }
        "GetTeamSize" => get_team_size(ctx),
        "GetTeamMember" => get_team_member(ctx),
        "GetTeamClassCount" => get_team_class_count(ctx),
        "SelectCharacterClass" => select_character_class(ctx),
        "GetUnitCount" => get_unit_count(ctx),
        "GetCharacterClass" => get_character_class(ctx),

        // Delivered extended event listeners & family-checked releases
        "OnCharacterDeathTeam" => on_character_death_team(ctx),
        "OnObjectKill" => register_listener(ctx, 0, ListenerFamily::ObjectKillAny, None, 0),
        "OnObjectKillClass" => on_object_kill_class(ctx),
        "OnObjectKillTeam" => on_object_kill_team(ctx),
        "OnEnterRegionName" => host_on_enter_region(ctx),
        "OnFinishCaptureName" => register_named_post(ctx, ListenerFamily::FinishCapture),
        "OnFinishNeutralizeName" => register_named_post(ctx, ListenerFamily::FinishNeutralize),

        "OnObjectInitName" => register_named_object(ctx, ListenerFamily::ObjectInit),
        "OnObjectRepairName" => register_named_object(ctx, ListenerFamily::ObjectRepair),
        "ReleaseObjectInit" => release_listener_family(ctx, ListenerFamily::ObjectInit),
        "ReleaseObjectRepair" => release_listener_family(ctx, ListenerFamily::ObjectRepair),
        "OnCharacterSpawn" => register_listener(ctx, 0, ListenerFamily::CharacterSpawn, None, 0),
        "OnCharacterSpawnTeam" => on_character_spawn_team(ctx),
        "ReleaseCharacterSpawn" => release_listener_family(ctx, ListenerFamily::CharacterSpawn),
        "OnCharacterChangeClass" => register_listener(ctx, 0, ListenerFamily::CharacterChangeClass, None, 0),
        "ReleaseCharacterChangeClass" => {
            release_listener_family(ctx, ListenerFamily::CharacterChangeClass)
        }
        "OnCharacterEnterVehicle" => register_listener(ctx, 0, ListenerFamily::CharacterEnterVehicle, None, 0),
        "ReleaseCharacterEnterVehicle" => {
            release_listener_family(ctx, ListenerFamily::CharacterEnterVehicle)
        }
        "OnCharacterLandedFlyer" => register_listener(ctx, 0, ListenerFamily::CharacterLandedFlyer, None, 0),
        "ReleaseCharacterLandedFlyer" => {
            release_listener_family(ctx, ListenerFamily::CharacterLandedFlyer)
        }
        "OnLeaveRegion" => on_leave_region(ctx),
        "ReleaseLeaveRegion" => release_listener_family(ctx, ListenerFamily::LeaveRegion),

        // Scoring, heroes, rules & environment queries
        "AddAssaultDestroyPoints" => add_assault_destroy_points(ctx),
        "SetUberMode" => set_uber_mode(ctx),
        "EnableSPScriptedHeroes" => enable_sp_scripted_heroes(ctx),
        "ScriptCB_SetGameRules" => set_game_rules(ctx),
        "ScriptCB_InNetGame" | "ScriptCB_InMultiplayer" => in_net_game(ctx),
        "ScriptCB_IsFileExist" => file_exists(ctx),
        "ChangeSkin" => change_skin(ctx),
        "FillAsteroidPath" | "FillAsteroidRegion" => fill_asteroids(ctx, name),
        "ScriptCB_GetControlMode" | "ScriptCB_GetYAxisFlip" => return_zero(ctx),
        "PlayAnimationFromTo" => host_play_animation(ctx),
        "SetAnimationStartPoint" => host_rewind_animation(ctx),

        "SetNumBirdTypes" | "SetBirdType" | "SetBirdFlockMinHeight" => bird_setup(ctx, name),

        // Presentation, platform, cosmetic & AI-tuning hints accepted quietly
        "SetFishType"
        | "SetNumFishTypes"
        | "SetMapNorthAngle"
        | "SetMaxCollisionDistance"
        | "ScriptCB_EnableCommandPostVO"
        | "ScriptCB_SetSpawnDisplayGain"
        | "ScriptCB_PlayInGameMovie"
        | "ScriptCB_PlayInGameMusic"
        | "ScriptCB_StopInGameMusic"
        | "ScriptCB_SndPlaySound"
        | "SetMissionEndMovie"
        | "BeginScreenTransition"
        | "ShowPopup"
        | "ShowSelectionTextPopup"
        | "ScriptCB_SetControlMode"
        | "ScriptCB_SetYAxisFlip"
        | "ScriptCB_SetFunctionIdForAnalogId"
        | "ScriptCB_SetFunctionIdForButtonId"
        | "MapAddClassMarker"
        | "MapRemoveClassMarker"
        | "AISnipeSuitabilityDist"
        | "SetAIViewMultiplier"
        | "SetAllowBlindJetJumps"
        | "SetDefenderSnipeRange"
        | "SetTeamAggressiveness"
        | "SetGroundFlyerMap" => ignored_hint(ctx),

        "SetSpawnDelayTeam" => super::campaign::spawn_delay(ctx),
        "AllowAISpawn" => super::campaign::allow_spawn(ctx),
        "ForceAIOutOfVehicles" => super::campaign::force_ai_out_of_vehicles(ctx),
        "AICanCaptureCP" => super::campaign::capture(ctx),
        "SetAIDifficulty" => super::campaign::difficulty(ctx),
        "DisableAIAutoBalance" | "EnableAIAutoBalance" => charge(ctx).map(|()| {
            ctx.host_mut().campaign.disable_balance = name == "DisableAIAutoBalance";
        }),

        "UnlockHeroForTeam" => super::campaign::unlock_hero(ctx),
        "RespawnObject" => super::host_api::host_respawn_object(ctx),

        // Gameplay operations accepted without error but not yet implemented
        "AcceptHero"
        | "SetHeroUnlockRule"
        | "SetHeroRespawnRule"
        | "BatchChangeTeams"
        | "CreateEntity"
        | "DeleteEntity"
        | "ExitVehicle" => not_implemented_void(ctx, name),

        _ => return None,
    })
}

/// The path form inserts its maximum positional offset before the class.
/// Both forms take the maximum velocity vector first, then the minimum.
fn fill_asteroids(ctx: &mut ScriptCallCtx<'_, HostState>, name: &str) -> Result<(), ScriptError> {
    use bfe_content::{asteroids::{Fill, MAX_FILLS}, world_anim::MAX_ANIMATED_OBJECTS};
    if matches!(ctx.host().phase, ScriptPhase::PostLoad | ScriptPhase::Tick) {
        return not_implemented_void(ctx, name);
    }
    charge(ctx)?;
    let path = name == "FillAsteroidPath";
    let class_arg = if path { 2 } else { 1 };
    let read = || {
        let text = |i| match ctx.arg(i) {
            ScriptValue::String(id) => ctx.vm().string_str(id)
                .filter(|s| s.len() <= 256).map(str::to_owned),
            _ => None,
        };
        let scalar = |i| match ctx.arg(i) {
            ScriptValue::Number(n) if n.is_finite() => Some(f64::from(n)),
            ScriptValue::Nil => Some(0.),
            _ => None,
        };
        let velocity = |i: usize| Some([scalar(i)?, scalar(i + 1)?, scalar(i + 2)?]);
        let ScriptValue::Number(n) = ctx.arg(class_arg + 1) else { return None };
        if n.fract() != 0. || n < 0. || ctx.arg_count() > class_arg + 8 {
            return None;
        }
        Some(Fill {
            source: text(0)?,
            class: text(class_arg)?,
            count: n as usize,
            offset: if path { Some(scalar(1)?) } else { None },
            max: velocity(class_arg + 2)?,
            min: velocity(class_arg + 5)?,
        })
    };
    let Some(fill) = read().filter(Fill::valid) else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, name);
        return Ok(());
    };
    let calls = &mut ctx.host_mut().asteroid_fills;
    if calls.len() >= MAX_FILLS || calls.iter().map(|c| c.count).sum::<usize>() + fill.count > MAX_ANIMATED_OBJECTS {
        record_rule_error(ctx.host_mut(), RuleError::LimitReached, name);
    } else {
        calls.push(fill);
    }
    Ok(())
}

fn set_uber_mode(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    match ctx.arg(0) {
        ScriptValue::Number(n) if n == 0.0 || n == 1.0 => ctx.host_mut().uber_mode = Some(n == 1.0),
        _ => record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetUberMode"),
    }
    Ok(())
}

fn bird_setup(ctx: &mut ScriptCallCtx<'_, HostState>, name: &str) -> Result<(), ScriptError> {
    if matches!(ctx.host().phase, ScriptPhase::PostLoad | ScriptPhase::Tick) {
        return not_implemented_void(ctx, name);
    }
    charge(ctx)?;
    match (name, ctx.arg(0)) {
        ("SetNumBirdTypes", ScriptValue::Number(n)) if ctx.arg_count() == 1
            && n.fract() == 0. && (0.0..=8.0).contains(&n) => {
            ctx.host_mut().birds.types = vec![None; n as usize];
        }
        ("SetBirdType", ScriptValue::Number(i)) if ctx.arg_count() == 3 && i.fract() == 0. && i >= 0.
            && (i as usize) < ctx.host().birds.types.len() => {
            let entry = match (ctx.arg(1), ctx.arg(2)) {
                (ScriptValue::Number(scale), ScriptValue::String(id)) if scale > 0. && scale <= 4. =>
                    ctx.vm().string_str(id).filter(|s| !s.is_empty() && s.len() <= 64)
                        .map(|kind| (kind.to_ascii_lowercase(), scale)),
                _ => None,
            };
            let Some(entry) = entry else {
                record_rule_error(ctx.host_mut(), RuleError::InvalidValue, name);
                return Ok(());
            };
            ctx.host_mut().birds.types[i as usize] = Some(entry);
        }
        ("SetBirdFlockMinHeight", ScriptValue::Number(y)) if ctx.arg_count() == 1 && y.is_finite() => {
            ctx.host_mut().birds.min_height = Some(y);
        }
        _ => {
            record_rule_error(ctx.host_mut(), RuleError::InvalidValue, name);
            return Ok(());
        }
    }
    let birds = &mut ctx.host_mut().birds;
    birds.calls = birds.calls.saturating_add(1);
    Ok(())
}

fn ignored_hint(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let hints = &mut ctx.host_mut().diagnostics.ignored_platform_hints;
    *hints = hints.saturating_add(1);
    Ok(())
}

fn not_implemented_void(
    ctx: &mut ScriptCallCtx<'_, HostState>,
    name: &str,
) -> Result<(), ScriptError> {
    charge(ctx)?;
    ctx.host_mut().diagnostics.record_not_implemented(name);
    Ok(())
}

fn not_implemented_nil(
    ctx: &mut ScriptCallCtx<'_, HostState>,
    name: &str,
) -> Result<(), ScriptError> {
    charge(ctx)?;
    ctx.host_mut().diagnostics.record_not_implemented(name);
    ctx.push_return(ScriptValue::Nil)
}

/// The mod's Lua helper runs during preparation. Retain the same ordered arguments
/// for the scene, without changing the authoritative soldier definitions.
fn change_skin(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    const MAX_REQUESTS: usize = 64;
    if matches!(ctx.host().phase, ScriptPhase::PostLoad | ScriptPhase::Tick) {
        return not_implemented_void(ctx, "ChangeSkin");
    }
    charge(ctx)?;
    let name = match ctx.arg(0) {
        ScriptValue::String(id) if ctx.arg_count() == 1 => ctx.vm().string_str(id),
        _ => None,
    };
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "ChangeSkin");
        return Ok(());
    };
    if ctx.host().skin_requests.len() >= MAX_REQUESTS {
        record_rule_error(ctx.host_mut(), RuleError::LimitReached, "ChangeSkin");
    } else {
        let name = name.to_owned();
        ctx.host_mut().skin_requests.push(name);
    }
    Ok(())
}

fn file_exists(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let path = opt_string(ctx, 0)?.unwrap_or_default();
    let name = bfe_script::recorder::user_scripts::normalize_game_path(&path);
    let found = ctx.host().present_files.binary_search(&name).is_ok();
    ctx.push_return(ScriptValue::Number(if found { 1.0 } else { 0.0 }))
}

fn return_zero(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    ctx.push_return(ScriptValue::Number(0.0))
}

fn find_entity_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let Some(name) = opt_string(ctx, 0)? else {
        return ctx.push_return(ScriptValue::Nil);
    };
    if name.is_empty() {
        return ctx.push_return(ScriptValue::Nil);
    }
    ctx.push_return(ScriptValue::Number(entity_class_id(&name) as f32))
}

fn enable_flyer_path(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let name = match ctx.arg(0) {
        ScriptValue::String(id) => ctx.vm().string_str(id).filter(|s| !s.is_empty()),
        _ => None,
    };
    let enabled = match ctx.arg(1) {
        ScriptValue::Number(n) if n == 0. || n == 1. => Some(n == 1.),
        ScriptValue::Bool(on) => Some(on),
        _ => None,
    };
    let result = match (name, enabled) {
        (Some(name), Some(on)) => with_actions(|a| a.set_flyer_path(name, on)).unwrap_or(Err(RuleError::NotAvailable)),
        _ => Err(RuleError::InvalidValue),
    };
    if let Err(err) = result { record_rule_error(ctx.host_mut(), err, "EnableFlyerPath"); }
    Ok(())
}

fn command_flyer(ctx: &mut ScriptCallCtx<'_, HostState>, op: &str, command: FlyerCommand) -> Result<(), ScriptError> {
    charge(ctx)?;
    let target = match ctx.arg(0) {
        ScriptValue::String(id) => ctx.vm().string_str(id).filter(|s| !s.is_empty())
            .map(FlyerTarget::Pad).ok_or(RuleError::UnknownName),
        ScriptValue::Userdata(id) => match ctx.vm().userdata_info(id) {
            Some((super::campaign::FLYER_TAG, key)) => Ok(FlyerTarget::Life { slot: key.high(), generation: key.low() }),
            _ => Err(RuleError::NotAvailable),
        },
        _ => Err(RuleError::InvalidValue),
    };
    let result = target.and_then(|target| with_actions(|a| a.command_flyer(target, command))
        .unwrap_or(Err(RuleError::NotAvailable)));
    if let Err(err) = result { record_rule_error(ctx.host_mut(), err, op); }
    Ok(())
}

fn get_entity_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    if ctx.arg(0).is_nil() {
        return ctx.push_return(ScriptValue::Nil);
    }
    if let ScriptValue::Userdata(uid) = ctx.arg(0) {
        if let Some((super::campaign::FLYER_TAG, key)) = ctx.vm().userdata_info(uid) {
            let id = with_actions(|a| a.craft_class(key.high(), key.low()).map(entity_class_id)).flatten();
            return ctx.push_return(id.map_or(ScriptValue::Nil, |id| ScriptValue::Number(id as f32)));
        }
    }
    let Some(handle) = resolve_authoritative_object(ctx, 0, "GetEntityClass")? else {
        return ctx.push_return(ScriptValue::Nil);
    };
    let class_id = with_actions(|a| {
        if let Ok(name) = a.object_class(&handle) {
            return Some(entity_class_id(name));
        }
        if let ObjectHandle::Vehicle { vehicle, .. } = handle {
            if let Ok(str_id) = a.vehicle_class_name(vehicle) {
                if let Ok(units) = a.text(str_id) {
                    let name = utf16_to_ascii_lower(units);
                    if !name.is_empty() {
                        return Some(entity_class_id(&name));
                    }
                }
            }
        }
        None
    })
    .flatten();
    match class_id {
        Some(id) => ctx.push_return(ScriptValue::Number(id as f32)),
        None => ctx.push_return(ScriptValue::Nil),
    }
}

fn get_character_vehicle(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let Some(character) = arg_character(ctx, 0) else {
        return ctx.push_return(ScriptValue::Nil);
    };
    let vehicle = with_actions(|a| a.character_vehicle(character).ok())
        .flatten()
        .flatten();
    match vehicle {
        Some(handle) => {
            let val = ensure_object_userdata(ctx, handle)?;
            ctx.push_return(val)
        }
        None => {
            let Some((slot, generation, _)) = with_actions(|a| a.pilot_craft(character)).flatten() else {
                return ctx.push_return(ScriptValue::Nil);
            };
            let value = super::campaign::Craft::Flyer { slot, generation }.userdata(ctx)?;
            ctx.push_return(value)
        }
    }
}

fn get_team_size(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let size = if matches!(
        ctx.host().phase,
        ScriptPhase::Chunk | ScriptPhase::PreInit | ScriptPhase::Init
    ) {
        ctx.host()
            .team_setup(team)
            .and_then(|t| t.unit_count)
            .unwrap_or(0)
    } else {
        with_actions(|a| a.team_size(f64::from(team)).ok())
            .flatten()
            .unwrap_or(0)
    };
    ctx.push_return(ScriptValue::Number(size as f32))
}

fn get_team_member(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let index = check_int(ctx, 1)?;
    if index < 0 {
        return ctx.push_return(ScriptValue::Nil);
    }
    let member = with_actions(|a| a.team_member(f64::from(team), index as u32).ok()).flatten();
    push_character(ctx, member)
}

/// A late SetHeroClass creates one additional script index. It must
/// never alias the last regular soldier, even when heroes are disabled.
fn extra_hero(host: &HostState, team: i32) -> Option<&str> {
    let roster = host.team_setup(team)?;
    let (_, hero) = host.post_rules.heroes.iter().find(|(t, _)| *t == team)?;
    (!roster.classes.iter().any(|class| class.class_name.eq_ignore_ascii_case(hero))).then_some(hero)
}

fn select_character_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    use crate::battle::rules::events::ScriptClass;
    charge(ctx)?;
    let Some(who) = arg_character(ctx, 0) else {
        record_rule_error(ctx.host_mut(), RuleError::StaleHandle, "SelectCharacterClass");
        return ctx.push_return(ScriptValue::Bool(false));
    };
    let Some(team) = with_actions(|a| a.character_team(who).ok()).flatten() else {
        record_rule_error(ctx.host_mut(), RuleError::StaleHandle, "SelectCharacterClass");
        return ctx.push_return(ScriptValue::Bool(false));
    };
    let team = team as i32;
    let choice = match (ctx.arg(1), ctx.host().team_setup(team)) {
        (ScriptValue::Number(n), Some(roster)) if n >= 0. && n.fract() == 0. => {
            let i = n as usize;
            if i < roster.classes.len() {
                Ok(Some(ScriptClass::Ordinary(i)))
            } else if let Some(hero) = extra_hero(ctx.host(), team).filter(|_| i == roster.classes.len()) {
                match &ctx.host().scripted_heroes {
                    None => Ok(None),
                    Some(available) => available.iter().find(|(name, _)| name.eq_ignore_ascii_case(hero))
                        .map(|(_, id)| Some(ScriptClass::Hero(*id))).ok_or(RuleError::UnknownName),
                }
            } else {
                Err(RuleError::InvalidValue)
            }
        }
        _ => Err(RuleError::InvalidValue),
    };
    // The caller can ignore a failed selection, so also remember the
    // refusal for the matching SpawnCharacter within this callback tick.
    let selected = with_actions(|a| a.select_character_class(who, choice.unwrap_or(None)))
        .unwrap_or(Err(RuleError::NotAvailable));
    match choice.and(selected) {
        Ok(accepted) => ctx.push_return(ScriptValue::Bool(accepted)),
        Err(e) => {
            record_rule_error(ctx.host_mut(), e, "SelectCharacterClass");
            ctx.push_return(ScriptValue::Bool(false))
        }
    }
}

fn get_team_class_count(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let count = ctx
        .host()
        .team_setup(team)
        .map_or(0, |t| t.classes.len() + usize::from(extra_hero(ctx.host(), team).is_some()));
    ctx.push_return(ScriptValue::Number(count as f32))
}

fn get_unit_count(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let count = ctx
        .host()
        .team_setup(team)
        .and_then(|t| t.unit_count)
        .unwrap_or(0);
    ctx.push_return(ScriptValue::Number(count as f32))
}

fn get_character_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let Some(character) = arg_character(ctx, 0) else {
        return ctx.push_return(ScriptValue::Nil);
    };
    let resolved = with_actions(|a| {
        let team = a.character_team(character).ok()? as i32;
        let str_id = a.character_class(character).ok()?;
        let units = a.text(str_id).ok()?;
        Some((team, utf16_to_ascii_lower(units)))
    })
    .flatten();
    let Some((team, class_name)) = resolved else {
        return ctx.push_return(ScriptValue::Nil);
    };
    let index = ctx
        .host()
        .team_setup(team)
        .and_then(|t| {
            t.classes
                .iter()
                .position(|c| c.class_name.eq_ignore_ascii_case(&class_name))
                .or_else(|| extra_hero(ctx.host(), team).filter(|hero| hero.eq_ignore_ascii_case(&class_name))
                    .map(|_| t.classes.len()))
        });
    match index {
        Some(i) => ctx.push_return(ScriptValue::Number(i as f32)),
        None => ctx.push_return(ScriptValue::Nil),
    }
}

fn on_character_death_team(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    let team = check_int(ctx, 1)?;
    if team <= 0 {
        charge(ctx)?;
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "OnCharacterDeathTeam");
        return ctx.push_return(ScriptValue::Nil);
    }
    // Death Star Conquest also uses the team filter to deduct tickets.
    register_listener(ctx, 0, ListenerFamily::CharacterDeathTeam, None, team as u32)
}

fn on_character_spawn_team(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    let team = check_int(ctx, 1)?;
    if team <= 0 {
        charge(ctx)?;
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "OnCharacterSpawnTeam");
        return ctx.push_return(ScriptValue::Nil);
    }
    register_listener(ctx, 0, ListenerFamily::CharacterSpawn, None, team as u32)
}

fn on_object_kill_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    let class_name = check_string(ctx, 1)?;
    if class_name.is_empty() {
        charge(ctx)?;
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "OnObjectKillClass");
        return ctx.push_return(ScriptValue::Nil);
    }
    let class_id = entity_class_id(&class_name);
    register_listener(ctx, 0, ListenerFamily::ObjectKillClass, None, class_id)
}

fn on_object_kill_team(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    let team = check_int(ctx, 1)?;
    if team <= 0 {
        charge(ctx)?;
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "OnObjectKillTeam");
        return ctx.push_return(ScriptValue::Nil);
    }
    register_listener(ctx, 0, ListenerFamily::ObjectKillTeam, None, team as u32)
}

fn register_named_object(
    ctx: &mut ScriptCallCtx<'_, HostState>,
    family: ListenerFamily,
) -> Result<(), ScriptError> {
    if ctx.arg(0).is_nil() {
        charge(ctx)?;
        return ctx.push_return(ScriptValue::Nil);
    }
    let Some(object) = resolve_authoritative_object(ctx, 1, "object listener")? else {
        charge(ctx)?;
        return ctx.push_return(ScriptValue::Nil);
    };
    register_listener(
        ctx,
        0,
        family,
        Some(crate::battle::rules::objects::key(&object)),
        0,
    )
}

fn register_named_post(
    ctx: &mut ScriptCallCtx<'_, HostState>,
    family: ListenerFamily,
) -> Result<(), ScriptError> {
    if ctx.arg(0).is_nil() {
        charge(ctx)?;
        return ctx.push_return(ScriptValue::Nil);
    }
    let Some(object) = resolve_authoritative_object(ctx, 1, "post listener")? else {
        charge(ctx)?;
        return ctx.push_return(ScriptValue::Nil);
    };
    // A shared name resolves to the destructible building, but capture
    // events identify its post, even after the building has been rebuilt.
    let object = with_actions(|a| a.command_post(&object)).flatten()
        .map(|post| ObjectHandle::Post(crate::gen::SpawnPost::Post(post))).unwrap_or(object);
    register_listener(
        ctx,
        0,
        family,
        Some(crate::battle::rules::objects::key(&object)),
        0,
    )
}

fn on_leave_region(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    let Some(region) = region_or_record(ctx, 1, "OnLeaveRegion") else {
        charge(ctx)?;
        return ctx.push_return(ScriptValue::Nil);
    };
    register_listener(
        ctx,
        0,
        ListenerFamily::LeaveRegion,
        None,
        region.saturating_add(1),
    )
}

fn add_assault_destroy_points(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let Some(character) = arg_character(ctx, 0) else {
        return Ok(());
    };
    let _ = with_actions(|a| a.award_personal(character, 5));
    Ok(())
}

fn enable_sp_scripted_heroes(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    ctx.host_mut().match_flags.sp_hero_rules = true;
    Ok(())
}

fn set_game_rules(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    if let Some(rules) = opt_string(ctx, 0)? {
        if rules.eq_ignore_ascii_case("campaign") {
            ctx.host_mut().config.is_campaign = true;
        }
    }
    Ok(())
}

fn in_net_game(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    ctx.push_return(ScriptValue::Bool(ctx.host().config.network))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::battle::rules::events::{EventQueue, EventRules, RuleActions};
    use crate::battle::script::{ScriptChain, ScriptChunk, ScriptRules, ScriptRulesConfig};
    use crate::store::Ref;
    use std::rc::Rc;

    /// Build a minimal valid Lua 5.0 chunk (`x86` little-endian `f32` numbers)
    /// executing the provided instructions and string/number constants.
    fn synthetic_chunk(code: &[u32], strings: &[&str], nums: &[f32]) -> Vec<u8> {
        chunk_with_functions(code, strings, nums, 0, &[])
    }

    pub(in crate::battle::script) fn chunk_with_functions(
        code: &[u32], strings: &[&str], nums: &[f32], params: u8, functions: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[
            0x1B, b'L', b'u', b'a', 0x50, 0x01, 4, 4, 4, 6, 8, 9, 9, 4,
        ]);
        out.extend_from_slice(&31_415_926.0_f32.to_le_bytes());
        // Source name, lineDefined, nups, numparams, is_vararg, maxstacksize
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&[0u8, params, 0u8, 16u8]);
        // Line info (0), locals (0), upvalues (0)
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        // Constants
        out.extend_from_slice(&((strings.len() + nums.len()) as u32).to_le_bytes());
        for s in strings {
            out.push(4); // LUA_TSTRING
            out.extend_from_slice(&((s.len() + 1) as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
            out.push(0);
        }
        for &n in nums {
            out.push(3); // LUA_TNUMBER
            out.extend_from_slice(&n.to_le_bytes());
        }
        // Nested prototypes omit the 18-byte chunk header.
        out.extend_from_slice(&(functions.len() as u32).to_le_bytes());
        for function in functions { out.extend_from_slice(&function[18..]); }
        // Code
        out.extend_from_slice(&(code.len() as u32).to_le_bytes());
        for &ins in code {
            out.extend_from_slice(&ins.to_le_bytes());
        }
        out
    }

    pub(in crate::battle::script) const fn abc(op: u32, a: u32, b: u32, c: u32) -> u32 {
        (op & 0x3f) | ((c & 0x1ff) << 6) | ((b & 0x1ff) << 15) | ((a & 0xff) << 24)
    }
    pub(in crate::battle::script) const fn abx(op: u32, a: u32, bx: u32) -> u32 {
        (op & 0x3f) | ((bx & 0x3ffff) << 6) | ((a & 0xff) << 24)
    }
    pub(in crate::battle::script) const fn asbx(op: u32, a: u32, sbx: i32) -> u32 {
        abx(op, a, (sbx + 131_071) as u32)
    }

    struct StubActions {
        scores: [u32; 4],
    }
    impl RuleActions for StubActions {
        fn score(&self, team: f64) -> Option<u32> {
            let i = team as usize;
            (i < self.scores.len()).then(|| self.scores[i])
        }
        fn set_team_points(&mut self, team: f64, points: u32) -> crate::battle::rules::events::RuleResult<()> {
            let i = team as usize;
            if i < self.scores.len() {
                self.scores[i] = points;
                Ok(())
            } else {
                Err(RuleError::InvalidValue)
            }
        }
        fn add_team_points(&mut self, team: f64, delta: i32) -> crate::battle::rules::events::RuleResult<u32> {
            let i = team as usize;
            if i < self.scores.len() {
                self.scores[i] = self.scores[i].saturating_add_signed(delta);
                Ok(self.scores[i])
            } else {
                Err(RuleError::InvalidValue)
            }
        }
        fn start_timer(&mut self, _: crate::store::StrId, _: f64) -> bool { true }
        fn character_team(&self, _: Ref<crate::gen::Character>) -> crate::battle::rules::events::RuleResult<f64> { Ok(1.0) }
        fn character_is_human(&self, _: Ref<crate::gen::Character>) -> crate::battle::rules::events::RuleResult<bool> { Ok(false) }
        fn character_vehicle(&self, _: Ref<crate::gen::Character>) -> crate::battle::rules::events::RuleResult<Option<ObjectHandle>> { Ok(None) }
    }

    #[test]
    fn a_network_mission_can_skip_only_verified_offline_helpers() {
        // if not ScriptCB_InMultiplayer() then ScriptCB_DoFile("local") end
        // ScriptCB_DoFile("shared")
        let code = [
            abx(5, 0, 0), abc(25, 0, 1, 2),
            abc(24, 0, 0, 1), asbx(20, 0, 3),
            abx(5, 0, 1), abx(1, 1, 2), abc(25, 0, 2, 1),
            abx(5, 0, 1), abx(1, 1, 3), abc(25, 0, 2, 1),
            abc(27, 0, 1, 0),
        ];
        let strings = ["ScriptCB_InMultiplayer", "ScriptCB_DoFile", "local", "shared"];
        let helper = synthetic_chunk(&[abc(27, 0, 1, 0)], &[], &[]);
        let chain = ScriptChain::new("entry", vec![
            ScriptChunk { name: "entry".into(), bytes: synthetic_chunk(&code, &strings, &[]).into() },
            ScriptChunk { name: "local".into(), bytes: helper.clone().into() },
            ScriptChunk { name: "shared".into(), bytes: helper.into() },
        ]);
        let mut offline = ScriptRules::new(chain.clone(), ScriptRulesConfig::default()).unwrap();
        let expected = offline.run_load().unwrap().loaded_scripts.clone();
        assert_eq!(expected, ["entry", "local", "shared"]);
        let config = ScriptRulesConfig { network: true, ..Default::default() };
        let mut online = ScriptRules::new(chain, config).unwrap();
        online.run_load().unwrap();
        assert!(online.matches_prepared_load(&expected).unwrap());
        let loaded = &online.host().setup.loaded_scripts;
        assert_eq!(loaded, &["entry", "shared"]);
        assert!(!offline.matches_prepared_load(loaded).unwrap());
        for stale in [["entry", "shared", "local"], ["entry", "extra", "shared"], ["entry", "local", "local"]] {
            assert!(!online.matches_prepared_load(&stale.map(String::from)).unwrap());
        }
    }

    #[test]
    fn asteroid_calls_preserve_arguments_order_and_defaults_without_silent_truncation() {
        // FillAsteroidRegion("box","rock",count, 3,1,1, 0,-1,-1)
        // FillAsteroidPath("line",60,"rock",20)
        let code = [
            abx(5, 0, 0), abx(1, 1, 1), abx(1, 2, 2), abx(1, 3, 5),
            abx(1, 4, 6), abx(1, 5, 7), abx(1, 6, 7),
            abx(1, 7, 8), abx(1, 8, 9), abx(1, 9, 9), abc(25, 0, 10, 1),
            abx(5, 0, 3), abx(1, 1, 4), abx(1, 2, 10), abx(1, 3, 2), abx(1, 4, 11),
            abc(25, 0, 5, 1), abc(27, 0, 1, 0),
        ];
        let strings = ["FillAsteroidRegion", "box", "rock", "FillAsteroidPath", "line"];
        for network in [false, true] {
            for count in [150., 500., 513., -1., 1.5] {
                let init = synthetic_chunk(&code, &strings, &[count, 3., 1., 0., -1., 60., 20.]);
                let entry = chunk_with_functions(&[abx(34, 0, 0), abx(7, 0, 0), abc(27, 0, 1, 0)],
                    &["ScriptInit"], &[], 0, &[init]);
                let chain = ScriptChain::new("space", vec![ScriptChunk { name: "space".into(), bytes: entry.into() }]);
                let config = ScriptRulesConfig { network, ..ScriptRulesConfig::strict(7) };
                let mut rules = ScriptRules::new(chain, config).unwrap();
                rules.run_load().unwrap();
                let calls = &rules.host().asteroid_fills;
                let diag = &rules.host().diagnostics;
                assert_eq!(diag.unbound_total + diag.not_implemented_total, 0);
                assert_eq!(diag.refused_writes, u32::from(count != 150.));
                assert_eq!(calls.len(), if count == 150. { 2 } else { 1 });
                if count == 150. || count == 500. {
                    assert_eq!(calls[0].source, "box");
                    assert_eq!(calls[0].offset, None);
                    assert_eq!(calls[0].min, [0., -1., -1.]);
                    assert_eq!(calls[0].max, [3., 1., 1.]);
                    assert_eq!(calls[0].count, count as usize);
                }
                if count != 500. {
                    let path = calls.last().unwrap();
                    assert_eq!(path.source, "line");
                    assert_eq!(path.class, "rock");
                    assert_eq!(path.count, 20);
                    assert_eq!(path.offset, Some(60.));
                    assert_eq!((path.min, path.max), ([0.; 3], [0.; 3]));
                }
            }
        }
    }

    #[test]
    fn uber_mode_respects_scripted_counts_and_rejects_invalid_switches() {
        // ScriptCB_SetNumBots(count), SetUberMode(enabled)
        let code = [
            abx(5, 0, 0), abx(1, 1, 2), abc(25, 0, 2, 1),
            abx(5, 0, 1), abx(1, 1, 3), abc(25, 0, 2, 1), abc(27, 0, 1, 0),
        ];
        for (count, switch, expected) in [(48., 1., 48), (48., 0., 32), (7., 1., 7), (7., 2., 7)] {
            let bytes = synthetic_chunk(&code, &["ScriptCB_SetNumBots", "SetUberMode"], &[count, switch]);
            let chain = ScriptChain::new("armies", vec![ScriptChunk { name: "armies".into(), bytes: bytes.into() }]);
            let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(7)).unwrap();
            rules.run_load().unwrap();
            let host = rules.host();
            assert_eq!(host.wave_bot_limit(), Some(expected));
            assert_eq!(host.diagnostics.refused_writes, u32::from(switch == 2.));
            assert_eq!(host.diagnostics.not_implemented_total, 0);
        }
    }

    #[test]
    fn change_skin_keeps_the_guarded_setup_order_for_local_and_joined_scenes() {
        // Only apply the two looks if the side archive is present.
        let init = synthetic_chunk(&[
            abx(5, 0, 0), abx(1, 1, 1), abc(25, 0, 2, 2),
            abc(21, 0, 0, 128 + 5), asbx(20, 0, 6),
            abx(5, 0, 2), abx(1, 1, 3), abc(25, 0, 2, 1),
            abx(5, 0, 2), abx(1, 1, 4), abc(25, 0, 2, 1),
            abc(27, 0, 1, 0),
        ], &["ScriptCB_IsFileExist", "SIDE\\kit.lvl", "ChangeSkin", "Winter", "Scout"], &[1.]);
        let entry = chunk_with_functions(&[abx(34, 0, 0), abx(7, 0, 0), abc(27, 0, 1, 0)],
            &["ScriptInit"], &[], 0, &[init]);
        let mut chain = ScriptChain::new("yard", vec![ScriptChunk { name: "yard".into(), bytes: entry.into() }]);
        for network in [false, true] {
            for present in [false, true] {
                chain.present_files = if present { Rc::from(["side/kit.lvl".to_owned()]) } else { Rc::from([]) };
                let config = ScriptRulesConfig { network, ..ScriptRulesConfig::strict(7) };
                let mut rules = ScriptRules::new(chain.clone(), config).unwrap();
                rules.run_load().unwrap();
                if present {
                    assert_eq!(rules.host().skin_requests, ["Winter", "Scout"]);
                    let digest = rules.authoritative_digest();
                    rules.host_mut().skin_requests.swap(0, 1);
                    assert_ne!(rules.authoritative_digest(), digest);
                } else {
                    assert!(rules.host().skin_requests.is_empty());
                }
                assert_eq!(rules.host().diagnostics.not_implemented_total, 0);
                assert_eq!(rules.host().diagnostics.refused_writes, 0);
            }
        }
    }

    #[test]
    fn change_skin_refuses_invalid_and_excess_requests() {
        let request = |key| [abx(5, 0, 0), abx(1, 1, key), abc(25, 0, 2, 1)];
        let mut code = request(1).to_vec();
        code.extend(request(3));
        for _ in 0..65 {
            code.extend(request(2));
        }
        code.push(abc(27, 0, 1, 0));
        let entry = synthetic_chunk(&code, &["ChangeSkin", "", "Scout"], &[2.]);
        let chain = ScriptChain::new("yard", vec![ScriptChunk { name: "yard".into(), bytes: entry.into() }]);
        let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(7)).unwrap();
        rules.run_load().unwrap();
        assert_eq!(rules.host().skin_requests, vec!["Scout"; 64]);
        assert_eq!(rules.host().diagnostics.refused_writes, 3);
    }

    #[test]
    fn entity_class_id_is_case_insensitive_nonzero_and_exact_lua_f32() {
        let a = entity_class_id("imp_fly_trooptrans");
        let b = entity_class_id("IMP_FLY_TROOPTRANS");
        let c = entity_class_id("all_fly_gunship_sc");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, 0);
        assert_eq!((a as f32) as u32, a);
    }

    #[test]
    fn extended_host_queries_keep_foot_vehicle_check_false_and_toggle_campaign() {
        // Script:
        //   ScriptCB_SetGameRules("campaign")
        //   if GetEntityClass(GetCharacterVehicle(1)) == FindEntityClass("craft_a") then
        //       SetTeamPoints(1, 99)
        //   end
        //   if ScriptCB_IsFileExist("SIDE\\SkinChanger\\CW.lvl") == 0 then
        //       SetTeamPoints(1, 7)
        //   end
        //   return
        // Opcodes (Lua 5.0): LOADK=1, GETGLOBAL=5, JMP=20, EQ=21, CALL=25, RETURN=27
        let strings = [
            "ScriptCB_SetGameRules", // K(0)
            "campaign",              // K(1)
            "GetEntityClass",        // K(2)
            "GetCharacterVehicle",   // K(3)
            "FindEntityClass",       // K(4)
            "craft_a",               // K(5)
            "SetTeamPoints",         // K(6)
            "ScriptCB_IsFileExist",  // K(7)
            "SIDE\\SkinChanger\\CW.lvl", // K(8)
        ];
        let nums = [
            1.0,  // K(9)
            99.0, // K(10)
            0.0,  // K(11)
            7.0,  // K(12)
        ];
        let code = [
            abx(5, 0, 0),    // R0 = ScriptCB_SetGameRules
            abx(1, 1, 1),    // R1 = "campaign"
            abc(25, 0, 2, 1),// R0(R1)
            abx(5, 0, 2),    // R0 = GetEntityClass
            abx(5, 1, 3),    // R1 = GetCharacterVehicle
            abx(1, 2, 9),    // R2 = 1
            abc(25, 1, 2, 2),// R1 = GetCharacterVehicle(1) -> nil
            abc(25, 0, 2, 2),// R0 = GetEntityClass(nil) -> nil
            abx(5, 1, 4),    // R1 = FindEntityClass
            abx(1, 2, 5),    // R2 = "craft_a"
            abc(25, 1, 2, 2),// R1 = FindEntityClass("craft_a") -> nonzero
            abc(21, 0, 0, 1),// if R0 ~= R1 execute JMP; if R0 == R1 skip JMP
            asbx(20, 0, 4),  // JMP +4 (skip SetTeamPoints(1, 99))
            abx(5, 2, 6),    // R2 = SetTeamPoints
            abx(1, 3, 9),    // R3 = 1
            abx(1, 4, 10),   // R4 = 99
            abc(25, 2, 3, 1),// SetTeamPoints(1, 99)
            abx(5, 0, 7),    // R0 = ScriptCB_IsFileExist
            abx(1, 1, 8),    // R1 = path
            abc(25, 0, 2, 2),// R0 = ScriptCB_IsFileExist(path)
            abx(1, 1, 11),   // R1 = 0
            abc(21, 0, 0, 1),// if R0 == R1 skip JMP; else execute JMP
            asbx(20, 0, 4),  // JMP +4
            abx(5, 2, 6),    // R2 = SetTeamPoints
            abx(1, 3, 9),    // R3 = 1
            abx(1, 4, 12),   // R4 = 7
            abc(25, 2, 3, 1),// SetTeamPoints(1, 7)
            abc(27, 0, 1, 0),// RETURN
        ];
        let chunk = synthetic_chunk(&code, &strings, &nums);
        let chain = ScriptChain::new(
            "test_ext",
            vec![ScriptChunk {
                name: "test_ext".into(),
                bytes: Rc::from(chunk),
            }],
        );
        let mut installed = chain.clone();
        installed.present_files = Rc::from(["side/skinchanger/cw.lvl".to_owned()]);
        let mut visible = ScriptRules::new(installed, ScriptRulesConfig::strict(7)).unwrap();
        visible.run_load().unwrap();
        assert_ne!(visible.host().team_setup(1).and_then(|t| t.initial_score), Some(7));

        let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(7)).unwrap();
        rules.run_load().unwrap();
        assert!(rules.host().config.is_campaign);
        assert_eq!(rules.host().team_setup(1).and_then(|t| t.initial_score), Some(7));
        assert_eq!(rules.host().diagnostics.unbound_total, 0);

        // Stepping one empty tick succeeds with zero errors/faults.
        let mut actions = StubActions { scores: [0; 4] };
        let queue = EventQueue::new(16);
        rules.tick(1.0 / 60.0, &queue, &mut actions);
        assert!(!rules.host().diagnostics.faulted);
        assert_eq!(actions.scores[1], 7);
    }

    #[test]
    fn entity_class_id_utf16_matches_ascii_hash_without_allocating() {
        let utf16: Vec<u16> = "IMP_Fly_CraftA".encode_utf16().collect();
        assert_eq!(entity_class_id_utf16(&utf16), Some(entity_class_id("imp_fly_crafta")));
        assert_eq!(entity_class_id_utf16(&[]), None);
    }

    #[test]
    fn bird_flock_setup_retains_signed_heights_and_bounds_type_slots() {
        let strings = ["SetNumBirdTypes", "SetBirdType", "bird", "SetBirdFlockMinHeight"];
        let code = [
            abx(5, 0, 0), abx(1, 1, 4), abc(25, 0, 2, 1),
            abx(5, 0, 1), abx(1, 1, 5), abx(1, 2, 6), abx(1, 3, 2), abc(25, 0, 4, 1),
            abx(5, 0, 3), abx(1, 1, 7), abc(25, 0, 2, 1),
            abc(27, 0, 1, 0),
        ];
        for (count, slot, size, refused) in [
            (1., 0., 1., 0), (1., 1., 1., 1), (2., 0.5, 1., 1), (2., 0., -1., 1),
            (0., 0., 1., 1), (1e20, 0., 1., 2),
        ] {
            let bytes = synthetic_chunk(&code, &strings, &[count, slot, size, -28.]);
            let chain = ScriptChain::new("birds", vec![ScriptChunk { name: "birds".into(), bytes: bytes.into() }]);
            let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(7)).unwrap();
            rules.run_load().unwrap();
            let host = rules.host();
            assert_eq!(host.birds.min_height, Some(-28.));
            assert_eq!(host.setup.min_fly_height, None);
            if refused == 0 {
                assert_eq!(host.birds.types, [Some(("bird".into(), 1.))]);
            } else {
                assert!(host.birds.types.iter().all(Option::is_none));
            }
            let diag = &rules.host().diagnostics;
            assert_eq!(diag.refused_writes, refused);
            assert_eq!(diag.unbound_total + diag.not_implemented_total + diag.ignored_platform_hints, 0);
        }
        let no_floor = [&code[..8], &code[11..]].concat();
        let bytes = synthetic_chunk(&no_floor, &strings, &[1., 0., 1., -28.]);
        let chain = ScriptChain::new("types", vec![ScriptChunk { name: "types".into(), bytes: bytes.into() }]);
        let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(7)).unwrap();
        rules.run_load().unwrap();
        assert_eq!(rules.host().diagnostics.ignored_platform_hints, 2);
        assert_eq!(rules.host().birds.min_height, None);
    }

    #[test]
    fn not_implemented_calls_record_once_per_name_and_allow_nil_named_cb() {
        // Script:
        //   SetFishType(1)
        //   DeleteEntity(1)
        //   DeleteEntity(2)
        //   GetEntityMatrix(1)
        //   OnObjectInitName(nil, "obj_a")
        //   OnFinishCaptureName(nil, "cp_a")
        //   return
        // Opcodes (Lua 5.0): LOADK=1, LOADNIL=3, GETGLOBAL=5, CALL=25, RETURN=27
        let strings = [
            "SetFishType",         // K(0)
            "DeleteEntity",      // K(1)
            "GetEntityMatrix",     // K(2)
            "OnObjectInitName",    // K(3)
            "obj_a",               // K(4)
            "OnFinishCaptureName", // K(5)
            "cp_a",                // K(6)
        ];
        let nums = [1.0, 2.0]; // K(7)=1, K(8)=2
        let code = [
            abx(5, 0, 0),    // R0 = SetFishType
            abx(1, 1, 7),    // R1 = 1
            abc(25, 0, 2, 1),// SetFishType(1)
            abx(5, 0, 1),    // R0 = DeleteEntity
            abx(1, 1, 7),    // R1 = 1
            abc(25, 0, 2, 1),// DeleteEntity(1)
            abx(5, 0, 1),    // R0 = DeleteEntity
            abx(1, 1, 8),    // R1 = 2
            abc(25, 0, 2, 1),// DeleteEntity(2)
            abx(5, 0, 2),    // R0 = GetEntityMatrix
            abx(1, 1, 7),    // R1 = 1
            abc(25, 0, 2, 2),// GetEntityMatrix(1) -> nil
            abx(5, 0, 3),    // R0 = OnObjectInitName
            abc(3, 1, 1, 0), // R1 = nil
            abx(1, 2, 4),    // R2 = "obj_a"
            abc(25, 0, 3, 2),// OnObjectInitName(nil, "obj_a") -> nil
            abx(5, 0, 5),    // R0 = OnFinishCaptureName
            abc(3, 1, 1, 0), // R1 = nil
            abx(1, 2, 6),    // R2 = "cp_a"
            abc(25, 0, 3, 2),// OnFinishCaptureName(nil, "cp_a") -> nil
            abc(27, 0, 1, 0),// RETURN
        ];
        let chunk = synthetic_chunk(&code, &strings, &nums);
        let chain = ScriptChain::new(
            "test_notimpl",
            vec![ScriptChunk {
                name: "test_notimpl".into(),
                bytes: Rc::from(chunk),
            }],
        );
        let mut rules = ScriptRules::new(chain, ScriptRulesConfig::strict(9)).unwrap();
        rules.run_load().unwrap();
        let diag = &rules.host().diagnostics;
        assert_eq!(diag.unbound_total, 0);
        assert_eq!(diag.ignored_platform_hints, 1);
        assert_eq!(diag.not_implemented_total, 3);
        assert_eq!(diag.not_implemented_calls.get("DeleteEntity"), Some(&2));
        assert_eq!(diag.not_implemented_calls.get("GetEntityMatrix"), Some(&1));
        assert!(!diag.not_implemented_calls.contains_key("OnObjectInitName"));
        assert_eq!(
            diag.notes,
            vec![
                "accepted, not implemented: DeleteEntity".to_string(),
                "accepted, not implemented: GetEntityMatrix".to_string(),
            ]
        );
        assert!(diag.errors.is_empty());
    }

    #[test]
    fn on_character_death_team_filters_the_victim_in_every_mode() {
        // Build a synthetic chunk with one child closure that calls AddTeamPoints(1, 3):
        //   OnCharacterDeathTeam(function() AddTeamPoints(1, 3) end, 1)
        // Child proto: GETGLOBAL AddTeamPoints, LOADK 1, LOADK 3, CALL, RETURN
        fn build_death_team_chunk() -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&[
                0x1B, b'L', b'u', b'a', 0x50, 0x01, 4, 4, 4, 6, 8, 9, 9, 4,
            ]);
            out.extend_from_slice(&31_415_926.0_f32.to_le_bytes());
            // Outer proto header
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&[0u8, 0u8, 0u8, 8u8]);
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            // Outer constants: K(0)="OnCharacterDeathTeam", K(1)=1.0
            out.extend_from_slice(&2u32.to_le_bytes());
            let name = "OnCharacterDeathTeam";
            out.push(4);
            out.extend_from_slice(&((name.len() + 1) as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            out.push(3);
            out.extend_from_slice(&1.0_f32.to_le_bytes());
            // 1 nested prototype
            out.extend_from_slice(&1u32.to_le_bytes());
            // Child proto header
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&[0u8, 2u8, 0u8, 8u8]); // numparams=2
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            // Child constants: K(0)="AddTeamPoints", K(1)=1.0, K(2)=3.0
            out.extend_from_slice(&3u32.to_le_bytes());
            let add_pts = "AddTeamPoints";
            out.push(4);
            out.extend_from_slice(&((add_pts.len() + 1) as u32).to_le_bytes());
            out.extend_from_slice(add_pts.as_bytes());
            out.push(0);
            out.push(3);
            out.extend_from_slice(&1.0_f32.to_le_bytes());
            out.push(3);
            out.extend_from_slice(&3.0_f32.to_le_bytes());
            // Child nested protos (0)
            out.extend_from_slice(&0u32.to_le_bytes());
            // Child code: GETGLOBAL R0,K0; LOADK R1,K1; LOADK R2,K2; CALL R0,3,1; RETURN
            let child_code = [
                abx(5, 0, 0),
                abx(1, 1, 1),
                abx(1, 2, 2),
                abc(25, 0, 3, 1),
                abc(27, 0, 1, 0),
            ];
            out.extend_from_slice(&(child_code.len() as u32).to_le_bytes());
            for &ins in &child_code {
                out.extend_from_slice(&ins.to_le_bytes());
            }
            // Outer code: GETGLOBAL R0,K0; CLOSURE(34) R1,0; LOADK R2,K1; CALL R0,3,1; RETURN
            let outer_code = [
                abx(5, 0, 0),
                abx(34, 1, 0),
                abx(1, 2, 1),
                abc(25, 0, 3, 1),
                abc(27, 0, 1, 0),
            ];
            out.extend_from_slice(&(outer_code.len() as u32).to_le_bytes());
            for &ins in &outer_code {
                out.extend_from_slice(&ins.to_le_bytes());
            }
            out
        }

        for is_campaign in [false, true] {
            let chain = ScriptChain::new(
                "test_death_team",
                vec![ScriptChunk {
                    name: "test_death_team".into(),
                    bytes: Rc::from(build_death_team_chunk()),
                }],
            );
            let mut cfg = ScriptRulesConfig::strict(11);
            cfg.is_campaign = is_campaign;
            let mut rules = ScriptRules::new(chain, cfg).unwrap();
            rules.run_load().unwrap();
            assert_eq!(
                rules.host().listener_bucket(ListenerFamily::CharacterDeathTeam).len(),
                1
            );
            assert_eq!(rules.host().diagnostics.not_implemented_total, 0);

            let mut actions = StubActions { scores: [0; 4] };
            let mut queue = EventQueue::new(16);
            let victim = Ref::<crate::gen::Character>::new(0, 1);
            let unit = crate::gen::F3UnitKey { slot: 0, generation: 1, life: 1.0 };
            queue.push(crate::battle::rules::events::Event::UnitKilled {
                unit: unit.clone(),
                victim: Some(victim),
                victim_team: 2.0,
                killer: None,
                killer_team: None,
                relation: -1.0,
            });
            rules.tick(1.0 / 60.0, &queue, &mut actions);
            assert_eq!(actions.scores[1], 0);

            let mut queue2 = EventQueue::new(16);
            queue2.push(crate::battle::rules::events::Event::UnitKilled {
                unit,
                victim: Some(victim),
                victim_team: 1.0,
                killer: None,
                killer_team: None,
                relation: -1.0,
            });
            rules.tick(1.0 / 60.0, &queue2, &mut actions);
            assert_eq!(actions.scores[1], 3);
            assert!(!rules.host().diagnostics.faulted);
        }
    }
}
