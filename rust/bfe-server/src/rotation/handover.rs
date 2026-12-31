//! The service's real workers and game port, with the notice deadlines advanced by hand.
use super::{vote::Decision, Rotation};
use crate::{launch_match, prepare_rotation, Launch, OperatorControl, OperatorStore, ServerConfig, ServiceControl};
use bfe_family::GameFamily;
use bfe_server::{config::config_path_in, local_server::random_match_hex};
use serde_json::json;
use std::{fs, path::Path, sync::Arc, time::{Duration, Instant}};

#[path = "../../tests/common/mod.rs"]
mod common;

fn with_server(test: impl FnOnce(&Path, &Path, &ServerConfig, &Arc<OperatorStore>, &Arc<ServiceControl>)) {
    let dir = std::env::temp_dir().join(format!("bfe-handover-{}", random_match_hex()));
    let root = common::minimal_content_dir(&dir);
    let later = GameFamily::Swbf2.content_dir(&root);
    // Give the two maps independent classes so a bad movement property on
    // the winning map cannot also prevent the scheduled map from loading.
    common::invented_battle(&later);
    fs::rename(later.join("maps/yard"), later.join("maps/field")).unwrap();
    fs::rename(later.join("sides/rep"), later.join("sides/cis")).unwrap();
    let field = later.join("maps/field/map.json");
    let mut map: serde_json::Value = serde_json::from_slice(&fs::read(&field).unwrap()).unwrap();
    map["name"] = json!("field");
    map["missions"] = json!({"field_con": {
        "legacyFixture": true, "mode": "con", "era": "cw", "layers": [], "sides": {"cis": []}
    }});
    fs::write(field, map.to_string()).unwrap();
    common::invented_battle(&later);
    let config = ServerConfig::from_json_value(&json!({
        "data": root, "mapVote": "both", "discovery": false, "bind": "127.0.0.1",
        "rotation": ["swbf2/field:cw:con", "swbf1/nab2:rep:conquest", "swbf2/field:cw:con",
                     "swbf2/field:cw:con", "swbf2/yard:cw:duel"],
        "rotationScenarios": {
            "swbf2/field:cw:con": [
                {"id": 10, "label": "Opening", "heroes": true},
                {"id": 12, "label": "Patrol", "heroes": false},
                {"id": 13, "label": "Relief", "heroes": true}
            ],
            "swbf2/yard:cw:duel": [{"id": 14, "label": "Duels"}]
        }
    })).unwrap();
    config.save_to_dir(&dir).unwrap();
    let saved = fs::read(config_path_in(&dir)).unwrap();
    let mut config = ServerConfig::load_checked(&dir).unwrap();
    config.gate = bfe_test_gate::OPEN;
    config.game_port = Some(0);
    let operator = Arc::new(OperatorStore::open(&dir).unwrap());
    let control = Arc::new(ServiceControl::default());
    launch_match(&dir, &operator, &control, Launch::New(&config)).unwrap();
    assert!(control.multiplayer_ready());
    test(&dir, &later, &config, &operator, &control);
    assert_eq!(fs::read(config_path_in(&dir)).unwrap(), saved);
    drop(control);
    operator.close();
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_refused_winner_uses_the_next_admitted_slot_then_continues_with_its_saved_rules() {
    with_server(|dir, later, config, operator, control| {
        let (port, udp, opening) = {
            let local = control.local.lock().unwrap();
            let local = local.as_ref().unwrap();
            (local.port, Arc::clone(&local.udp), local.query.clone())
        };
        common::invented_battle_rolling(later, 25, false);
        let mut winner = config.clone();
        winner.rotate_to(4);
        let checked = winner.check().unwrap();
        bfe_server::config::battle_digest(&checked.root, checked.family, &checked.first_query).unwrap();
        let mut rotation = Rotation::default();
        // The 2004 fixture also passes the content check, but its host is
        // diagnostic only. The first playable alternative is slot 2.
        for (decision, index, id, label, rule) in [
            (Decision::Selected(4), 2, 12, "Patrol", "&heroes=0"),
            (Decision::Scheduled, 3, 13, "Relief", "&heroes=1"),
        ] {
            let now = Instant::now();
            prepare_rotation(control, &mut rotation, config, decision, false, now);
            assert!(control.multiplayer_ready(), "{:?}", control.error());
            assert_eq!(rotation.index(), index, "{:?}", control.error());
            assert!(rotation.take_ready(now).is_none());
            let event = udp.lock().unwrap().pending_match_event().unwrap();
            assert_eq!(event["scenario"]["label"], label);
            let mut next = rotation.take_ready(Instant::now() + Duration::from_secs(61)).unwrap();
            assert!(next.query.contains(rule));
            assert_eq!(next.query, event["query"]);
            assert_eq!(next.config.active_scenario().unwrap().id, id);
            assert_ne!(next.query, opening);
            launch_match(dir, operator, control, Launch::Rotation(&mut next)).unwrap();
            assert!(control.multiplayer_ready());
            let local = control.local.lock().unwrap();
            let local = local.as_ref().unwrap();
            assert_eq!((local.port, &local.query), (port, &next.query));
            assert!(Arc::ptr_eq(&udp, &local.udp));
            assert!(udp.lock().unwrap().pending_match.is_none());
            assert!(!rotation.pending());
        }
    });
}

#[test]
fn removing_the_winner_after_announcement_cannot_trigger_a_second_load() {
    with_server(|dir, later, config, operator, control| {
        let mut rotation = Rotation::default();
        prepare_rotation(control, &mut rotation, config, Decision::Selected(4), false, Instant::now());
        assert_eq!(rotation.index(), 4, "{:?}", control.error());
        let announced = {
            let local = control.local.lock().unwrap();
            let local = local.as_ref().unwrap();
            assert!(local.query.contains("map=swbf2/field"));
            let udp = local.udp.lock().unwrap();
            udp.pending_match_event().unwrap()
        };
        assert_eq!(announced["scenario"]["label"], "Duels");
        fs::remove_file(later.join("maps/yard/map.json")).unwrap();
        let mut next = rotation.take_ready(Instant::now() + Duration::from_secs(2)).unwrap();
        launch_match(dir, operator, control, Launch::Rotation(&mut next)).unwrap();
        assert!(control.multiplayer_ready());
        let local = control.local.lock().unwrap();
        let local = local.as_ref().unwrap();
        assert_eq!(local.query, announced["query"]);
        assert_eq!(local.info()["query"], announced["query"]);
    });
}

#[test]
fn a_missing_winner_is_replaced_before_the_match_notice() {
    with_server(|dir, later, config, operator, control| {
        fs::remove_file(later.join("maps/yard/map.json")).unwrap();
        let mut rotation = Rotation::default();
        prepare_rotation(control, &mut rotation, config, Decision::Selected(4), false, Instant::now());
        assert_eq!(rotation.index(), 2, "{:?}", control.error());
        let mut next = rotation.take_ready(Instant::now() + Duration::from_secs(2)).unwrap();
        assert_eq!(next.config.active_scenario().unwrap().id, 12);
        launch_match(dir, operator, control, Launch::Rotation(&mut next)).unwrap();
        assert!(control.multiplayer_ready());
        assert_eq!(control.local.lock().unwrap().as_ref().unwrap().query, next.query);
    });
}

#[test]
fn a_refused_restart_does_not_block_the_next_vote() {
    with_server(|dir, later, config, operator, control| {
        let mut rotation = Rotation::default();
        fs::remove_file(later.join("maps/field/map.json")).unwrap();
        control.restart().unwrap();
        prepare_rotation(control, &mut rotation, config, Decision::Scheduled, true, Instant::now());
        assert!(control.error().unwrap().starts_with("battle restart failed"));
        assert!(control.multiplayer_ready());
        assert!(!rotation.pending());
        assert_eq!(rotation.index(), 0);
        assert!(rotation.can_schedule(false, true));

        prepare_rotation(control, &mut rotation, config, Decision::Selected(4), false, Instant::now());
        let mut next = rotation.take_ready(Instant::now() + Duration::from_secs(2)).unwrap();
        assert_eq!(next.config.active_scenario().unwrap().id, 14);
        launch_match(dir, operator, control, Launch::Rotation(&mut next)).unwrap();
        assert!(control.multiplayer_ready());
        assert_eq!(rotation.index(), 4);
    });
}

#[test]
fn no_playable_replacement_keeps_the_running_world_without_repeating_the_vote() {
    with_server(|dir, later, config, operator, control| {
        let (udp, opening) = {
            let local = control.local.lock().unwrap();
            let local = local.as_ref().unwrap();
            (Arc::clone(&local.udp), local.query.clone())
        };
        let field = later.join("maps/field/map.json");
        let contents = fs::read(&field).unwrap();
        fs::remove_file(&field).unwrap();
        common::invented_battle_rolling(later, 25, false);
        let mut rotation = Rotation::default();
        prepare_rotation(control, &mut rotation, config, Decision::Selected(4), false, Instant::now());
        assert!(control.error().unwrap().contains("no playable replacement"));
        assert!(control.multiplayer_ready());
        assert_eq!(control.status(), "running");
        assert_eq!(rotation.index(), 0);
        assert!(!rotation.pending());
        assert!(!rotation.can_schedule(false, true));
        assert!(rotation.can_schedule(true, true));
        {
            let local = control.local.lock().unwrap();
            let local = local.as_ref().unwrap();
            assert_eq!(local.info()["query"], opening);
            assert!(Arc::ptr_eq(&udp, &local.udp));
        }
        assert!(udp.lock().unwrap().pending_match.is_none());
        fs::write(field, contents).unwrap();
        control.restart().unwrap();
        prepare_rotation(control, &mut rotation, config, Decision::Scheduled, true, Instant::now());
        let mut next = rotation.take_ready(Instant::now() + Duration::from_secs(4)).unwrap();
        assert_eq!(next.config.active_scenario().unwrap().id, 10);
        launch_match(dir, operator, control, Launch::Rotation(&mut next)).unwrap();
        assert!(control.multiplayer_ready());
        assert!(rotation.can_schedule(false, true));
    });
}
