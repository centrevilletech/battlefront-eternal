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
use crate::battle::rules::events::{ObjectHandle, Reinforcements, RuleActions, RuleError};
use crate::battle::spawning::TEAM_COUNT;
use std::rc::Rc;

type Served = fn(&mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError>;

/// The command post functions by name, for a mission that calls one.
pub(super) fn served(name: &str) -> Option<Served> {
    Some(match name {
        "GetCommandPostBleedValue" => get_command_post_bleed_value,
        "GetCommandPostTeam" => get_command_post_team,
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
    /// Timer and arm generation stopped by the two armies' Conquest callbacks
    /// when every remaining reinforcement was already on the field.
    paused: [Option<(u32, u32)>; 2],
    /// Set only while dispatching this team's ObjectiveConquest timer.
    pub(super) active_bleed: Option<usize>,
    pub victory_timer: Option<(u32, i32)>,
    pub defeat_timer: Option<(u32, i32)>,
    /// Selects the last call for display. The two script fields above retain their
    /// independent values for the mission digest, even when the HUD is cleared.
    show_victory: bool,
    pub heroes: Vec<(i32, Rc<str>)>,
    pub markers: u32,
}

impl PostRules {
    /// The end timer the HUD shows: its id, the team it speaks of (none: everyone) and whether it
    /// counts to that team's victory or its defeat.
    pub(super) fn end_timer(&self) -> Option<(u32, i32, bool)> {
        let timer = if self.show_victory { self.victory_timer } else { self.defeat_timer };
        timer.map(|(id, team)| (id, team, self.show_victory))
    }

    fn set_end_timer(&mut self, victory: bool, shown: Option<(u32, i32)>) {
        self.show_victory = victory;
        if victory { self.victory_timer = shown } else { self.defeat_timer = shown }
    }

    pub(super) fn is_quiet(&self) -> bool {
        self.paused == [None; 2] && self.rates.iter().all(|r| *r == 0.0) && self.victory_timer.is_none()
            && self.defeat_timer.is_none() && self.heroes.is_empty() && self.markers == 0
    }

    /// Mixed into the host's digests only once a mission has used them, so one that never does keeps
    /// its digest (the bleed table is admission data).
    pub(super) fn digest_into(&self, h: &mut MissionDigest) {
        if self.is_quiet() { return; }
        for rate in &self.rates { h.field(&rate.to_bits()); }
        if self.paused != [None; 2] { h.field(&self.paused); }
        h.field(&(self.victory_timer, self.defeat_timer, self.markers));
        for (team, class) in &self.heroes { h.field(&(team, class.as_ref())); }
    }

    fn set_rate(&mut self, team: usize, rate: f32) {
        // A capture, neutralization or new mission decision always supersedes a pause.
        if (1..=2).contains(&team) { self.paused[team - 1] = None; }
        self.rates[team] = rate;
    }

    fn bleed(&self, name: &str, side: usize) -> Option<i32> {
        self.bleeds.iter().find(|(post, _)| post.eq_ignore_ascii_case(name)).map(|(_, values)| values[side.min(7)])
    }
}

/// Only the matching objective timer counts a reserved hero place.
/// Other script queries see actual bodies.
pub(super) fn bleed_team(host: &HostState, id: u32) -> Option<usize> {
    let timer = host.timer(id)?;
    let team = match timer.name_bytes.as_slice() {
        b"bleed1" => 1,
        b"bleed2" => 2,
        _ => return None,
    };
    let rate = host.post_rules.rates[team];
    (rate > 0. && rate == timer.rate as f32
        && host.setup.loaded_scripts.iter().any(|s| s.eq_ignore_ascii_case("objectiveconquest")))
        .then_some(team)
}

fn occupied_places(actions: &mut dyn RuleActions, team: usize) -> Result<u32, RuleError> {
    let alive = actions.team_alive(team as f64)?;
    Ok(alive.saturating_add(u32::from(actions.hero_reserved(team))))
}

fn mission_living(actions: &mut dyn RuleActions, team: i32, active_bleed: Option<usize>) -> Result<u32, RuleError> {
    if let Some(side) = active_bleed.filter(|&side| side == team as usize) {
        occupied_places(actions, side)
    } else {
        actions.team_alive(f64::from(team))
    }
}

/// ObjectiveConquest stops its own repeating timer at the living count.
/// A player leaving can return a reserve without changing a post, so there
/// may be no capture event to start the clock again. Only remember a timer
/// that the matching callback explicitly stopped at that boundary.
pub(super) fn remember_pause(
    host: &mut HostState, id: u32, expired_arm: u32, team: usize, actions: &mut dyn RuleActions,
) {
    let Some(timer) = host.timer(id) else { return };
    // Delivery alone stops a timer. An explicit StopTimer also changes its
    // generation. Leave a natural expiry or a replacement clock alone.
    if timer.running || timer.arm_gen != expired_arm.wrapping_add(1) || timer.remaining != 0. { return; }
    if host.post_rules.rates[team] != 0. { return; }
    if let (Ok(Reinforcements::Finite(n)), Ok(occupied)) =
        (actions.reinforcements(team as f64), occupied_places(actions, team))
    {
        if n > 0 && n <= occupied {
            host.post_rules.paused[team - 1] = Some((id, timer.arm_gen));
        }
    }
}

/// Re-arm the same one-unit mission clock, at its authored rate. The script
/// still applies every debit and decides whether to continue at each expiry.
pub(super) fn resume_bleed(host: &mut HostState, actions: &mut dyn RuleActions) {
    if host.post_rules.paused == [None; 2] || host.outcome.is_some() || actions.committed_outcome().is_some() { return; }
    for (index, pending) in host.post_rules.paused.into_iter().enumerate() {
        let Some((id, arm)) = pending else { continue };
        let team = index + 1;
        let Some(timer) = host.timer(id).filter(|timer| timer.arm_gen == arm && !timer.running && timer.rate > 0.) else {
            host.post_rules.paused[index] = None;
            continue;
        };
        let Ok(Reinforcements::Finite(n)) = actions.reinforcements(team as f64) else {
            host.post_rules.paused[index] = None;
            continue;
        };
        if !occupied_places(actions, team).is_ok_and(|occupied| n > occupied) { continue; }
        let rate = timer.rate;
        if !actions.start_timer(timer.rules_id(), 1. / rate) { continue; }
        let tick = host.tick;
        let timer = host.timer_mut(id).expect("the paused timer is still live");
        timer.remaining = 1.;
        timer.running = true;
        timer.started_tick = tick;
        timer.arm_gen = timer.arm_gen.wrapping_add(1);
        host.post_rules.set_rate(team, rate as f32);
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

/// `GetCommandPostTeam(post)`: the team that holds the post; nil for no such post.
fn get_command_post_team(ctx: &mut ScriptCallCtx<'_, HostState>) -> Result<(), ScriptError> {
    charge(ctx)?;
    let object = super::host_api::resolve_authoritative_object(ctx, 0, "GetCommandPostTeam")?;
    let team = object.and_then(|object| with_actions(|a| {
        a.command_post(&object)?;
        a.object_team(&object).ok()
    }).flatten());
    ctx.push_return(team.map_or(ScriptValue::Nil, |team| ScriptValue::Number(team as f32)))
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
        Some(slot) if rate.is_finite() => ctx.host_mut().post_rules.set_rate(slot, rate.max(0.0)),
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
    let active_bleed = ctx.host().post_rules.active_bleed;
    match with_actions(|a| mission_living(a, team, active_bleed)) {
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
/// victory or defeat countdown; no timer hides it. The game shows one end timer, the last one set:
/// either call without a timer hides both, and a call with another timer replaces the first.
fn end_timer(ctx: &mut ScriptCallCtx<'_, HostState>, victory: bool) -> Result<(), ScriptError> {
    charge(ctx)?;
    let timer = match ctx.arg(0) {
        ScriptValue::Number(n) => lua_to_exact_handle(n),
        _ => None,
    };
    let team = if ctx.arg(1).is_nil() { 0 } else { check_int(ctx, 1)? };
    let shown = timer.filter(|id| ctx.host().timer(*id).is_some()).map(|id| (id, team));
    ctx.host_mut().post_rules.set_end_timer(victory, shown);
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

    use crate::battle::rules::events::RuleResult;
    use crate::battle::script::ScriptChain;
    use crate::store::StrId;

    struct Team {
        tickets: Reinforcements,
        living: u32,
        hero: Option<usize>,
        starts: Vec<(StrId, f64)>,
    }

    impl RuleActions for Team {
        fn score(&self, _: f64) -> Option<u32> { None }
        fn reinforcements(&self, _: f64) -> RuleResult<Reinforcements> { Ok(self.tickets) }
        fn team_alive(&self, _: f64) -> RuleResult<u32> { Ok(self.living) }
        fn hero_reserved(&mut self, team: usize) -> bool { self.hero == Some(team) }
        fn start_timer(&mut self, id: StrId, seconds: f64) -> bool {
            self.starts.push((id, seconds));
            true
        }
    }

    fn paused_clock(team: usize, script: &str) -> (HostState, u32, Team) {
        let mut host = HostState::new(ScriptChain::new("mission", vec![]), Default::default());
        host.setup.loaded_scripts.push(script.to_owned());
        let id = host.create_timer(format!("bleed{team}").into_bytes()).unwrap();
        host.timer_mut(id).unwrap().rate = 0.25;
        let mut units = Team { tickets: Reinforcements::Finite(2), living: 2, hero: None, starts: vec![] };
        host.post_rules.set_rate(team, 0.25);
        let active = bleed_team(&host, id);
        host.post_rules.set_rate(team, 0.);
        if let Some(team) = active { remember_pause(&mut host, id, 0, team, &mut units); }
        (host, id, units)
    }

    #[test]
    fn conquest_bleed_waits_for_a_reserve_then_rearms_once_at_the_mission_rate() {
        for team in [1, 2] {
            let (mut host, id, mut units) = paused_clock(team, "ObjectiveConquest");
            assert!(!host.post_rules.is_quiet(), "the pause is part of the mission state");
            resume_bleed(&mut host, &mut units);
            assert!(units.starts.is_empty());
            units.living -= 1;
            host.tick = 81;
            resume_bleed(&mut host, &mut units);
            resume_bleed(&mut host, &mut units);
            assert_eq!(units.starts, [(StrId(id), 4.)]);
            let timer = host.timer(id).unwrap();
            assert!(timer.running);
            assert_eq!((timer.started_tick, timer.remaining), (81, 1.));
            assert_eq!(host.post_rules.rates[team], 0.25);
            assert_eq!(units.tickets, Reinforcements::Finite(2));
        }
    }

    #[test]
    fn a_hero_change_does_not_return_a_reserve_until_the_claim_lapses() {
        for n in [1, 2] {
            for deploys in [true, false] {
                let (mut host, _, mut units) = paused_clock(1, "ObjectiveConquest");
                units.tickets = Reinforcements::Finite(n);
                units.living = n - 1;
                units.hero = Some(1);
                for _ in 0..300 {
                    host.tick += 1;
                    resume_bleed(&mut host, &mut units);
                }
                assert!(units.starts.is_empty());
                units.living += u32::from(deploys);
                units.hero = None;
                resume_bleed(&mut host, &mut units);
                assert_eq!(units.starts.len(), usize::from(!deploys));
            }
        }
    }

    #[test]
    fn a_running_bleed_clock_sees_the_hero_reservation_only_for_its_own_team() {
        for team in [1, 2] {
            let (mut host, id, mut units) = paused_clock(team, "ObjectiveConquest");
            units.living = 1;
            units.hero = Some(team);
            host.post_rules.set_rate(team, 0.125);
            assert_eq!(bleed_team(&host, id), None, "a different rate is another clock");
            host.post_rules.set_rate(team, 0.25);
            let active = bleed_team(&host, id);
            assert_eq!(active, Some(team));
            assert_eq!(mission_living(&mut units, team as i32, None), Ok(1));
            assert_eq!(mission_living(&mut units, team as i32, Some(3 - team)), Ok(1));
            assert_eq!(mission_living(&mut units, team as i32, active), Ok(2));
            host.post_rules.set_rate(team, 0.);
            remember_pause(&mut host, id, 0, team, &mut units);
            resume_bleed(&mut host, &mut units);
            assert!(units.starts.is_empty());
            units.hero = None;
            resume_bleed(&mut host, &mut units);
            assert_eq!(units.starts, [(StrId(id), 4.)]);
        }
    }

    #[test]
    fn the_last_end_timer_call_counts_for_both_sides() {
        let mut rules = PostRules::default();
        let mut shows = |victory, shown| { rules.set_end_timer(victory, shown); rules.end_timer() };
        assert_eq!(shows(false, Some((7, 2))), Some((7, 2, false)));
        assert_eq!(shows(true, Some((7, 1))), Some((7, 1, true)), "the same clock, said of the other side");
        assert_eq!(shows(false, Some((7, 1))), Some((7, 1, false)), "a new label on the same clock");
        assert_eq!(shows(false, Some((9, 1))), Some((9, 1, false)), "another clock replaces it");
        assert_eq!(shows(true, None), None, "either call without a timer hides it");
        assert_eq!(rules.defeat_timer, Some((9, 1)), "the other script field survives for the digest");
    }

    #[test]
    fn a_natural_expiry_does_not_resume_a_mission_timer() {
        let (mut host, id, mut units) = paused_clock(1, "ObjectiveConquest");
        host.post_rules.set_rate(1, 0.);
        let current_arm = host.timer(id).unwrap().arm_gen;
        remember_pause(&mut host, id, current_arm, 1, &mut units);
        units.living = 1;
        resume_bleed(&mut host, &mut units);
        assert!(units.starts.is_empty());
    }

    #[test]
    fn conquest_bleed_leaves_recaptures_replaced_timers_and_other_objectives_alone() {
        for case in ["recapture", "replaced", "unlimited", "ended", "another mode"] {
            let script = if case == "another mode" { "ObjectiveCTF" } else { "objectiveconquest" };
            let (mut host, id, mut units) = paused_clock(2, script);
            units.tickets = Reinforcements::Finite(6);
            match case {
                "recapture" => host.post_rules.set_rate(2, 0.),
                "replaced" => host.timer_mut(id).unwrap().arm_gen += 1,
                "unlimited" => units.tickets = Reinforcements::Unlimited,
                "ended" => host.outcome = Some(crate::battle::script::state::BattleOutcome::Victory(1)),
                _ => {}
            }
            resume_bleed(&mut host, &mut units);
            assert!(units.starts.is_empty(), "{case}");
            assert_eq!(host.post_rules.rates[2], 0.);
        }
    }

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
