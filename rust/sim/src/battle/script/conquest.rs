//! Battlefront II (2005) command post host functions: the calls a mission's Conquest makes about posts,
//! bleeding, the living and the end timers, served when a mission calls them.
//!
//! The 2005 game captures and neutralizes posts natively (the shared post rules in `battle::posts`) and lets
//! the mission script listen (`OnFinishCapture`, `OnFinishNeutralize`, `OnCommandPostKill`,
//! `OnCommandPostRespawn`) and steer: the script sums the posts' bleed values for each team and sets the team's
//! bleed rate, which the game only keeps (for `GetBleedRate` and the HUD). The bleeding itself is the script's:
//! its own timer, set to one second at that rate, takes a ticket at each elapse while the team has more tickets
//! than living members. These functions are found by name when a mission calls them, not set as globals, so a
//! mission that never calls them keeps the same script state.

use super::adapter::{check_int, lua_to_exact_handle, with_actions, ScriptCallCtx, ScriptError, ScriptValue};
use super::host_api::{charge, record_rule_error, register_listener, release_listener_family, team_slot};
use super::state::{HostState, ListenerFamily, MissionDigest};
use crate::battle::rules::events::{ObjectHandle, RuleError};
use crate::battle::spawning::TEAM_COUNT;
use std::rc::Rc;

type Served = fn(&mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError>;

/// The command post functions by name, for a mission that calls one.
pub(super) fn served(name: &str) -> Option<Served> {
    Some(match name {
        "GetCommandPostBleedValue" => get_command_post_bleed_value,
        "SetBleedRate" => set_bleed_rate,
        "GetBleedRate" => get_bleed_rate,
        "GetNumTeamMembersAlive" => get_num_team_members_alive,
        "OnFinishCapture" => |ctx| register_listener(ctx, 0, ListenerFamily::FinishCapture, None, 0),
        "OnFinishNeutralize" => |ctx| register_listener(ctx, 0, ListenerFamily::FinishNeutralize, None, 0),
        "OnCommandPostKill" => |ctx| register_listener(ctx, 0, ListenerFamily::CommandPostKill, None, 0),
        "OnCommandPostRespawn" => |ctx| register_listener(ctx, 0, ListenerFamily::CommandPostRespawn, None, 0),
        "ReleaseFinishCapture" => |ctx| release_listener_family(ctx, ListenerFamily::FinishCapture),
        "ReleaseFinishNeutralize" => |ctx| release_listener_family(ctx, ListenerFamily::FinishNeutralize),
        "ReleaseCommandPostKill" => |ctx| release_listener_family(ctx, ListenerFamily::CommandPostKill),
        "ReleaseCommandPostRespawn" => |ctx| release_listener_family(ctx, ListenerFamily::CommandPostRespawn),
        "SetVictoryTimer" => |ctx| end_timer(ctx, true),
        "SetDefeatTimer" => |ctx| end_timer(ctx, false),
        "MapAddEntityMarker" => |ctx| { count_marker(ctx); super::host_api::host_map_add_entity_marker(ctx) },
        "MapRemoveEntityMarker" => |ctx| { count_marker(ctx); super::host_api::host_map_remove_entity_marker(ctx) },
        "SetHeroClass" => set_hero_class,
        _ => return None,
    })
}

/// The side a team's name selects for a post's bleed value, in the game's order: neutral, alliance,
/// empire, republic, cis, any other name, heroes, villains.
pub(crate) fn bleed_side(name: Option<&str>) -> usize {
    match name.map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("neutral") => 0,
        Some("all" | "alliance") => 1,
        Some("imp" | "empire") => 2,
        Some("rep" | "republic") => 3,
        Some("cis") => 4,
        Some("hero" | "heroes") => 6,
        Some("villain" | "villains") => 7,
        Some(_) => 5,
    }
}

/// Command post state of a mission: the posts' prepared bleed values by side (set at admission, the
/// same for every life of the battle), the bleed rate each team was given, the HUD's end timers and each
/// team's hero class.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PostRules {
    pub bleeds: Vec<(Rc<str>, [i32; 8])>,
    pub rates: [f32; TEAM_COUNT],
    pub victory_timer: Option<(u32, i32)>,
    pub defeat_timer: Option<(u32, i32)>,
    pub heroes: Vec<(i32, Rc<str>)>,
    pub markers: u32,
}

impl PostRules {
    pub(super) fn is_quiet(&self) -> bool {
        self.rates.iter().all(|r| *r == 0.0) && self.victory_timer.is_none()
            && self.defeat_timer.is_none() && self.heroes.is_empty() && self.markers == 0
    }

    /// Mixed into the host's digests only once a mission has used them, so one that never does keeps
    /// its digest (the bleed table is admission data).
    pub(super) fn digest_into(&self, h: &mut MissionDigest) {
        if self.is_quiet() { return; }
        for rate in &self.rates { h.field(&rate.to_bits()); }
        h.field(&(self.victory_timer, self.defeat_timer, self.markers));
        for (team, class) in &self.heroes { h.field(&(team, class.as_ref())); }
    }

    fn bleed(&self, name: &str, side: usize) -> Option<i32> {
        self.bleeds.iter().find(|(post, _)| post.eq_ignore_ascii_case(name)).map(|(_, values)| values[side.min(7)])
    }
}

/// The name of the post an argument names: a name, or a post handle.
fn post_name(ctx: &mut ScriptCallCtx<'_, HostState>, idx: usize) -> Option<String> {
    match ctx.arg(idx) {
        ScriptValue::String(id) => ctx.vm().string_str(id).map(str::to_owned),
        ScriptValue::Userdata(uid) => {
            let (tag, payload) = ctx.vm().userdata_info(uid)?;
            let object: ObjectHandle = ctx.host().decode_object(tag, payload)?;
            with_actions(|a| a.object_name(&object).map(str::to_owned).ok()).flatten()
        }
        _ => None,
    }
}

/// `GetCommandPostBleedValue(post, team)`: the post's bleed value for the side the team's name selects;
/// nil for no such post.
fn get_command_post_bleed_value(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 1)?;
    let Some(name) = post_name(ctx, 0) else {
        record_rule_error(ctx.host_mut(), RuleError::UnknownName, "GetCommandPostBleedValue");
        return ctx.push_return(ScriptValue::Nil);
    };
    let host = ctx.host();
    let side = bleed_side(host.setup.teams.get(&team).and_then(|t| t.name.as_deref()));
    match host.post_rules.bleed(&name, side) {
        Some(value) => ctx.push_return(ScriptValue::Number(value as f32)),
        None => {
            record_rule_error(ctx.host_mut(), RuleError::UnknownName, "GetCommandPostBleedValue");
            ctx.push_return(ScriptValue::Nil)
        }
    }
}

fn set_bleed_rate(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let rate = ctx.check_number(1)?;
    match team_slot(team) {
        Some(slot) if rate.is_finite() => ctx.host_mut().post_rules.rates[slot] = rate.max(0.0),
        _ => record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetBleedRate"),
    }
    Ok(())
}

fn get_bleed_rate(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let rate = team_slot(team).map_or(0.0, |slot| ctx.host().post_rules.rates[slot]);
    ctx.push_return(ScriptValue::Number(rate))
}

/// `GetNumTeamMembersAlive(team)`: the team's members with a living body, heroes among them.
fn get_num_team_members_alive(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    match with_actions(|a| a.team_alive(f64::from(team))) {
        Some(Ok(n)) => ctx.push_return(ScriptValue::Number(n as f32)),
        Some(Err(err)) => {
            record_rule_error(ctx.host_mut(), err, "GetNumTeamMembersAlive");
            ctx.push_return(ScriptValue::Nil)
        }
        None => {
            record_rule_error(ctx.host_mut(), RuleError::NotAvailable, "GetNumTeamMembersAlive");
            ctx.push_return(ScriptValue::Nil)
        }
    }
}

/// `SetVictoryTimer(timer, team)` / `SetDefeatTimer(timer, team)`: the timer the HUD shows as the team's
/// victory or defeat countdown; no timer hides it.
fn end_timer(ctx: &mut ScriptCallCtx<'_, HostState>, victory: bool) -> Result<(), ScriptError> {
    charge(ctx)?;
    let timer = match ctx.arg(0) {
        ScriptValue::Number(n) => lua_to_exact_handle(n),
        _ => None,
    };
    let team = if ctx.arg(1).is_nil() { 0 } else { check_int(ctx, 1)? };
    let shown = timer.filter(|id| ctx.host().timer(*id).is_some()).map(|id| (id, team));
    let rules = &mut ctx.host_mut().post_rules;
    if victory { rules.victory_timer = shown } else { rules.defeat_timer = shown }
    Ok(())
}

/// A minimap marker on an object: drawn by the map screen, nothing in the battle's rules.
/// An entity marker call counted for the HUD; the marker itself is recorded by the
/// script host's marker call, which charges the call once.
fn count_marker(ctx: &mut ScriptCallCtx<'_, HostState>) {
    let host = ctx.host_mut();
    host.post_rules.markers = host.post_rules.markers.saturating_add(1);
}

/// `SetHeroClass(team, class)`: the team's hero, kept for the hero rules.
fn set_hero_class(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let team = check_int(ctx, 0)?;
    let class = match ctx.arg(1) {
        ScriptValue::String(id) => ctx.vm().string_str(id).map(|s| Rc::<str>::from(s.to_ascii_lowercase())),
        _ => None,
    };
    let Some(class) = class.filter(|_| team_slot(team).is_some()) else {
        record_rule_error(ctx.host_mut(), RuleError::InvalidValue, "SetHeroClass");
        return Ok(());
    };
    let heroes = &mut ctx.host_mut().post_rules.heroes;
    heroes.retain(|(t, _)| *t != team);
    heroes.push((team, class));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_name_selects_its_side_for_a_post_bleed_value() {
        assert_eq!([None, Some("all"), Some("Imp"), Some("rep"), Some("CIS"), Some("locals"), Some("hero"), Some("villain")]
            .map(bleed_side), [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn a_post_bleed_value_is_found_by_name_and_side() {
        let rules = PostRules { bleeds: vec![("Gate".into(), [0, 1, 2, 3, 4, 5, 6, 7])], ..Default::default() };
        assert_eq!(rules.bleed("gate", 3), Some(3));
        assert_eq!(rules.bleed("gate", 9), Some(7));
        assert_eq!(rules.bleed("tower", 1), None);
        assert!(rules.is_quiet());
    }
}
