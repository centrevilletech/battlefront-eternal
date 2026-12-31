//! Missions whose own setup stops at a script error.
use super::*;
use crate::world::admit::{mission::*, AdmitError};

const TITLE: &str = "could not start. The battle ended in a draw.";

fn admit(entry: &str, case: u32) -> Result<(Box<Root>, crate::world::admit::Admitted), AdmitError> {
    let (files, options, selection) = flat_files(FlatMission { entry, ..FlatMission::invented() }, 31, false);
    let mut w = Root::new();
    let preferences = MissionPreferences { bots_per_team: Some(case), direct_spawn: true, ..Default::default() };
    let (admitted, _, _) = admit_developer_mission(&mut w, &files, &options, &selection, preferences)?;
    w.step_init(&admitted.setup);
    Ok((w, admitted))
}

#[test]
fn a_mission_goes_on_with_what_it_set_up_before_a_script_error() {
    // The error's phase, and the winner the mission's own bell then declares.
    for (case, phase, winner) in [(4, ScriptPhase::Init, Some(2)), (5, ScriptPhase::PostLoad, None),
        (6, ScriptPhase::PostLoad, Some(2)), (7, ScriptPhase::Chunk, Some(2)), (8, ScriptPhase::Chunk, Some(2))] {
        let (mut w, admitted) = admit("28_setup_errors", case).unwrap();
        let mut clock = WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() };
        for tick in 1..=240 { flat_step(&mut w, admitted.units, &mut clock, tick); }
        let rules = w.mission_state().unwrap().0;
        assert_eq!((rules.setup_failure(), rules.host.diagnostics.faulted), (None, false), "case {case}");
        assert_eq!(rules.setup_stopped(), case != 8);
        let errors: Vec<_> = rules.host.diagnostics.errors.iter().filter(|e| e.kind == DiagnosticKind::RuntimeError).collect();
        if case == 8 {
            assert!(errors.is_empty());
        } else {
            let [error] = errors.as_slice() else { panic!("case {case}: {errors:?}") };
            assert_eq!(error.phase, phase);
            assert!(error.message.contains("28_setup_errors function") && error.message.contains("instruction"), "{}", error.message);
        }
        let name = rules.host.setup.teams[&1].name.as_deref();
        assert_eq!(name, Some(if case == 4 { "vanguard" } else { "read to the end" }));
        assert!(w.sim.store.unit.iter().any(|(_, u)| u.alive), "case {case}");
        assert_eq!(rules.host.outcome, winner.map(BattleOutcome::Victory), "case {case}");
        if winner.is_some() { continue; }
        // Nothing is left that could decide case 5. The standings do once nothing has counted for ten minutes.
        let decided = |w: &Root| w.mission_state().unwrap().0.host.diagnostics.errors.iter().filter(|e| e.kind == DiagnosticKind::DecisionDeadline).count();
        let (since, _) = rules.host.stalled_since.expect("watched");
        assert!(since < 10, "{since}");
        let rules = crate::battle::f4_tail::event_rules_mut(&mut w).unwrap().mission_mut().unwrap();
        rules.host.tick = since + 35_997;
        flat_step(&mut w, admitted.units, &mut clock, 241);
        assert_eq!((w.mission_state().unwrap().0.host.outcome.clone(), decided(&w)), (None, 0));
        for tick in 242..=245 { flat_step(&mut w, admitted.units, &mut clock, tick); }
        assert_eq!(decided(&w), 1);
        assert_eq!(w.mission_state().unwrap().0.host.outcome, Some(BattleOutcome::Draw(Vec::new())));
        assert!(w.sim.store.battle.over);
    }
}

#[test]
fn a_slow_mission_keeps_its_own_ways_to_finish_after_a_setup_error() {
    let (mut w, _) = admit("28_setup_errors", 5).unwrap();
    let host = &mut crate::battle::f4_tail::event_rules_mut(&mut w).unwrap().mission_mut().unwrap().host;
    host.setup_stopped = true;
    host.cached_reinforcements[1..=2].fill(-1);
    host.cached_score_limit = Some(5);
    for case in 0..5 {
        assert!(!host.stalled());
        host.tick += 36_001;
        match case {
            0 => host.team_points_visible[1] = true,
            1 => host.ctf_capture_limit = Some(5),
            2 => host.cached_reinforcements[2] = 1,
            3 => host.config.is_campaign = true,
            _ => {
                let id = host.create_timer(b"decision".to_vec()).unwrap();
                let timer = host.timer_mut(id).unwrap();
                timer.running = true;
                timer.remaining = 30.;
            }
        }
        assert!(!host.stalled(), "case {case}");
        assert!(host.stalled_since.is_none());
        host.team_points_visible[1] = false;
        host.ctf_capture_limit = None;
        host.cached_reinforcements[2] = -1;
        host.config.is_campaign = false;
    }
}

#[test]
fn a_mission_without_an_army_or_an_end_to_its_setup_is_refused() {
    for case in [2, 3] {
        let refused = admit("28_setup_errors", case).err().expect("refused");
        assert!(matches!(&refused, AdmitError::MissionSetup(text) if text.ends_with(TITLE)), "case {case}: {refused}");
    }
}

#[test]
fn exhausting_the_call_depth_limit_still_ends_setup() {
    let config = ScriptRulesConfig { max_call_depth: 2, ..Default::default() };
    let mut rules = ScriptRules::new(probe_chain("arena", FIXTURE_ARENA_MATCH), config).unwrap();
    assert!(matches!(rules.run_load(), Err(ScriptHostError::Execution { error: ScriptError::StackOverflow { .. }, .. })));
    assert!(rules.setup_failure().is_some());
}

#[test]
fn a_setup_that_stopped_matches_the_start_of_its_prepared_record() {
    let load = |case| {
        let chain = ScriptChain::new("28_setup_errors", [("28_setup_errors", include_bytes!("../../../../tests/lua/28_setup_errors.luac").as_slice()),
            ("01_arena_roster", FIXTURE_ARENA_ROSTER)].map(|(name, bytes)| ScriptChunk { name: name.into(), bytes: bytes.into() }).into());
        let mut rules = ScriptRules::new(chain, ScriptRulesConfig { assault_num_bots: Some(case), ..Default::default() }).unwrap();
        rules.run_load().unwrap();
        rules
    };
    let names = |rows: &[&str]| rows.iter().map(ToString::to_string).collect::<Vec<_>>();
    let longer = names(&["28_setup_errors", "01_arena_roster", "later"]);
    assert!(load(4).matches_prepared_load(&longer).unwrap());
    assert!(!load(4).matches_prepared_load(&names(&["28_setup_errors", "other", "01_arena_roster"])).unwrap());
    assert!(!load(8).matches_prepared_load(&longer).unwrap(), "a whole setup matches its whole record");
}
