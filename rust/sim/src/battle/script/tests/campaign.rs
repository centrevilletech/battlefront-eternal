//! Original Lua 5.0 test mission with a human-gated first objective.
use super::*;
use super::super::extended::tests::{abc, abx, asbx, chunk_with_functions as chunk};

pub(super) fn fixture() -> Vec<u8> {
    let get = |r, k| abx(5, r, k);
    let load = |r, k| abx(1, r, k);
    let call = |r, n: u32| abc(25, r, n + 1, 1);
    let ret = abc(27, 0, 1, 0);
    // CompleteObjective("bridge"); MissionVictory(1)
    let finish = chunk(&[
        get(0, 0), load(1, 1), call(0, 1),
        get(0, 2), load(1, 3), call(0, 1), ret,
    ], &["CompleteObjective", "bridge", "MissionVictory"], &[1.], 1, &[]);
    // Only the post's actual return releases the AI.
    let reopened = chunk(&[
        get(1, 0), load(2, 1), abc(2, 3, 1, 0), call(1, 2), ret,
    ], &["AllowAISpawn"], &[1.], 1, &[]);
    // Activate the objective, restore the post and run the completion timer.
    let start = chunk(&[
        // Retime an active wave and point the post at a different map path.
        get(0, 8), load(1, 13), load(2, 14), call(0, 2),
        get(0, 0), load(1, 12), load(2, 1), call(0, 2),
        get(0, 2), load(1, 1), call(0, 1),
        get(0, 3), load(1, 7), call(0, 1),
        get(0, 9), load(1, 7), load(2, 10), load(3, 11), call(0, 3),
        get(0, 4), abx(34, 1, 0), get(2, 5), call(0, 2),
        get(0, 6), get(1, 5), call(0, 1), ret,
    ], &["AddMissionObjective", "bridge", "ActivateObjective", "RespawnObject",
        "OnTimerElapse", "finish", "StartTimer", "cp_north", "SetSpawnDelay",
        "SetProperty", "SpawnPath", "FIRST"], &[1., 4., 0.25], 1, &[finish]);
    // The campaign waits for character zero, then checks its human flag.
    // ReleaseCharacterSpawn(first); OnTimerElapse(start, opening); StartTimer(opening)
    let spawn = chunk(&[
        load(1, 17), abc(21, 1, 0, 1), asbx(20, 0, 1), ret,
        get(1, 0), abc(0, 2, 0, 0), abc(25, 1, 2, 2),
        abc(24, 1, 1, 1), asbx(20, 0, 1), ret,
        get(1, 1), get(2, 2), call(1, 1),
        get(1, 6), load(2, 7), call(1, 1),
        // No team-two post is available. Place the first reserve at path point 0.
        get(1, 6), load(2, 8), call(1, 1),
        get(1, 9), load(2, 16), load(3, 17), abc(25, 1, 3, 2),
        get(2, 10), abc(0, 3, 1, 0),
        get(4, 11), load(5, 12), load(6, 17), abc(25, 4, 3, 2), call(2, 2),
        get(2, 13), get(3, 14), abc(0, 4, 1, 0), abc(25, 3, 2, 2),
        load(4, 15), load(5, 17), call(2, 3),
        get(1, 3), abx(34, 2, 0), get(3, 4), call(1, 2),
        get(1, 5), get(2, 4), call(1, 1), ret,
    ], &["IsCharacterHuman", "ReleaseCharacterSpawn", "first", "OnTimerElapse",
        "opening", "StartTimer", "KillObject", "cp_north", "cp_south", "GetTeamMember",
        "SpawnCharacter", "GetPathPoint", "south_spawn", "SetProperty", "GetCharacterUnit",
        "CapturePosts"], &[2., 0.], 1, &[start]);
    // Track team-two deployments independently of the human listener.
    let count = chunk(&[
        get(1, 0), get(2, 1), abc(0, 3, 0, 0), abc(25, 2, 2, 2),
        load(3, 2), call(1, 2), ret,
    ], &["AddTeamPoints", "GetCharacterTeam"], &[1.], 1, &[]);
    let post = chunk(&[
        get(0, 0), load(1, 1), abc(25, 0, 2, 2), abx(7, 0, 1),
        get(0, 0), load(1, 2), abc(25, 0, 2, 2), abx(7, 0, 2),
        get(0, 3), get(1, 1), load(2, 11), call(0, 2),
        get(0, 3), get(1, 2), load(2, 12), call(0, 2),
        get(0, 4), abx(34, 1, 0), abc(25, 0, 2, 2), abx(7, 0, 5),
        get(0, 6), abx(34, 1, 1), load(2, 13), call(0, 2),
        get(0, 7), load(1, 12), call(0, 1),
        get(0, 8), abx(34, 1, 2), call(0, 1),
        get(0, 9), load(1, 10), load(2, 13), abc(2, 3, 0, 0), call(0, 3), ret,
    ], &["CreateTimer", "opening", "finish", "SetTimerValue", "OnCharacterSpawn",
        "first", "OnCharacterSpawnTeam", "UnlockHeroForTeam", "OnCommandPostRespawn",
        "AICanCaptureCP", "CP_NORTH"], &[3., 1., 2.], 0, &[spawn, count, reopened]);
    // The era default points at team 2. Only the attacking team can start
    // the mission. The human may deploy while the team's bots are held.
    chunk(&[
        get(0, 0), load(1, 1), call(0, 1), get(0, 2), call(0, 0),
        get(0, 3), load(1, 12), load(2, 4), call(0, 2),
        get(0, 5), load(1, 11), call(0, 1),
        get(0, 6), load(1, 11), abc(2, 2, 0, 0), call(0, 2),
        get(0, 7), load(1, 12), load(2, 13), load(3, 12), call(0, 3),
        // Two steps set every difficulty, a named one only its own.
        get(0, 8), load(1, 11), load(2, 12), call(0, 2),
        get(0, 8), load(1, 11), load(2, 14), load(3, 9), call(0, 3),
        abx(34, 0, 0), abx(7, 0, 10), ret,
    ], &["ScriptCB_DoFile", "01_arena_roster", "ConfigureArenaTeams", "SetTeamName", "rep",
        "SetAttackingTeam", "AllowAISpawn", "SetSpawnDelayTeam", "SetAIDifficulty", "hard",
        "ScriptPostLoad"], &[1., 2., 0.25, -3.], 0, &[post])
}

fn admit_campaign(
    files: &dyn bfe_content::files::Files,
    options: &crate::world::admit::Options,
    selection: &crate::world::admit::mission::MissionSelection,
    bots_per_team: Option<u32>,
) -> (Box<Root>, u32, WorldClockState, u32) {
    use crate::world::admit::mission::*;
    let mut w = Root::new();
    let (admitted, _, _) = admit_developer_mission(
        &mut w, files, options, selection,
        MissionPreferences { bots_per_team, ..Default::default() },
    ).unwrap();
    w.step_init(&admitted.setup);
    let player = admitted.handles.player;
    w.bind_mission_deployment(player).unwrap();
    let clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
    (w, admitted.units, clock, player)
}

fn deploy(w: &mut Root, player: u32) {
    let choice = w.mission_deployment_choice().expect("the campaign starts on the deployment screen");
    assert_eq!(choice.team, 1.);
    let command = F4ConnectionCommand {
        op: F4ConnectionOp::Spawn,
        target: w.input.players.pool.get(player as usize).unwrap().character.clone().unwrap(),
        class_name: choice.class_name,
        post: choice.post,
        ..Default::default()
    };
    w.sim.calls.result(F4ConnectionCommand::WORDS, |row, heap| command.put(row, heap));
    crate::battle::f4_connections::f4_connection_command_in(w).unwrap();
    assert!(w.local_mission_connection().unwrap().accepted);
}

#[test]
fn waiting_at_deployment_does_not_start_the_human_objective() {
    let (files, options, selection) = flat_files(FlatMission { mode: "c", ..FlatMission::invented() }, 11, false);
    let (mut w, units, mut clock, _) = admit_campaign(&files, &options, &selection, Some(3));
    let local = crate::battle::f4_connections::local_mission(&w.battle).unwrap();
    assert_eq!(w.mission_view().unwrap().host.character(0).unwrap().sim_ref, local);
    for tick in 1..=220 { flat_step(&mut w, units, &mut clock, tick); }
    let host = w.mission_view().unwrap().host;
    assert!(host.diagnostics.errors.is_empty(), "{:?}", host.diagnostics);
    assert!(host.scores()[2] > 0, "enemy spawns were delivered");
    assert!(host.objectives.is_empty());
    assert!(host.campaign.ai_spawn_disabled[1]);
    assert!(w.mission_deployment_choice().is_some());
}

#[test]
fn campaign_human_spawn_starts_one_delayed_objective_and_releases_the_team() {
    let (files, options, selection) = flat_files(FlatMission { mode: "c", ..FlatMission::invented() }, 11, false);
    let (mut w, units, mut clock, player) = admit_campaign(&files, &options, &selection, Some(3));
    deploy(&mut w, player);
    let mut activated = None;
    for tick in 1..=260 {
        flat_step(&mut w, units, &mut clock, tick);
        let host = w.mission_view().unwrap().host;
        assert!(host.diagnostics.errors.is_empty(), "{:?}", host.diagnostics);
        assert_eq!(host.diagnostics.not_implemented_total, 0);
        assert_eq!(host.diagnostics.unbound_total, 0);
        if tick == 1 {
            let human = w.local_mission_connection().unwrap().unit.unwrap();
            let body = w.sim.store.unit.get(human).unwrap();
            assert!(body.alive && body.team == 1.);
        }
        if tick == 3 {
            assert!(w.sim.store.post.iter().all(|(_, post)| !post.active));
            let (body, captures) = host.campaign.unit_capture.values().next().unwrap();
            assert!(!captures);
            assert_eq!(body.validate(&w.sim.store).unwrap().team, 2.);
            // The other bots count him out as the meter does, though his class takes posts.
            let bot = body.reference();
            assert!(f4_tail::captures_posts_in(&w.battle, w.sim.store.unit.get(bot).unwrap().class_def));
            assert!(!f4_tail::bot_captures_in(&w.battle, &w.sim.store, bot, None));
        }
        if tick < 180 {
            assert!(host.objectives.is_empty());
            assert!(!w.sim.store.character.iter().any(|(_, c)| !c.human && c.team == 1. && c.unit.is_some()));
        }
        if host.objectives.iter().any(|o| o.active) { activated.get_or_insert(tick); }
        if host.outcome.is_some() { break; }
    }
    let host = w.mission_view().unwrap().host;
    assert!(matches!(activated, Some(181..=183)), "{activated:?} {:?}", host.diagnostics);
    assert_eq!(host.objectives.len(), 1);
    assert!(host.objectives[0].completed && !host.objectives[0].active);
    assert_eq!(host.outcome, Some(BattleOutcome::Victory(1)));
    assert!(host.listener_bucket(ListenerFamily::CharacterSpawn).iter().all(|slot| slot.timer_id == 2));
    assert!(w.sim.store.character.iter().any(|(_, c)| !c.human && c.team == 1. && c.unit.is_some()));
    assert_eq!(host.scores()[1], 0);
    assert_eq!(host.scores()[2], 1);
    // The fixture has no hero class, so no ordinary unit is offered in its place.
    assert!(host.campaign.unlock_hero[1]);
    assert!(!host.campaign.ai_spawn_disabled[1]);
    assert_eq!(host.campaign.capture.len(), 1);
    let north = host.campaign.capture[0].1.unwrap();
    assert!(w.sim.store.post.get(north).unwrap().active);
    assert_eq!(host.campaign.capture[0].2, 1 << 2);
    let south = w.sim.store.post.iter().map(|(post, _)| post).find(|post| *post != north).unwrap();
    let limits = &w.battle.capture_limits;
    assert_eq!([limits.bars(north, 2.), limits.bars(north, 1.), limits.bars(south, 2.)], [true, false, false]);
    let ally = w.sim.store.character.iter().filter(|(_, c)| !c.human && c.team == 1.).find_map(|(_, c)| c.unit).unwrap();
    assert!(f4_tail::bot_captures_in(&w.battle, &w.sim.store, ally, Some(SpawnPost::Post(north))));
    assert_eq!(host.campaign.team_delay[2], Some((2., 0.25)));
    let path = w.sim.store.post.get(north).unwrap().ai.as_ref().unwrap().spawn_path.as_ref().unwrap();
    assert_eq!(path.points, [[0.; 4]]);
    assert!(host.campaign.pending_delay.is_none());
    assert_eq!(host.campaign.difficulty, [Some((1., 2.)), Some((1., 2.)), Some((1., -3.))]);
    let difficulty = w.ai.battle().unwrap().settings.difficulty.borrow();
    assert_eq!((difficulty.player_skill, difficulty.enemy_skill), (12., 14.));
}

#[test]
fn character_zero_is_reserved_for_one_local_campaign_generation() {
    for (is_campaign, network) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut host = HostState::new(probe_chain("players", &[]), ScriptRulesConfig {
            is_campaign, network, ..Default::default()
        });
        let first = Ref::new(3, 1);
        let replacement = Ref::new(3, 2);
        assert_eq!(host.ensure_character(Ref::new(0, 1), 2, Some(false)), Some((1, false)));
        assert!(host.character(0).is_none());
        let local = is_campaign && !network;
        let handle = if local { 0 } else { 2 };
        assert_eq!(host.ensure_character(first, 1, Some(true)), Some((handle, true)));
        assert_eq!(host.ensure_character(first, 2, None), Some((handle, true)));
        assert_eq!(host.character(handle).unwrap().last_team, 2);
        assert_eq!(host.ensure_character(replacement, 1, Some(true)), Some((if local { 2 } else { 3 }, true)));
        assert_eq!(host.character(handle).unwrap().sim_ref, first);
        assert_eq!(host.character(0).is_some(), local);
        assert_eq!(host.character(1).unwrap().sim_ref.slot, 0);
    }
    assert_eq!(adapter::lua_to_exact_handle(0.), None);
}

#[test]
fn campaign_player_round_trips_through_unit_lookup_and_death_credit() {
    let get = |r, k| abx(5, r, k);
    let load = |r, k| abx(1, r, k);
    let ret = abc(27, 0, 1, 0);
    // A nil killer awards the victim team one point. A human killer earns ten.
    let death = chunk(&[
        abc(3, 2, 2, 0), abc(21, 0, 1, 2), asbx(20, 0, 5),
        get(2, 0), load(3, 3), load(4, 4), abc(25, 2, 3, 1), ret,
        get(2, 1), abc(0, 3, 1, 0), abc(25, 2, 2, 2),
        abc(24, 2, 2, 1), asbx(20, 0, 1), ret,
        get(2, 0), get(3, 2), abc(0, 4, 1, 0), abc(25, 3, 2, 2),
        load(4, 5), abc(25, 2, 3, 1), ret,
    ], &["AddTeamPoints", "IsCharacterHuman", "GetCharacterTeam"], &[2., 1., 10.], 2, &[]);
    // GetTeamMember(1, 0) must yield zero, which GetCharacterUnit accepts.
    let setup = chunk(&[
        get(0, 0), abx(34, 1, 0), abc(25, 0, 2, 1),
        get(0, 1), load(1, 5), load(2, 6), abc(25, 0, 3, 2),
        load(1, 6), abc(21, 1, 0, 1), asbx(20, 0, 1), ret,
        get(1, 2), get(2, 3), abc(0, 3, 0, 0), abc(25, 2, 2, 2),
        load(3, 4), load(4, 6), abc(25, 1, 4, 1), ret,
    ], &["OnCharacterDeath", "GetTeamMember", "SetProperty", "GetCharacterUnit", "CapturePosts"],
        &[1., 0.], 0, &[death]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);
    let mut w = synthetic_world();
    let (enemy, victim) = spawn_soldier(&mut w, 2., false);
    let (body, human) = spawn_soldier(&mut w, 1., true);
    let config = ScriptRulesConfig { is_campaign: true, ..Default::default() };
    admit_test_script(&mut w, probe_chain("players", &script), config, "c", None, vec![]);
    let host = w.mission_view().unwrap().host;
    let (unit, captures) = &host.campaign.unit_capture[&human.slot];
    assert!(!captures && unit.reference() == body);
    for (killer, killer_team, scores) in [
        (None, None, [0, 1]),
        (None, Some(1.), [0, 1]),
        (Some(human), Some(1.), [10, 1]),
    ] {
        w.battle.rule_events.as_mut().unwrap().push(rules::events::Event::UnitKilled {
            unit: F3UnitKey::of(enemy, w.sim.store.unit.get(enemy).unwrap()),
            victim: Some(victim), victim_team: 2., killer, killer_team, relation: -1.,
        });
        tick_world(&mut w, 1. / 60.);
        let host = w.mission_view().unwrap().host;
        assert!(host.diagnostics.errors.is_empty(), "{:?}", host.diagnostics);
        assert_eq!(&host.scores()[1..=2], &scores);
    }
}

#[test]
fn ambush_unit_ai_damage_threshold_tracks_only_the_bound_life() {
    use crate::combat::world::DamageKind::{Hit, Ordered};
    let get = |r, k| abx(5, r, k);
    let load = |r, k| abx(1, r, k);
    let ret = abc(27, 0, 1, 0);
    // A delayed callback retains the original GetCharacterUnit userdata.
    let retry = chunk(&[
        get(0, 0), get(1, 1), load(2, 2), abc(25, 0, 3, 1), ret,
    ], &["SetAIDamageThreshold", "body"], &[1.], 0, &[]);
    let setup = chunk(&[
        get(0, 0), get(1, 1), load(2, 9), load(3, 10), abc(25, 1, 3, 2),
        abc(25, 0, 2, 2), abx(7, 0, 2),
        get(0, 3), get(1, 2), load(2, 11), abc(25, 0, 3, 1),
        get(0, 4), load(1, 5), abc(25, 0, 2, 2),
        get(1, 6), abc(0, 2, 0, 0), load(3, 12), abc(25, 1, 3, 1),
        get(1, 7), abx(34, 2, 0), abc(0, 3, 0, 0), abc(25, 1, 3, 1),
        get(1, 8), abc(0, 2, 0, 0), abc(25, 1, 2, 1), ret,
    ], &["GetCharacterUnit", "GetTeamMember", "body", "SetAIDamageThreshold",
        "CreateTimer", "retry", "SetTimerValue", "OnTimerElapse", "StartTimer"],
        &[5., 0., 0.5, 1.], 0, &[retry]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);
    let mut w = synthetic_world();
    w.movement.select_family(GameFamily::Swbf2).unwrap();
    let (player, _) = spawn_soldier(&mut w, 1., true);
    w.sim.store.unit.get_mut(player).unwrap().human = true;
    let (bot, _) = spawn_soldier(&mut w, 1., false);
    let (target, _) = spawn_soldier(&mut w, 5., false);
    let shot = w.sim.store.owner_snapshot.insert(OwnerSnapshot { human: false, ..Default::default() });
    admit_test_script(&mut w, probe_chain("ambush", &script), Default::default(), "c", None, vec![]);
    let diagnostics = &w.mission_view().unwrap().host.diagnostics;
    assert!(diagnostics.errors.is_empty(), "{diagnostics:?}");
    let hurt = |w: &mut Root, amount, attacker, kind| {
        f3::with_services_in(w, |w, services| {
            crate::combat::live::burn_damage_in(w, target, amount, attacker, services, kind);
        });
        w.sim.store.unit.get(target).unwrap().combat.health
    };
    assert_eq!(hurt(&mut w, 30., Attacker::Unit(bot), Hit), 70.);
    assert_eq!(hurt(&mut w, 90., Attacker::OwnerSnapshot(shot), Hit), 50.);
    assert_eq!(hurt(&mut w, 10., Attacker::Unit(player), Hit), 40.);
    assert_eq!(hurt(&mut w, 90., Attacker::Unit(bot), Hit), 40.);
    assert_eq!(w.sim.store.unit.get(target).unwrap().combat.last_attacker, Attacker::Unit(player));
    assert_eq!(hurt(&mut w, 10., Attacker::Unit(bot), Ordered), 30.);
    let body = w.sim.store.unit.get_mut(target).unwrap();
    body.generation += 1.;
    body.combat.health = 100.;
    for _ in 0..2 { tick_world(&mut w, 1.); }
    let diagnostics = &w.mission_view().unwrap().host.diagnostics;
    assert_eq!(diagnostics.refused_writes, 1, "{diagnostics:?}");
    assert!(diagnostics.errors.iter().any(|e| e.message.contains("StaleHandle")));
    assert_eq!(hurt(&mut w, 90., Attacker::Unit(bot), Hit), 10.);
}

// SetProperty(GetCharacterUnit(GetTeamMember(5, 0)), name, value). The
// timer deliberately reuses the saved userdata after death or respawn.
fn unit_health_script(writes: &[(&str, f32)]) -> Vec<u8> {
    let get = |r, k| abx(5, r, k);
    let load = |r, k| abx(1, r, k);
    let ret = abc(27, 0, 1, 0);
    let retry = chunk(&[
        get(0, 0), get(1, 1), load(2, 2), load(3, 4), abc(25, 0, 4, 1),
        get(0, 0), get(1, 1), load(2, 3), load(3, 4), abc(25, 0, 4, 1), ret,
    ], &["SetProperty", "body", "MaxHealth", "CurHealth"], &[10.], 0, &[]);
    let mut strings = vec!["GetCharacterUnit", "GetTeamMember", "body", "SetProperty",
        "CreateTimer", "retry", "SetTimerValue", "OnTimerElapse", "StartTimer"];
    let first = strings.len() as u32;
    strings.extend(writes.iter().map(|&(key, _)| key));
    let n = strings.len() as u32;
    let mut numbers = vec![5., 0., 1.];
    let mut code = vec![
        get(0, 0), get(1, 1), load(2, n), load(3, n + 1), abc(25, 1, 3, 2),
        abc(25, 0, 2, 2), abx(7, 0, 2),
    ];
    for (i, &(_, value)) in writes.iter().enumerate() {
        code.extend([get(0, 3), get(1, 2), load(2, first + i as u32),
            load(3, n + numbers.len() as u32), abc(25, 0, 4, 1)]);
        numbers.push(value);
    }
    code.extend([
        get(0, 4), load(1, 5), abc(25, 0, 2, 2),
        get(1, 6), abc(0, 2, 0, 0), load(3, n + 2), abc(25, 1, 3, 1),
        get(1, 7), abx(34, 2, 0), abc(0, 3, 0, 0), abc(25, 1, 3, 1),
        get(1, 8), abc(0, 2, 0, 0), abc(25, 1, 2, 1), ret,
    ]);
    let setup = chunk(&code, &strings, &numbers, 0, &[retry]);
    chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup])
}

#[test]
fn scripted_unit_health_replicates_and_restores_the_original_maximum_on_respawn() {
    use crate::wire::store_capture;
    struct Infantry;
    impl store_capture::World for Infantry {
        fn walk(&self, _: Ref<Vehicle>) -> (f64, f64) { unreachable!() }
        fn remote_count(&self) -> usize { 0 }
        fn remote(&self, _: usize) -> Option<(u32, Ref<ReconDroid>)> { None }
        fn turret_count(&self) -> usize { 0 }
        fn turret(&self, _: usize) -> Option<store_capture::Turret> { None }
    }
    let script = unit_health_script(&[("MaxHealth", 200.), ("MaxHealth", 4000.), ("CurHealth", 4000.)]);
    let mut w = synthetic_world();
    w.movement.select_family(GameFamily::Swbf2).unwrap();
    let (target, who) = spawn_soldier(&mut w, 5., false);
    let class = w.sim.strings.intern_str("scripted_hero");
    w.sim.store.character.get_mut(who).unwrap().hero = Some(true);
    let u = w.sim.store.unit.get_mut(target).unwrap();
    u.class_name = class;
    u.hero = true;
    u.shapes = vec![HitShape::default(); 8];
    admit_test_script(&mut w, probe_chain("health", &script), Default::default(), "xl", None, vec![]);
    let diagnostics = &w.mission_view().unwrap().host.diagnostics;
    assert!(diagnostics.errors.is_empty(), "{diagnostics:?}");
    let mut capture = store_capture::Capture::new(&WireStoreSetup {
        classes: vec![WireStoreName { name: class, id: 1 }],
        entity_capacity: 2, record_capacity: 4, ..Default::default()
    }, &w.sim.strings).unwrap();
    let mut check = |w: &Root, expected| {
        let u = w.sim.store.unit.get(target).unwrap();
        assert!(u.hero);
        assert_eq!((u.combat.max_health, u.combat.health), (expected, expected));
        assert_eq!(crate::units::module::original_max_health_in(&w.units, target).is_some(), expected == 4000.);
        let recycled = Ref::new(target.slot, target.gen.wrapping_add(1));
        assert!(crate::units::module::original_max_health_in(&w.units, recycled).is_none());
        capture.capture(&w.sim.store, &Default::default(), &Infantry, &Default::default()).unwrap();
        let row = capture.records().iter().find(|r| r.kind == WireRecordKind::Soldier && r.generation == u.generation).unwrap();
        assert_eq!((row.id, row.health), (f64::from(target.slot), Some(expected)));
    };
    check(&w, 4000.);
    f3::with_services_in(&mut w, |w, services| {
        let mut services = services.unwrap();
        f3::remove_native_in(w, target, services.reborrow());
        assert_eq!(f3::acquire_native_in(w, class), Some(target));
        f3::spawn_native_in(w, target, who, [0.; 3], 0., services);
        w.sim.store.character.get_mut(who).unwrap().unit = Some(target);
    });
    check(&w, 100.);
    for _ in 0..2 { tick_world(&mut w, 1.); }
    let diagnostics = &w.mission_view().unwrap().host.diagnostics;
    assert_eq!(diagnostics.refused_writes, 2, "{diagnostics:?}");
    assert!(diagnostics.errors.iter().all(|e| e.message.contains("StaleHandle")));
    check(&w, 100.);
}

#[test]
fn scripted_unit_health_clamps_without_killing_or_reviving_a_body() {
    for (writes, expected, refused) in [
        (&[("MaxHealth", 4000.)][..], (4000., 100.), 0),
        (&[("CurHealth", 120.), ("mAxHeAlTh", 50.)], (50., 50.), 0),
        (&[("CurHealth", 4000.)], (100., 100.), 0),
        (&[("MaxHealth", 1e9), ("CurHealth", 1e9)], (65535., 65535.), 0),
        (&[("curhealth", 0.1)], (100., 1.), 0),
        (&[("MaxHealth", 0.), ("CurHealth", 0.), ("MaxHealth", -1.), ("CurHealth", -1.)], (100., 100.), 4),
        (&[("MaxHealth", f32::INFINITY), ("CurHealth", f32::NAN)], (100., 100.), 2),
    ] {
        let mut w = synthetic_world();
        w.movement.select_family(GameFamily::Swbf2).unwrap();
        let (target, _) = spawn_soldier(&mut w, 5., false);
        let script = unit_health_script(writes);
        admit_test_script(&mut w, probe_chain("health", &script), Default::default(), "xl", None, vec![]);
        let diagnostics = &w.mission_view().unwrap().host.diagnostics;
        assert_eq!(diagnostics.refused_writes, refused, "{writes:?}: {diagnostics:?}");
        let u = w.sim.store.unit.get_mut(target).unwrap();
        assert_eq!((u.combat.max_health, u.combat.health), expected, "{writes:?}");
        assert!(u.alive && !u.dead && !u.combat.dead);
        u.combat.health = 0.;
        for _ in 0..2 { tick_world(&mut w, 1.); }
        let u = w.sim.store.unit.get(target).unwrap();
        assert_eq!((u.combat.max_health, u.combat.health), (expected.0, 0.));
        assert_eq!(w.mission_view().unwrap().host.diagnostics.refused_writes, refused + 2);
    }
}

#[test]
fn scripted_hero_unlock_uses_the_admitted_hero_and_normal_offer() {
    use crate::battle::rules::hero_award;
    let mut w = synthetic_world();
    let (_, player) = spawn_soldier(&mut w, 1., true);
    let unlock = chunk(&[abx(5, 0, 0), abx(1, 1, 1), abc(25, 0, 2, 1), abc(27, 0, 1, 0)],
        &["UnlockHeroForTeam"], &[1.], 0, &[]);
    admit_test_script(&mut w, probe_chain("offer", &unlock), Default::default(), "c", None, vec![]);
    let hero = w.sim.strings.intern_str("inf_champion");
    w.sim.store.spawning.teams = crate::battle::spawning::make_teams(8.);
    w.sim.store.spawning.teams[1].classes.push(SpawnClass { name: hero, hero: true, target: 0. });
    w.sim.store.spawning.teams[1].characters.push(player);
    w.sim.store.spawning.heroes = true;
    assert!(hero_award::offered_class(&w, player).is_none());
    hero_award::advance(&mut w);
    assert_eq!(hero_award::offered_class(&w, player), Some((1, hero)));
    assert!(!w.mission_view().unwrap().host.campaign.unlock_hero[1]);
}

#[test]
fn campaign_vehicle_restrictions_reject_invalid_calls_and_hash_only_active_teams() {
    let code = [
        abx(5, 0, 0), abx(1, 1, 1), abc(2, 2, 1, 0), abc(25, 0, 3, 1),
        abx(5, 0, 0), abx(1, 1, 2), abc(2, 2, 1, 0), abc(25, 0, 3, 1),
        abx(5, 0, 0), abx(1, 1, 3), abc(25, 0, 2, 1), abc(27, 0, 1, 0),
    ];
    let script = chunk(&code, &["ForceAIOutOfVehicles"], &[0., 8., 2.], 0, &[]);
    let mut rules = ScriptRules::new(probe_chain("vehicle_teams", &script), Default::default()).unwrap();
    rules.run_load().unwrap();
    assert_eq!(rules.host().diagnostics.refused_writes, 3);
    assert!(!rules.host().ai_vehicle_entry_disabled.contains(&true));
    let baseline = rules.authoritative_digest();
    rules.host_mut().ai_vehicle_entry_disabled[2] = true;
    let team_two = rules.authoritative_digest();
    assert_ne!(team_two, baseline);
    rules.host_mut().ai_vehicle_entry_disabled[2] = false;
    rules.host_mut().ai_vehicle_entry_disabled[3] = true;
    assert_ne!(rules.authoritative_digest(), team_two);
    rules.host_mut().ai_vehicle_entry_disabled[3] = false;
    assert_eq!(rules.authoritative_digest(), baseline);
}

#[test]
fn campaign_vehicle_restrictions_follow_the_boarding_bot_and_unlock_per_team() {
    use crate::ai::owned::{entities::Entity, live, physical::{eligible, seat_command, SeatAction}};
    use crate::seats::hulls::HullSide;

    for unlock in [None, Some(2), Some(3)] {
        let mut w = synthetic_world();
        let bots = [1., 2., 3.].map(|team| spawn_soldier(&mut w, team, false).0);
        let remote = spawn_soldier(&mut w, 2., true).0;
        w.sim.store.unit.get_mut(remote).unwrap().network_human = Some(true);
        let local = spawn_soldier(&mut w, 3., true).0;
        w.sim.store.unit.get_mut(local).unwrap().human = true;

        // ScriptPostLoad holds two different teams on foot. Releasing one
        // must leave the other team restricted, even on a neutral vehicle.
        let ret = abc(27, 0, 1, 0);
        let mut code = Vec::new();
        for (team, blocked) in [(2, true), (3, true)].into_iter().chain(unlock.map(|t| (t, false))) {
            code.extend([abx(5, 0, 0), abx(1, 1, team - 1), abc(2, 2, u32::from(blocked), 0), abc(25, 0, 3, 1)]);
        }
        code.push(ret);
        let post = chunk(&code, &["ForceAIOutOfVehicles"], &[2., 3.], 0, &[]);
        let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[post]);
        admit_test_script(&mut w, probe_chain("boarding", &script), Default::default(), "c", None, vec![]);
        let diagnostics = &w.mission_view().unwrap().host.diagnostics;
        assert!(diagnostics.errors.is_empty(), "{diagnostics:?}");
        assert_eq!(diagnostics.not_implemented_total, 0);
        assert_eq!(diagnostics.unbound_total, 0);

        let vehicle = w.sim.store.vehicle.insert(Vehicle {
            alive: true, seats: vec![VehicleSeat::default()], ..Default::default()
        });
        w.fleet.seats_owner().hulls.hulls.push(HullSide { vehicle, ..Default::default() });
        let mut ai = w.ai.take_battle().unwrap();
        live::with_rows(&mut w, &mut ai.state, |rows| {
            let hull = rows.state.entities.register(Entity::Hull(vehicle));
            for (body, team) in bots.into_iter().zip(1..=3).chain([(remote, 2), (local, 3)]) {
                let unit = rows.state.entities.register(Entity::Unit(body));
                let allowed = body == remote || body == local || team == 1 || unlock == Some(team);
                // The AI never plans a seat on behalf of a local human.
                let seat = eligible(rows, unit, hull, &mut crate::seats::boarding::team_relation);
                assert_eq!(seat, if allowed && body != local { 0. } else { -1. });
                assert_eq!(seat_command(rows, SeatAction::Board { unit, hull }).is_some(), allowed);
            }
        });
        w.ai.return_battle(ai);
    }
}

#[test]
fn a_rebuilt_command_post_delivers_named_callbacks_by_name_and_by_handle() {
    let ret = abc(27, 0, 1, 0);
    let award = |team, points| chunk(&[
        abx(5, 0, 0), abx(1, 1, 1), abx(1, 2, 2), abc(25, 0, 3, 1), ret,
    ], &["AddTeamPoints"], &[team, points], 0, &[]);
    for by_handle in [false, true] {
        // The kill callback receives a Post. The same name resolves to its
        // building. Register while destroyed, then restore by the same route.
        let target = |r| if by_handle { abc(0, r, 0, 0) } else { abx(1, r, 3) };
        let killed = chunk(&[
            abx(5, 1, 0), abx(34, 2, 0), target(3), abc(25, 1, 3, 1),
            abx(5, 1, 1), abx(34, 2, 1), target(3), abc(25, 1, 3, 1),
            abx(5, 1, 2), target(2), abc(25, 1, 2, 1), ret,
        ], &["OnFinishNeutralizeName", "OnFinishCaptureName", "RespawnObject", "CP"], &[], 1,
            &[award(1., 1.), award(1., 10.)]);
        let setup = chunk(&[
            abx(5, 0, 0), abx(34, 1, 0), abc(25, 0, 2, 1),
            abx(5, 0, 1), abx(34, 1, 1), abc(25, 0, 2, 1),
            abx(5, 0, 2), abx(1, 1, 3), abc(25, 0, 2, 1), ret,
        ], &["OnCommandPostKill", "OnCommandPostRespawn", "KillObject", "cp"], &[], 0,
            &[killed, award(2., 1.)]);
        let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);

        let mut w = synthetic_world();
        spawn_soldier(&mut w, 1., true);
        let (building, original) = add_test_building(&mut w, 0, "cp", 2., f64::INFINITY);
        let post = w.sim.store.post.insert(Post {
            active: true, team: 2., building: Some(building), neutralize_time: 1., capture_time: 1.,
            capture: Some(Built { r#type: RegionType::Sphere, radius: 5., ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.command_posts.posts.push(post);
        let objects = [ObjectHandle::Post(SpawnPost::Post(post)), ObjectHandle::Prop(original.clone())]
            .into_iter().map(|object| NamedObject { object, name: Some("cp".into()), class: None }).collect();
        admit_test_script(&mut w, probe_chain("reopen", &script), Default::default(), "c", None, objects);
        assert!(!crate::units::f3_props::battle_building_in(&mut w, building).0);
        // Kill, neutralization, capture, and an extra tick to catch repeated events.
        for (team, points, returns) in [(2., 0, 0), (0., 1, 1), (1., 11, 1), (1., 11, 1)] {
            tick_world(&mut w, 1.);
            let diagnostics = &w.mission_view().unwrap().host.diagnostics;
            assert!(diagnostics.errors.is_empty() && diagnostics.refused_writes == 0, "{diagnostics:?}");
            let p = w.sim.store.post.get(post).unwrap();
            assert!(p.active && p.team == team, "post by handle {by_handle}, expected team {team}");
            assert!(crate::units::f3_props::battle_building_in(&mut w, building).0);
            assert_eq!(crate::units::f3_props::owner_in(&w, 0).life, original.life + 1.);
            assert_eq!(&w.event_rules().unwrap().team_points()[1..=2], &[points, returns]);
        }
    }
}

#[test]
fn a_captured_post_comes_by_the_name_the_script_chose() {
    let ret = abc(27, 0, 1, 0);
    // function(post) if post == "cp" then AddTeamPoints(GetCommandPostTeam(post), 10) end end
    let captured = chunk(&[
        abc(21, 0, 0, 128 + 2), abx(20, 0, 131_071 + 6),
        abx(5, 1, 0), abx(5, 2, 1), abc(0, 3, 0, 0), abc(25, 2, 2, 2), abx(1, 3, 3), abc(25, 1, 3, 1), ret,
    ], &["AddTeamPoints", "GetCommandPostTeam", "cp"], &[10.], 1, &[]);
    // function(post) if post == "cp" then AddTeamPoints(2, 1) end end
    let neutralized = chunk(&[
        abc(21, 0, 0, 128 + 1), abx(20, 0, 131_071 + 4),
        abx(5, 1, 0), abx(1, 2, 2), abx(1, 3, 3), abc(25, 1, 3, 1), ret,
    ], &["AddTeamPoints", "cp"], &[2., 1.], 1, &[]);
    let setup = chunk(&[
        abx(5, 0, 0), abx(34, 1, 0), abc(25, 0, 2, 1),
        abx(5, 0, 1), abx(34, 1, 1), abc(25, 0, 2, 1), ret,
    ], &["OnFinishCapture", "OnFinishNeutralize"], &[], 0, &[captured, neutralized]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);
    // A post alone, and one whose building has its name.
    for built in [false, true] {
        let mut w = synthetic_world();
        spawn_soldier(&mut w, 1., true);
        let building = built.then(|| add_test_building(&mut w, 0, "cp", 2., f64::INFINITY));
        let post = w.sim.store.post.insert(Post {
            active: true, team: 2., building: building.as_ref().map(|b| b.0), neutralize_time: 1., capture_time: 1.,
            capture: Some(Built { r#type: RegionType::Sphere, radius: 5., ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.command_posts.posts.push(post);
        let objects = [Some(ObjectHandle::Post(SpawnPost::Post(post))), building.map(|b| ObjectHandle::Prop(b.1))]
            .into_iter().flatten().map(|object| NamedObject { object, name: Some("cp".into()), class: None }).collect();
        admit_test_script(&mut w, probe_chain("herald", &script), Default::default(), "c", None, objects);
        for (team, points) in [(0., [0, 1]), (1., [10, 1]), (1., [10, 1])] {
            tick_world(&mut w, 1.);
            assert_eq!(w.sim.store.post.get(post).unwrap().team, team, "built {built}");
            assert_eq!(&w.event_rules().unwrap().team_points()[1..=2], &points, "built {built}");
        }
        let diagnostics = &w.mission_view().unwrap().host.diagnostics;
        assert!(diagnostics.errors.is_empty(), "{diagnostics:?}");
    }
}

#[test]
fn repair_names_the_repairer_and_a_rebuilt_object_initializes_once() {
    use crate::ordnance::defs::{ExplosionDef, Field};
    let mut w = synthetic_world();
    let (engineer, _) = spawn_soldier(&mut w, 1., true);
    let (target, handle) = add_test_building(&mut w, 0, "station", 1., 50.);
    let ret = abc(27, 0, 1, 0);
    // AddTeamPoints(GetCharacterTeam(repairer), 1)
    let repair = chunk(&[
        abx(5, 2, 0), abx(5, 3, 1), abc(0, 4, 1, 0), abc(25, 3, 2, 2),
        abx(1, 4, 2), abc(25, 2, 3, 1), ret,
    ], &["AddTeamPoints", "GetCharacterTeam"], &[1.], 2, &[]);
    let init = chunk(&[
        abx(5, 1, 0), abx(1, 2, 1), abx(1, 3, 2), abc(25, 1, 3, 1), ret,
    ], &["AddTeamPoints"], &[2., 1.], 1, &[]);
    let post = chunk(&[
        abx(5, 0, 0), abx(34, 1, 0), abx(1, 2, 1), abc(25, 0, 3, 1),
        abx(5, 0, 2), abx(34, 1, 1), abx(1, 2, 1), abc(25, 0, 3, 1), ret,
    ], &["OnObjectRepairName", "station", "OnObjectInitName"], &[], 0, &[repair, init]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[post]);
    let objects = vec![NamedObject { object: ObjectHandle::Prop(handle), name: Some("station".into()), class: None }];
    let (_, telemetry, _) = admit_test_script(&mut w, probe_chain("station", &script), Default::default(), "c", None, objects);
    let tool = crate::battle::live::Definition {
        repair: std::array::from_fn(|_| Field::Num(10.)),
        target_vehicle: Field::Num(1.), target_neutral: Field::Num(1.), target_enemy: Field::Num(0.),
        target_friendly: Field::Num(1.), range: Field::Num(5.), angle: Field::Num(10.), shield_scale: Field::Num(0.),
        explosion: ExplosionDef { damage: Field::Undefined, damage_radius_inner: Field::Undefined,
            damage_radius_outer: Field::Undefined, scales: Default::default() },
    };
    let repair = |w: &mut Root| f3::with_services_in(w, |w, services| {
        crate::units::f3_props::repair_in(w, Some(RepairTarget::Building(target)), &tool, 1., engineer, services.unwrap())
    });
    assert!(!repair(&mut w));
    damage_building(&mut w, 0, 10., Some(Attacker::Null));
    assert!(repair(&mut w));
    assert!(!repair(&mut w));
    tick_world(&mut w, 1. / 60.);
    assert_eq!(&telemetry.read().scores[1..=2], &[1, 0]);
    damage_building(&mut w, 0, 100., Some(Attacker::Null));
    tick_world(&mut w, 1. / 60.);
    damage_building(&mut w, 0, 50., None);
    tick_world(&mut w, 1. / 60.);
    assert_eq!(&telemetry.read().scores[1..=2], &[1, 1]);
}

#[test]
fn enable_flyer_path_applies_the_group_and_rejects_invalid_writes() {
    let ret = abc(27, 0, 1, 0);
    let setup = chunk(&[
        abx(5, 0, 0), abx(1, 1, 1), abx(1, 2, 4), abc(25, 0, 3, 1),
        abx(5, 0, 0), abx(1, 1, 2), abx(1, 2, 5), abc(25, 0, 3, 1),
        abx(5, 0, 0), abx(1, 1, 1), abx(1, 2, 6), abc(25, 0, 3, 1),
        abx(5, 0, 0), abx(1, 1, 3), abc(2, 2, 1, 0), abc(25, 0, 3, 1), ret,
    ], &["EnableFlyerPath", "OUTBOUND", "entitypath alternate", "unknown"], &[1., 0., 2.], 0, &[]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);
    let mut w = synthetic_world();
    w.ai.flyer_paths = crate::ai::nav::swbf2::flyer::FlyerPaths::read(&bfe_content::json::parse(r#"{"paths":[
        {"name":"entitypath main","properties":{"Name":"outbound"},"nodes":[{"position":[1,2,3]},{"position":[4,5,6]}]},
        {"name":"entitypath alternate","properties":{"Name":"outbound"},"nodes":[{"position":[1,2,3]},{"position":[7,8,9]}]}
    ]}"#).unwrap());
    admit_test_script(&mut w, probe_chain("flight", &script), ScriptRulesConfig::strict(12), "con", None, vec![]);
    let diagnostics = &w.mission_view().unwrap().host.diagnostics;
    assert_eq!(diagnostics.refused_writes, 1, "{diagnostics:?}");
    assert_eq!(diagnostics.missing_objects, 1);
    assert_eq!(diagnostics.not_implemented_total + diagnostics.unbound_total + diagnostics.not_available_ops, 0);
    assert_eq!(w.ai.flyer_paths.get(0).unwrap().enabled, Some(true));
    assert_eq!(w.ai.flyer_paths.get(1).unwrap().enabled, Some(false));
}

#[test]
fn life_changes_and_flyer_transitions_dispatch_once_with_the_live_craft() {
    use crate::battle::rules::events::{EventQueue, EventRules, FlyerCommand, FlyerTarget, RuleActions, RuleResult};
    use crate::store::StrId;
    use super::super::state::PendingEvent;

    struct Pilot { queries: usize, launches: usize, generation: u32 }
    impl RuleActions for Pilot {
        fn start_timer(&mut self, _: StrId, _: f64) -> bool { false }
        fn score(&self, _: f64) -> Option<u32> { None }
        fn pilot_craft(&mut self, _: Ref<Character>) -> Option<(u32, u32, bool)> {
            Some((2, self.generation, false))
        }
        fn craft_class(&mut self, slot: u32, generation: u32) -> Option<&str> {
            assert_eq!((slot, generation), (2, self.generation));
            self.queries += 1;
            Some("fighter")
        }
        fn command_flyer(&mut self, target: FlyerTarget<'_>, command: FlyerCommand) -> RuleResult<()> {
            assert_eq!(target, FlyerTarget::Life { slot: 2, generation: self.generation });
            assert_eq!(command, FlyerCommand::TakeOff);
            self.launches += 1;
            Ok(())
        }
    }
    // Each boarding/landing callback queries the delivered craft and the pilot's current vehicle.
    let ret = abc(27, 0, 1, 0);
    let craft = chunk(&[
        abx(5, 2, 0), abc(0, 3, 1, 0), abc(25, 2, 2, 1),
        abx(5, 2, 0), abx(5, 3, 1), abc(0, 4, 0, 0), abc(25, 3, 2, 2), abc(25, 2, 2, 1),
        abx(5, 2, 2), abc(0, 3, 1, 0), abc(25, 2, 2, 1), ret,
    ], &["GetEntityClass", "GetCharacterVehicle", "EntityFlyerTakeOff"], &[], 2, &[]);
    let idle = chunk(&[ret], &[], &[], 1, &[]);
    let script = chunk(&[
        abx(5, 0, 0), abx(34, 1, 0), abc(25, 0, 2, 1),
        abx(5, 0, 1), abx(34, 1, 0), abc(25, 0, 2, 1),
        abx(5, 0, 2), abx(34, 1, 1), abc(25, 0, 2, 1),
        abx(5, 0, 3), abx(34, 1, 1), abc(25, 0, 2, 1), ret,
    ], &["OnCharacterSpawn", "OnCharacterChangeClass", "OnCharacterEnterVehicle", "OnCharacterLandedFlyer"],
        &[], 0, &[idle, craft]);
    let mut rules = ScriptRules::new(probe_chain("pilot", &script), ScriptRulesConfig::strict(11)).unwrap();
    rules.run_load().unwrap();
    let mut store = Store::default();
    let body = store.unit.insert(Unit { alive: true, generation: 1., class_name: StrId(1), ..Default::default() });
    let who = store.character.insert(Character { human: true, team: 1., unit: Some(body), ..Default::default() });
    store.battle.characters.push(who);
    let mut actions = Pilot { queries: 0, launches: 0, generation: 3 };
    let mut step = |s: &Store, generation, landed, expected: &[ListenerFamily]| {
        actions.generation = generation;
        rules.host_mut().observe_deployments(s, |_| Some((2, generation, landed)));
        let emitted: Vec<_> = rules.host().pending_events.iter().filter_map(|event| match event {
            PendingEvent::Character { family, .. } => Some(*family),
            _ => None,
        }).collect();
        assert_eq!(emitted, expected);
        rules.tick(1. / 60., &EventQueue::new(16), &mut actions);
        assert!(rules.host().diagnostics.errors.is_empty(), "{:?}", rules.host().diagnostics);
    };
    use ListenerFamily::*;
    step(&store, 3, true, &[CharacterSpawn, CharacterEnterVehicle]);
    step(&store, 3, false, &[]);
    step(&store, 3, true, &[CharacterLandedFlyer]);
    step(&store, 3, true, &[]);
    step(&store, 4, true, &[CharacterEnterVehicle]);
    store.unit.get_mut(body).unwrap().alive = false;
    step(&store, 4, true, &[]);
    let u = store.unit.get_mut(body).unwrap();
    u.alive = true;
    u.generation += 1.;
    u.class_name = StrId(2);
    step(&store, 4, false, &[CharacterSpawn, CharacterChangeClass, CharacterEnterVehicle]);
    assert_eq!(actions.queries, 8);
    assert_eq!(actions.launches, 4);
}

#[test]
fn flyer_commands_move_the_named_transport_and_reject_ambiguous_or_stale_targets() {
    use crate::battle::rules::events::{FlyerCommand, FlyerTarget, RuleError};
    use crate::space::{
        bounds::{OrientedRegion, SpaceBounds},
        flight::{SpaceFighter, SpaceFlightProfile, SpaceFlightState::*, SpaceVehiclePad},
        SpaceBattlefield, SpaceEvent, SPACE_FIXED_DT,
    };
    let (mut w, world) = crate::space::tests::make_synthetic_f3_world();
    let matrix = three::Matrix4::default().elements;
    let mut bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
    bounds.landing_zones.push(OrientedRegion::from_matrix("deck".into(), 1, matrix, [20.; 3], 0.));
    let profile = SpaceFlightProfile { is_command_flyer: true, spawn_point_count: 1, ..Default::default() };
    let mut pads = Vec::new();
    let mut fighters = Vec::new();
    for (i, name) in ["apron", "shuttle", "return", "repeat", "REPEAT", "squad", "lost"].iter().enumerate() {
        let p = SpaceVehiclePad {
            name: name.to_string(), team: 1, profile_index: 0, control_zone: String::new(),
            position: [i as f64 * 5., 0., 0.], yaw: 0., matrix,
            spawn_count: if *name == "squad" { 2 } else { 1 },
            spawn_time: 1e6, expire_time_enemy: 1e6, expire_time_field: 1e6,
            decay_time: 1e6, respawn_timer: 1e6, floor_y: 0.,
        };
        for _ in 0..p.spawn_count {
            fighters.push(SpaceFighter::spawned_on_pad(fighters.len(), 3, i, &p, 0, &profile, 0., None, None));
        }
        pads.push(p);
    }
    {
        let f = &mut fighters[0];
        f.state = Flying;
        f.velocity = [0., 0., 10.];
        f.gear = 0.;
        f.health = 42.;
    }
    fighters[2].state = Flying;
    fighters[2].position[1] = 8.;
    fighters[2].gear = 0.;
    fighters.last_mut().unwrap().alive = false;
    let start = fighters[1].position;
    w.space_install_synthetic(|_, _| SpaceBattlefield::from_parts(
        bounds, Default::default(), vec![profile], pads, fighters, vec![], vec![], world, 0,
    ));
    let ret = abc(27, 0, 1, 0);
    let mut code = Vec::new();
    for (command, pad) in [(0, 3), (1, 4), (1, 4), (2, 5), (1, 6), (1, 7), (1, 8), (1, 9)] {
        code.extend([abx(5, 0, command), abx(1, 1, pad), abc(25, 0, 2, 1)]);
    }
    // SetProperty("SHUTTLE", "SpawnTime", 3600)
    code.extend([abx(5, 0, 10), abx(1, 1, 4), abx(1, 2, 11), abx(1, 3, 12), abc(25, 0, 4, 1), ret]);
    let post = chunk(&code, &["EntityFlyerInitAsLanded", "EntityFlyerTakeOff", "EntityFlyerLand",
        "apron", "SHUTTLE", "return", "repeat", "squad", "lost", "absent", "SetProperty", "SpawnTime"], &[3600.], 0, &[]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[post]);
    let (_, _, inspector) = admit_test_script(&mut w, probe_chain("flyers", &script), Default::default(), "c", None, vec![]);
    let d = inspector.snapshot().diagnostics;
    assert!(d.not_implemented_calls.is_empty() && !d.faulted, "{d:?}");
    assert_eq!((d.ambiguous_objects, d.not_available_ops, d.missing_objects), (2, 1, 1));
    let fleet = w.space_mut().unwrap();
    assert_eq!((fleet.pads[1].spawn_time, fleet.pads[1].respawn_timer), (3600., 3600.));
    assert_eq!(fleet.pads[0].spawn_time, 1e6);
    let delay = FlyerCommand::SpawnTime(0.5);
    assert_eq!(fleet.command_flyer(FlyerTarget::Pad("repeat"), delay), Err(RuleError::AmbiguousName));
    assert_eq!(fleet.command_flyer(FlyerTarget::Pad("lost"), delay), Ok(()));
    assert_eq!((fleet.pads[6].spawn_time, fleet.pads[6].respawn_timer), (0.5, 1e6));
    assert_eq!(fleet.command_flyer(FlyerTarget::Pad("lost"), FlyerCommand::SpawnTime(-1.)), Err(RuleError::InvalidValue));
    let parked = &fleet.fighters[0];
    assert_eq!((parked.state, parked.gear, parked.velocity, parked.health), (Landed, 1., [0.; 3], 42.));
    assert!(parked.mobile_spawn_active);
    assert_eq!(fleet.fighters[1].state, TakingOff);
    assert_eq!(fleet.fighters[2].state, Landing);
    assert!(fleet.fighters[3..].iter().all(|f| f.state == Landed));
    assert!(matches!(fleet.events(), [SpaceEvent::FighterTakeoff { fighter: 1, generation: 3, pilot_unit: None }]));
    let old = FlyerTarget::Life { slot: 1, generation: 2 };
    assert_eq!(fleet.command_flyer(old, FlyerCommand::Land), Err(RuleError::StaleHandle));
    assert!(w.space_step_tick(SPACE_FIXED_DT));
    let fleet = w.space_mut().unwrap();
    assert!(fleet.fighters[1].position[1] > start[1]);
    assert!(fleet.fighters[2].position[1] < 8.);
    fleet.bounds.landing_zones.clear();
    let current = FlyerTarget::Life { slot: 1, generation: 3 };
    assert_eq!(fleet.command_flyer(current, FlyerCommand::Land), Err(RuleError::NotAvailable));
    assert_eq!(fleet.fighters[1].state, TakingOff);
}

fn prepared_campaign(map: &str, era: &str, side: &str, seed: u32) -> (Box<Root>, u32, WorldClockState, u32) {
    use crate::world::admit::{mission::MissionSelection, Bots, Options};
    let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), GameFamily::Swbf2);
    let options = Options {
        family: GameFamily::Swbf2, mode: "c".into(), map: map.into(), side: side.into(),
        practice_target: None, enhanced: false, seed, heroes: false, unit: None, name: None,
        bots: Bots { fielded: true, tier: 2, scale_percent: 100, friendly_fire: true, spawn_protection: 0, reinforcement_percent: None },
    };
    let selection = MissionSelection {
        family: options.family, map: options.map.clone(), era: era.into(), mode: options.mode.clone(), seed: options.seed,
    };
    admit_campaign(&files, &options, &selection, None)
}

fn check_training(map: &str) {
    let (mut w, units, mut clock, player) = prepared_campaign(map, "cw", "rep", 777);
    deploy(&mut w, player);
    let mut started = false;
    for tick in 1..=1200 {
        flat_step(&mut w, units, &mut clock, tick);
        let host = w.mission_view().unwrap().host;
        let d = &host.diagnostics;
        assert!(!d.faulted && d.callback_errors == 0 && d.errors.is_empty() && d.refused_writes == 0, "tick {tick}: {d:?}");
        // The human-only spawn listener starts a twelve-second countdown.
        if tick < 720 { assert!(host.objectives.is_empty()); }
        started |= host.objectives.iter().any(|o| o.team == 1 && o.active && !o.completed);
    }
    assert!(started, "training never offered its first objective on {map}");
}

#[test]
#[ignore = "requires the prepared 2005 Geonosis campaign in BFE_SWBF2_PREPARED"]
fn prepared_geonosis_training() {
    check_training("geo1");
}

#[test]
#[ignore = "requires the prepared RE1 campaign in BFE_SWBF2_PREPARED"]
fn prepared_re1_training() {
    check_training("re1");
}

#[test]
fn a_named_lock_operates_all_matching_panels_but_keeps_ambiguous_queries_strict() {
    use crate::battle::rules::events::RuleError;
    let ret = abc(27, 0, 1, 0);
    let post = chunk(&[
        abx(5, 0, 0), abx(1, 1, 1), abx(1, 2, 2), abc(2, 3, 1, 0), abc(25, 0, 4, 1), ret,
    ], &["SetProperty", "HATCH", "IsLocked"], &[], 0, &[]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[post]);
    for (count, mixed, present, locks) in [(1, false, 1, true), (3, false, 3, true), (2, true, 2, false), (3, false, 2, false)] {
        let mut w = synthetic_world();
        w.battle.ground_doors = Some(crate::battle::ground_doors::tests::panels(present));
        let objects = (0..count).map(|i| NamedObject {
            object: ObjectHandle::Door(i),
            name: Some("hatch".into()),
            class: Some(if mixed && i == 1 { "other" } else { "made_up_hatch" }.into()),
        }).collect();
        admit_test_script(&mut w, probe_chain("locks", &script), Default::default(), "con", None, objects);
        assert_eq!(w.battle.ground_doors.as_deref().unwrap().snapshots()
            .map(|d| d.locked).collect::<Vec<_>>(), vec![locks; present]);
        if count > 1 {
            assert_eq!(w.event_rules().unwrap().named_objects().find("hatch"), Err(RuleError::AmbiguousName));
        }
    }
}

#[test]
#[ignore = "requires the prepared Mustafar campaign in BFE_SWBF2_PREPARED"]
fn prepared_mustafar_locks_the_whole_window_group() {
    let mission = FlatMission { map: "mus1", era: "cw", mode: "c", entry: "", prepared: true };
    let (mut w, _, _) = prepared_world(mission, 479, 3);
    let windows = |w: &Root| w.space().unwrap().doors.iter()
        .filter(|door| door.name.eq_ignore_ascii_case("window"))
        .map(|door| door.locked).collect::<Vec<_>>();
    assert_eq!(windows(&w), [false; 5]);
    tick_world(&mut w, 0.);
    let d = &w.mission_view().unwrap().host.diagnostics;
    assert!(!d.faulted && d.callback_errors == 0 && d.ambiguous_objects == 0 && d.refused_writes == 0, "{d:?}");
    assert_eq!(windows(&w), [true; 5]);
    assert!(matches!(w.event_rules().unwrap().named_objects().find("window"), Err(rules::objects::RuleError::AmbiguousName)));
}

#[test]
fn multiplayer_scripts_see_spawn_paths_only_in_the_selected_world() {
    use super::super::campaign::spawn_path;
    use bfe_content::files::Files;
    use crate::battle::rules::events::RuleError;
    use crate::world::admit::mission::{admit_developer_mission, MissionPreferences};
    let (mut files, options, selection) = flat_files(FlatMission::invented(), 35, false);
    let path = "maps/arena/map.json";
    let mut map: serde_json::Value = serde_json::from_slice(&files.read(path).unwrap()).unwrap();
    map["missions"]["01_arena_match"]["layers"] = crate::test_json(r#"["FIRST_READ", "abcd", "first_read"]"#);
    map["layerIndex"] = crate::test_json(r#"{"ABCD": "active"}"#);
    map["spawns"]["bare"] = crate::test_json(r#"[[9, 0, 9, 0]]"#);
    let named = |name: &str, points: &[[f64; 3]]| serde_json::json!({"name": name,
        "nodes": points.iter().map(|p| serde_json::json!({"position": p, "rotation": [1, 0, 0, 0]})).collect::<Vec<_>>()});
    map["paths"] = serde_json::json!([named("north_spawn", &[[0.; 3], [1.5, 0., 0.], [-1.5, 0., 0.]]),
        named("remove", &[[1., 0., 2.]]), named("bare", &[]),
        {"name": "turned", "nodes": [{"position": [2, 0, 1], "rotation": [0, 0, 1, 0]}]}]);
    map["layers"] = serde_json::json!({
        "lower": {"name": "first_read", "paths": [named("Late", &[[2., 0., 2.]]), named("early", &[[3., 1., 2.]])]},
        "active": {"paths": [named("late", &[[4., 0., 6.]]), named("fresh", &[[3., 0., 8.]]), named("REMOVE", &[]),
            named("bare", &[[5., 0., 5.]]), named("twin", &[[2., 0., 1.]]), named("Twin", &[[7., 0., 2.]])]},
        "other": {"paths": [named("late", &[[7., 0., 8.]]), named("unused", &[[9., 0., 6.]])]}
    });
    files.insert(path, serde_json::to_vec(&map).unwrap());
    let mut w = Root::new();
    admit_developer_mission(&mut w, &files, &options, &selection, MissionPreferences::default()).unwrap();
    let host = w.mission_view().unwrap().host;
    assert_eq!(spawn_path(host, "SOUTH_SPAWN").unwrap().1.len(), 3, "compact table only");
    assert_eq!(spawn_path(host, "NORTH_SPAWN").unwrap().1.len(), 3);
    assert_eq!(spawn_path(host, "LATE").unwrap().1, [[2., 0., 2., 0.]], "the first of a name wins, as in the game");
    assert_eq!(spawn_path(host, "twin").unwrap().1, [[2., 0., 1., 0.]]);
    assert_eq!(spawn_path(host, "remove").unwrap().1, [[1., 0., 2., 0.]]);
    assert_eq!(spawn_path(host, "fresh").unwrap().1, [[3., 0., 8., 0.]]);
    assert_eq!(spawn_path(host, "early").unwrap().1, [[3., 1., 2., 0.]]);
    assert_eq!(spawn_path(host, "turned").unwrap().1, [[2., 0., 1., std::f64::consts::PI]]);
    assert!(matches!(spawn_path(host, "unused"), Err(RuleError::UnknownName)));
    assert!(matches!(spawn_path(host, "bare"), Err(RuleError::UnknownName)), "an empty first path is not passed over");
}

#[test]
#[ignore = "requires prepared 2005 Kamino One Flag and Conquest in BFE_SWBF2_PREPARED"]
fn prepared_kamino_scripted_paths_change_at_post_load() {
    for (mode, name, count, post) in [("con", "cp2_spawn", 12, "cp2"), ("1flag", "NEW", 16, "cp22")] {
        let mission = FlatMission { map: "kam1", era: "gcw", mode, entry: "", prepared: true };
        let (mut w, admitted, _) = prepared_world(mission, 479, 3);
        let points = super::super::campaign::spawn_path(w.mission_view().unwrap().host, name).unwrap().1.to_vec();
        assert_eq!(points.len(), count);
        let matching = |w: &Root| w.sim.store.post.iter().filter_map(|(_, post)| {
            let current = post.ai.as_ref()?.spawn_path.as_ref()?;
            (current.present && current.points == points)
                .then(|| String::from_utf16_lossy(w.sim.strings.units(post.name)))
        }).collect::<Vec<_>>();
        let before = matching(&w);
        let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
        flat_step(&mut w, admitted.units, &mut clock, 1);
        let after = matching(&w);
        assert!(!before.iter().any(|p| p == post), "{mode} {name}: {before:?}");
        assert!(after.iter().any(|p| p == post), "{mode} {name}: {before:?} -> {after:?}");
        let d = &w.mission_view().unwrap().host.diagnostics;
        assert!(!d.faulted && d.callback_errors == 0 && d.errors.is_empty() && d.refused_writes == 0, "{mode}: {d:?}");
    }
}

#[test]
#[ignore = "requires the prepared 2005 Tantive IV campaign in BFE_SWBF2_PREPARED"]
fn prepared_tantive_campaign_opens_the_second_spawn_path() {
    let (mut w, units, mut clock, player) = prepared_campaign("tan1", "gcw", "imp", 777);
    let paths = &w.mission_view().unwrap().host.spawn_paths;
    let expected = paths.iter().find(|(n, _)| n == "cp3_obj_spawn").unwrap().1.clone();
    let open = |w: &Root| w.sim.store.post.iter().any(|(_, post)| {
        post.ai.as_ref().and_then(|ai| ai.spawn_path.as_ref()).is_some_and(|p| p.present && p.points == expected)
    });
    assert!(!open(&w));
    deploy(&mut w, player);
    for tick in 1..=360 {
        flat_step(&mut w, units, &mut clock, tick);
        let d = &w.mission_view().unwrap().host.diagnostics;
        assert!(!d.faulted && d.callback_errors == 0 && d.errors.is_empty() && d.refused_writes == 0, "tick {tick}: {d:?}");
    }
    assert!(open(&w), "the timer must continue past SetSpawnDelay to change CP3's spawn path");
}

#[test]
#[ignore = "requires the prepared 2005 Felucia campaign in BFE_SWBF2_PREPARED"]
fn prepared_felucia_campaign_ambush() {
    let (mut w, units, mut clock, player) = prepared_campaign("fel1", "cw", "rep", 777);
    deploy(&mut w, player);
    let mut ambushed = false;
    for tick in 1..=1200 {
        flat_step(&mut w, units, &mut clock, tick);
        let host = w.mission_view().unwrap().host;
        let d = &host.diagnostics;
        assert!(!d.faulted && d.callback_errors == 0 && d.errors.is_empty() && d.refused_writes == 0, "tick {tick}: {d:?}");
        if !ambushed && !w.battle.unit_ai_damage_thresholds.is_empty() {
            let thresholds = &w.battle.unit_ai_damage_thresholds;
            assert_eq!(thresholds.len(), 3);
            for (key, fraction) in thresholds.values() {
                let body = key.validate(&w.sim.store).unwrap();
                assert!(body.alive && body.team == 5.);
                assert_eq!(*fraction, 0.5);
            }
            ambushed = true;
        }
    }
    assert!(ambushed, "the opening ambush never ran");
}

#[test]
#[ignore = "requires the prepared 2005 Kamino campaign in BFE_SWBF2_PREPARED"]
fn prepared_kamino_campaign() {
    let (mut w, units, mut clock, player) = prepared_campaign("kam1", "cw", "rep", 1);
    let fleet = w.space().expect("Kamino fleet");
    let transport = |name: &str| {
        let mut slots = fleet.fighters.iter().filter(|f| fleet.pads[f.pad_index].name.eq_ignore_ascii_case(name));
        let craft = slots.next().expect("campaign transport");
        assert!(slots.next().is_none(), "ambiguous {name}");
        assert_eq!(fleet.profiles[craft.profile_index].class_name, "uta_fly_ride_gunship");
        craft.id
    };
    let departing = transport("transport4");
    transport("transport1");
    transport("transport2");
    let mut took_off = false;
    deploy(&mut w, player);
    let mut spawned = None;
    let mut hacking = None;
    let mut hit_panel = false;
    let mut ambushed = false;
    for tick in 1..=1200 {
        flat_step(&mut w, units, &mut clock, tick);
        let craft = &w.space().unwrap().fighters[departing];
        took_off |= craft.alive && craft.state == crate::space::flight::SpaceFlightState::TakingOff;
        ambushed |= w.team_census()[3].alive > 0;
        let host = w.mission_view().unwrap().host;
        assert!(!host.diagnostics.faulted && host.diagnostics.callback_errors == 0, "{:?}", host.diagnostics);
        assert!(host.diagnostics.errors.is_empty() && host.diagnostics.refused_writes == 0, "{:?}", host.diagnostics);
        if let Some(body) = w.local_mission_connection().unwrap().unit.and_then(|r| w.sim.store.unit.get(r)).filter(|u| u.alive) {
            assert_eq!(body.team, 1.);
            spawned.get_or_insert(tick);
        }
        let Some(o) = host.objectives.iter().find(|o| o.active && !o.completed && o.team == 1) else { continue };
        let completed = |key: &str| host.objectives.iter().any(|o| o.completed && o.text_key == key);
        if hacking.is_none() {
            assert!(tick >= spawned.unwrap() + 180);
            assert_eq!(o.text_key, "level.kamino1.objectives.campaign.1");
            assert!(took_off, "the mission must launch transport4");
            assert_eq!(host.diagnostics.not_implemented_total, 0, "{:?}", host.diagnostics);
            println!("spawn {spawned:?}, objective {} tick {tick}, diagnostics {:?}", o.text_key, host.diagnostics);
            hacking = Some(tick);
        }
        // Keep advancing the full battle clock while holding the player inside
        // the authored region. The following stage requires destroying a panel.
        if o.text_key == "level.kamino1.objectives.campaign.1" {
            assert!(tick - hacking.unwrap() < 360, "first objective failed to complete");
            let ctf = w.event_rules().unwrap().ctf().expect("campaign regions");
            let index = ctf.region(b"hack1").expect("first stage region");
            assert!(ctf.region_active(index));
            let at = ctf.regions[index as usize].centre;
            let unit = w.local_mission_connection().unwrap().unit.unwrap();
            let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(unit).unwrap().soldier else { panic!("expected infantry") };
            body.position = at;
        } else if o.text_key == "level.kamino1.objectives.campaign.1b" {
            assert!(completed("level.kamino1.objectives.campaign.1"));
            if !hit_panel {
                let panel = w.mission_view().unwrap().rules.named_objects().find("hackhere1").unwrap();
                let ObjectHandle::Prop(handle) = panel else { panic!("expected a destructible panel") };
                let slot = crate::units::f3_props::building_of_in(&w.units, handle).unwrap();
                let player = w.local_mission_connection().unwrap().unit.unwrap();
                damage_building(&mut w, slot, 1.0e6, Some(Attacker::Unit(player)));
                hit_panel = true;
            }
        } else {
            assert_eq!(o.text_key, "level.kamino1.objectives.campaign.2");
            assert!(hit_panel && completed("level.kamino1.objectives.campaign.1b"));
            assert!(ambushed, "the scripted ambush must deploy");
            assert_eq!(host.diagnostics.not_implemented_total, 0, "{:?}", host.diagnostics);
            let defenders = w.team_census()[2].alive;
            if defenders == 0 { continue; }
            println!("objective {} tick {tick}, defenders {defenders}, diagnostics {:?}", o.text_key, host.diagnostics);
            return;
        }
    }
    let host = w.mission_view().unwrap().host;
    panic!("spawn {spawned:?}, objectives {:?}, diagnostics {:?}", host.objectives, host.diagnostics);
}

/// A script kills a placed flag at the start, with a soldier standing on it.
fn kill_placed_flag(gameplay: crate::battle::ctf::Gameplay, home_region: Option<u32>) -> (Box<Root>, Ref<Character>) {
    use crate::battle::ctf::{Ctf, FlagHome};
    let ret = abc(27, 0, 1, 0);
    let setup = chunk(&[abx(5, 0, 0), abx(1, 1, 1), abc(25, 0, 2, 1), ret],
        &["KillObject", "banner"], &[], 0, &[]);
    let script = chunk(&[abx(34, 0, 0), abx(7, 0, 0), ret], &["ScriptPostLoad"], &[], 0, &[setup]);
    let mut w = synthetic_world();
    let (unit, soldier) = spawn_soldier(&mut w, 1., true);
    if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(unit).unwrap().soldier {
        body.position = [0.; 3];
    }
    let mut ctf = Ctf::new(vec![], vec![FlagHome { name: "banner".into(), team: 2., ..Default::default() }]);
    ctf.gameplay = gameplay;
    ctf.flags[0].home_region = home_region;
    let objects = vec![NamedObject { object: ObjectHandle::Flag(0), name: Some("banner".into()), class: None }];
    let params = ModeParameters { command_limit: DEFAULT_SCRIPT_COMMAND_LIMIT, timer_limit: DEFAULT_SCRIPT_TIMER_LIMIT,
        score_limit: None, time_limit: None };
    let mut rules = ScriptRules::with_goal_handles(probe_chain("remove", &script),
        ScriptRulesConfig::strict(1), w.goal_handles()).unwrap();
    apply_load_setup_to_world(&rules.run_load().unwrap().clone(), &mut w);
    w.prepare_script_rules("con", params, rules).unwrap();
    prepare_mission_tail(&mut w);
    f4_tail::select_rules_with_ctf(&mut w, GameFamily::Swbf2, "con", params, objects, Some(Box::new(ctf))).unwrap();
    tick_world(&mut w, 0.);
    tick_world(&mut w, 0.5);
    (w, soldier)
}

#[test]
fn killing_a_flag_without_a_home_region_removes_it_in_every_mode() {
    use crate::battle::ctf::Gameplay::{Campaign, None as NoFlags, OneFlag, TwoFlag};
    for gameplay in [NoFlags, Campaign, OneFlag, TwoFlag] {
        let (w, soldier) = kill_placed_flag(gameplay, None);
        let mut sights = Vec::new();
        w.flag_sights(&mut sights);
        assert!(sights.is_empty(), "{gameplay:?}: {sights:?}");
        assert_flags_on_the_wire(&w, &[]);
        assert_eq!(w.event_rules().unwrap().ctf().unwrap().carried_by(soldier), None);
    }
}

#[test]
fn killing_a_flag_with_a_home_region_only_returns_it() {
    use crate::battle::ctf::Gameplay::{None as NoFlags, OneFlag};
    for gameplay in [NoFlags, OneFlag] {
        let (w, soldier) = kill_placed_flag(gameplay, Some(0));
        assert_eq!(w.event_rules().unwrap().ctf().unwrap().carried_by(soldier), Some(0), "{gameplay:?}");
    }
}

/// The first team has no post to come out of. Its script leads its members in.
#[test]
fn a_script_leads_in_the_player_who_chose_his_class() {
    use crate::world::admit::mission::*;
    let (files, options, selection) = flat_files(FlatMission { entry: "29_led_outside", ..FlatMission::invented() }, 11, false);
    let mut w = Root::new();
    let preferences = MissionPreferences { bots_per_team: Some(3), ..Default::default() };
    let (admitted, _, _) = admit_developer_mission(&mut w, &files, &options, &selection, preferences).unwrap();
    w.step_init(&admitted.setup);
    let player = admitted.handles.player;
    w.bind_mission_deployment(player).unwrap();
    let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
    let body = |w: &Root| w.local_mission_connection().unwrap().unit.filter(|&u| w.sim.store.unit.get(u).is_some_and(|u| u.alive));
    for tick in 1..=300 { flat_step(&mut w, admitted.units, &mut clock, tick); }
    // Bots come in at once. The player is still on his spawn screen.
    let bots = |w: &Root| w.sim.store.character.iter().filter(|(_, c)| !c.human && c.team == 1. && c.unit.is_some()).count();
    assert_eq!(bots(&w), 2);
    assert_eq!(body(&w), None);
    deploy(&mut w, player);
    let mut came = None;
    for tick in 301..=480 {
        flat_step(&mut w, admitted.units, &mut clock, tick);
        if came.is_none() { came = body(&w).map(|_| tick); }
    }
    assert!(came.is_some_and(|tick| tick <= 430), "{came:?} {:?}", w.mission_view().unwrap().host.diagnostics.errors);
    let unit = w.sim.store.unit.get(body(&w).unwrap()).unwrap();
    assert_eq!(unit.team, 1.);
    assert!((unit.position().z - 10.).abs() < 3., "{:?}", unit.position());
    let who = crate::battle::f4_connections::local_mission(&w.battle).unwrap();
    let c = w.sim.store.character.get(who).unwrap();
    assert_eq!((c.unit, c.spawn.as_ref().unwrap().ready), (body(&w), false));
    assert_eq!(w.sim.store.spawning.teams[1].living, 3.);
    let host = w.mission_view().unwrap().host;
    assert_eq!(host.scores()[1], 1, "one spawn, one event");
    assert_eq!(bots(&w), 2);
}

#[test]
fn a_script_rechecks_a_waiting_players_choice_tickets_and_class() {
    use crate::battle::{f4_connections, f4_tail, spawning::mission::Waves};
    let (files, options, selection) = flat_files(FlatMission { entry: "29_led_outside", ..FlatMission::invented() }, 11, false);
    for case in 0..3 {
        let (mut w, units, mut clock, player) = admit_campaign(&files, &options, &selection, Some(3));
        for tick in 1..=300 { flat_step(&mut w, units, &mut clock, tick); }
        deploy(&mut w, player);
        let who = f4_connections::local_mission(&w.battle).unwrap();
        match case {
            0 => assert!(f4_connections::mission::cancel(&mut w, who)),
            1 => w.sim.store.battle.reinforcements.set(1., 0.),
            _ => {
                let mut teams = w.mission_state().unwrap().0.host.setup.teams.clone();
                for class in &mut teams.get_mut(&1).unwrap().classes { class.points_to_unlock = 12; }
                f4_tail::event_rules_mut(&mut w).unwrap().waves = Some(Waves::new(10., 0.5, false, &teams));
            }
        }
        for tick in 301..=480 { flat_step(&mut w, units, &mut clock, tick); }
        assert!(w.sim.store.character.get(who).unwrap().unit.is_none(), "case {case}");
    }
}
