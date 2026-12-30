//! Browser hostDialog and directConnect behavior over synthetic shell data.
use bfe_shell::{
    data::{MapEraInfo, ShellData, ShellMap},
    launch::{GameFamily, PlaylistEntry},
    screens::{host, HostControl, ScreenId, ShellAction, ShellApp},
};
fn app() -> ShellApp {
    let map = |id: &str| ShellMap {
        family: GameFamily::Swbf1,
        id: id.into(),
        name: id.into(),
        title_resolved: true, name_key: None,
        extracted: Some(true),
        eras: [
            ("cw".into(), MapEraInfo::default()),
            ("gcw".into(), MapEraInfo::default()),
        ]
        .into(),
        fly: None,
        load: None,
        mod_id: None,
        mod_name: None,
        mod_authors: Vec::new(),
    };
    let mut app = ShellApp::new(
        ShellData {
            maps: vec![map("nab2"), map("bes2")],
            ..ShellData::default()
        },
        None,
    );
    app.profile.name = "PLAYER TWO".into();
    app.unlock_gate();
    app.push_screen(ScreenId::Multiplayer);
    app.request_host();
    app
}
#[test]
fn host_keys_reach_network_and_relay_without_stepping_hidden_controls() {
    let mut app = app();
    app.host_key("Tab", true);
    assert_eq!(app.host_form.focus, 1);
    app.host_key("Enter", false);
    app.host_key("ArrowUp", false);
    assert_eq!(app.host_form.choice, Some(1));
    assert!(app.host_config.lan_only);
    app.host_key("Enter", false);
    assert!(!app.host_config.lan_only);
    for expected in [0, 2, 9, 4, 6, 10, 5] {
        app.host_key("Tab", false);
        assert_eq!(app.host_form.focus, expected);
    }
    app.host_key("Enter", false);
    app.host_key("ArrowDown", false);
    app.host_key("Escape", false);
    assert_eq!(app.host_config.relay_policy, "auto");
    assert_eq!(app.current_screen(), ScreenId::HostDialog);
    app.host_key("Tab", true);
    assert_eq!(app.host_form.focus, 10);
    app.host_control(HostControl::Page(Some(0)));
    assert_eq!(app.host_form.focus, 5);
    app.host_key("Tab", true);
    assert_eq!(app.host_form.focus, 2);
    app.host_key("Tab", false);
    app.host_key("Enter", false);
    app.host_key("ArrowDown", false);
    app.host_key("Enter", false);
    assert_eq!(app.host_config.relay_policy, "always");
    assert_eq!(app.host_form.choice, None);
    assert!(app.take_action().is_none());
}
#[test]
fn confirm_only_launches_the_server_from_the_start_button() {
    let mut app = app();
    for field in [0, 2, 6] {
        app.host_control(HostControl::Field(field));
        app.host_key("Enter", false);
        assert!(app.take_action().is_none());
        if field == 6 {
            assert!(app.host_form.scenario.is_some());
            app.host_key("Escape", false);
        }
        assert_eq!(app.host_form.focus, field);
    }
    app.host_control(HostControl::Field(13));
    app.host_key("Enter", false);
    assert!(matches!(app.take_action(), Some(ShellAction::LaunchMultiplayer(_))));
}

#[test]
fn scenario_editing_is_staged_and_only_the_edited_entry_changes() {
    let mut app = app();
    let old = serde_json::to_string(&app.host_config).unwrap();
    assert!(!old.contains("scenario"));
    app.host_control(HostControl::Entry(1));
    app.host_key("Enter", false);
    app.host_control(HostControl::ScenarioName("North field".into()));
    app.host_control(HostControl::ScenarioLabel("  Sunrise\u{202e} \n".into()));
    app.host_key("Tab", false);
    app.host_key("Tab", false);
    assert_eq!(app.host_form.focus, 19, "a 2004 battle has the optional rules only");
    app.host_key("Tab", false);
    assert_eq!(app.host_form.focus, 17);
    app.host_control(HostControl::Start);
    assert!(app.take_action().is_none());
    app.host_key("Escape", false);
    assert_eq!(serde_json::to_string(&app.host_config).unwrap(), old);

    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::ScenarioName("North field".into()));
    app.host_control(HostControl::ScenarioLabel("  Sunrise\u{202e} \n".into()));
    app.host_control(HostControl::SaveScenario { copy: true });
    assert_eq!(app.host_config.playlist.len(), 5);
    assert!(app.host_config.playlist[1].scenario.is_none());
    let saved = app.host_config.playlist[2].clone();
    let variant = saved.scenario.as_ref().unwrap();
    assert_eq!(variant.display_name, "North field");
    assert_eq!(variant.label, "Sunrise");
    assert_ne!(variant.id, 0);
    app.host_key("ArrowUp", true);
    app.host_key("ArrowUp", true);
    app.host_config = serde_json::from_str(&serde_json::to_string(&app.host_config).unwrap()).unwrap();
    app.back();
    app.request_host();
    assert_eq!(app.host_config.playlist[0], saved);
    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::ScenarioLabel("🌟".repeat(80)));
    app.host_control(HostControl::SaveScenario { copy: false });
    let changed = app.host_config.playlist[0].scenario.as_ref().unwrap();
    assert_eq!(changed.id, variant.id);
    assert_eq!(changed.label.chars().count(), 28);
    // Remove the original occurrence before clearing its copy back to an ordinary row.
    app.host_control(HostControl::Entry(2));
    app.host_control(HostControl::Remove);
    app.host_control(HostControl::Entry(0));
    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::ScenarioName(String::new()));
    app.host_control(HostControl::ScenarioLabel(String::new()));
    app.host_control(HostControl::SaveScenario { copy: false });
    assert!(app.host_config.playlist[0].scenario.is_none());
}

#[test]
fn scenario_copy_keeps_the_selected_mission_and_gives_each_rule_its_own_id() {
    let mut app = app();
    app.host_config.playlist = vec![PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "yard", Some("cw"), "con")];
    app.host_control(HostControl::Entry(0));
    app.host_key("Enter", false);
    app.host_key("Tab", false);
    app.host_key("Tab", false);
    app.host_key("ArrowRight", false);
    // An explicit "on" and the default "on" would look identical.
    app.host_control(HostControl::SaveScenario { copy: true });
    assert_eq!(app.host_config.playlist.len(), 1);
    assert!(app.host_form.scenario.is_some());
    assert!(app.host_form.error.is_some());
    app.host_key("Tab", false);
    app.host_key("Tab", false);
    app.host_key("Tab", false);
    app.host_key("Enter", false);
    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::ScenarioRule(1));
    app.host_control(HostControl::SaveScenario { copy: true });
    let variants = &app.host_config.playlist;
    assert_eq!(variants.len(), 2);
    assert!(host::same_mission(&variants[0], &variants[1]));
    let a = variants[0].scenario.as_ref().unwrap();
    let b = variants[1].scenario.as_ref().unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!((a.heroes, b.heroes), (Some(true), Some(false)));
    assert!(app.take_action().is_none());
}

// One battle of a playlist chooses an optional rule for itself, in either game: the host's own
// choice, on or off. A copy that would play the same is refused, and the choice is saved.
#[test]
fn a_battle_can_choose_an_optional_gameplay_rule_for_itself() {
    use bfe_online::gameplay_rules::{Overrides, Rule};
    let rule = Rule::ALL[0];
    let mut app = app();
    let plain = app.host_config.playlist.clone();
    app.host_control(HostControl::Entry(0));
    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::Field(19));
    for (key, own) in [("ArrowRight", Some(true)), ("Enter", Some(false)), ("ArrowRight", None), ("ArrowLeft", Some(false))] {
        app.host_key(key, false);
        assert_eq!(app.host_form.scenario.as_ref().unwrap().gameplay_rules.get(&rule).copied(), own, "{key}");
    }
    app.host_control(HostControl::SaveScenario { copy: true });
    assert!(app.host_form.error.is_some(), "off is the host's own choice already");
    app.host_control(HostControl::ScenarioGameplayRule(0, -1));
    app.host_control(HostControl::SaveScenario { copy: true });
    assert_eq!(app.host_config.playlist.len(), plain.len() + 1);
    assert_eq!(app.host_config.playlist[1].scenario.as_ref().unwrap().gameplay_rules, Overrides::from([(rule, true)]));
    let saved = serde_json::to_string(&app.host_config).unwrap();
    app.host_config = serde_json::from_str(&saved).unwrap();
    assert_eq!(serde_json::to_string(&app.host_config).unwrap(), saved);
    app.host_control(HostControl::Entry(1));
    app.host_control(HostControl::EditScenario);
    app.host_control(HostControl::ScenarioGameplayRule(0, -1));
    app.host_control(HostControl::ScenarioGameplayRule(7, 1));
    app.host_control(HostControl::ScenarioName("Plain".into()));
    app.host_control(HostControl::SaveScenario { copy: false });
    assert!(!serde_json::to_string(&app.host_config).unwrap().contains("gameplayRules"));
}

#[test]
fn host_screen_builds_a_playlist_without_using_instant_action() {
    let mut app = app();
    app.ia_entries.push(PlaylistEntry::new("tat2", Some("gcw")));
    assert_eq!(app.host_config.server_name, "My Battlefront server");
    // Opened with every battle of the game this host has (both maps, both eras).
    let opened: Vec<String> = app.host_config.playlist.iter().map(host::rotation_entry).collect();
    assert_eq!(opened, ["swbf1/nab2:rep:conquest", "swbf1/nab2:all:conquest", "swbf1/bes2:rep:conquest", "swbf1/bes2:all:conquest"]);
    app.host_control(HostControl::RemoveAll);
    app.host_control(HostControl::Map(1));
    app.host_control(HostControl::Era(0));
    app.host_control(HostControl::AddMaps);
    app.host_control(HostControl::Map(0));
    app.host_control(HostControl::AddMaps);
    app.host_control(HostControl::Entry(2));
    app.host_control(HostControl::Remove);
    app.host_control(HostControl::Move(-1));
    app.host_control(HostControl::Select(5));
    app.host_control(HostControl::Choice(2));
    app.host_config.server_name = "Edited battle".into();
    app.host_control(HostControl::Start);
    assert!(app.host_form.error.is_none());
    assert_eq!(app.host_config.max_players, 8, "a host who never chose a player count gets the released page's 8");
    assert_eq!(app.host_config.relay_policy, "never");
    let rotation: Vec<String> = app.host_config.playlist.iter().map(host::rotation_entry).collect();
    assert_eq!(rotation, ["swbf1/nab2:rep:conquest", "swbf1/bes2:all:conquest"]);
    let Some(ShellAction::LaunchMultiplayer(launch)) = app.take_action() else {
        panic!("host launch")
    };
    assert_eq!((launch.map.as_str(), launch.side.as_str(), launch.era.as_str()), ("nab2", "rep", "cw"));
    assert_eq!(app.ia_entries[0].map, "tat2");
}
#[test]
fn an_empty_playlist_does_not_start_and_a_ready_made_list_refills_it() {
    let mut app = app();
    app.host_control(HostControl::RemoveAll);
    app.host_control(HostControl::Start);
    assert_eq!(app.host_form.error.as_deref(), Some("Add at least one map to the playlist."));
    assert!(app.take_action().is_none());
    app.host_control(HostControl::Select(10));
    app.host_control(HostControl::Choice(1));
    assert_eq!(app.host_form.error.as_deref(), Some("That list needs maps you have not prepared yet."), "no 2005 battle prepared");
    assert!(app.host_config.playlist.is_empty());
    app.host_control(HostControl::Select(10));
    app.host_control(HostControl::Choice(0));
    assert_eq!(app.host_config.playlist.len(), 4);
    app.host_control(HostControl::Entry(3));
    app.host_control(HostControl::Remove);
    assert_eq!((app.host_config.playlist.len(), app.host_form.picker.entry), (3, 2));
}
#[test]
fn the_host_settings_and_playlist_stay_for_the_next_visit() {
    let mut app = app();
    app.host_control(HostControl::RemoveAll);
    app.host_control(HostControl::Map(1));
    app.host_control(HostControl::AddMaps);
    app.host_config.server_name = "Kept".into();
    app.host_control(HostControl::Setting("aiUnits".into(), 0));
    app.back();
    app.request_host();
    assert_eq!(app.host_config.server_name, "Kept");
    assert_eq!(app.host_config.playlist, vec![PlaylistEntry::new("bes2", Some("cw")), PlaylistEntry::new("bes2", Some("gcw"))]);
    assert_eq!(bfe_shell::screens::match_pages::shown(&app.host_config.settings, "aiUnits"), "No AI");
    // An entry this computer can no longer host is dropped when the screen opens.
    app.host_config.playlist.push(PlaylistEntry::new("gone", Some("cw")));
    app.back();
    app.request_host();
    assert_eq!(app.host_config.playlist.len(), 2);
    assert!(app.host_form.error.as_deref().unwrap().contains("swbf1/gone:rep:conquest"));
}
#[test]
fn removing_the_failed_mission_keeps_the_other_battles_in_saved_order() {
    let mut app = app();
    let mut saved = app.host_config.playlist.clone();
    saved.insert(1, PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "hill", Some("k"), "con"));
    app.host_config.playlist = saved.clone();
    app.data.later_online = Some(Default::default());
    app.host_control(HostControl::Start);
    assert!(app.take_action().is_none());
    assert!(app.host_form.error.as_deref().unwrap().contains("swbf2/hill:k:con"));
    assert_eq!(app.host_form.picker.entry, 1);
    app.host_control(HostControl::Remove);
    saved.remove(1);
    assert_eq!(app.host_config.playlist, saved);
    app.host_control(HostControl::Start);
    assert!(matches!(app.take_action(), Some(ShellAction::LaunchMultiplayer(_))));
}
#[test]
fn a_mod_refresh_keeps_scenarios_until_their_mission_leaves() {
    for in_host in [true, false] {
        let mut app = app();
        let offers = app.host_offers().0;
        let mission = offers[0].clone();
        let other = offers.iter().find(|entry| entry.map != mission.map).unwrap().clone();
        app.host_config.playlist = vec![mission.clone(), other.clone()];
        app.host_control(HostControl::Entry(0));
        for (label, copy) in [("First", false), ("Second", true)] {
            app.host_control(HostControl::EditScenario);
            app.host_control(HostControl::ScenarioLabel(label.into()));
            app.host_control(HostControl::SaveScenario { copy });
        }
        let saved = app.host_config.playlist.clone();
        assert_eq!(saved.len(), 3);
        assert_ne!(saved[0].scenario.as_ref().unwrap().id, saved[1].scenario.as_ref().unwrap().id);
        if !in_host {
            app.stack.retain(|screen| *screen != ScreenId::HostDialog);
        }
        assert_eq!(app.stack.contains(&ScreenId::HostDialog), in_host);
        app.settle_mod_maps();
        assert_eq!(app.host_config.playlist, saved);
        app.data.maps.retain(|map| map.id != mission.map);
        app.settle_mod_maps();
        assert_eq!(app.host_config.playlist, vec![other]);
    }
}

#[test]
fn saved_mod_battles_wait_for_the_mods_to_be_read() {
    let mut app = app();
    let hill = PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "hill", Some("k"), "con");
    app.host_config.playlist.push(hill);
    let saved = app.host_config.playlist.clone();
    app.mod_maps_pending = true;
    app.request_host();
    assert_eq!(app.host_config.playlist, saved);
    assert!(app.host_form.error.is_none());
    // The list has arrived and still lacks the battle.
    app.settle_mod_maps();
    assert_eq!(app.host_config.playlist, saved[..saved.len() - 1]);
    assert!(app.host_form.error.as_deref().unwrap().contains("swbf2/hill:k:con"));
}
#[test]
fn a_first_host_gets_eight_players_and_a_chosen_count_is_kept() {
    let mut app = app();
    let shown = |app: &ShellApp| bfe_shell::screens::match_pages::shown(&app.host_config.settings, "maxPlayers");
    assert_eq!(shown(&app), "8", "never saved: the released page's 8, not the 2005 game's 64");
    app.host_control(HostControl::Setting("maxPlayers".into(), 20));
    app.back();
    app.request_host();
    assert_eq!(shown(&app), "20", "a chosen count is kept");
    // A form saved before the setting existed opens at 8 too.
    app.host_config.settings.clear();
    app.back();
    app.request_host();
    assert_eq!(shown(&app), "8");
}

#[test]
fn only_a_setting_the_build_honours_changes_and_the_pages_follow_the_game() {
    let mut app = app();
    app.host_control(HostControl::Setting("maxPlayers".into(), 99));
    app.host_control(HostControl::Setting("warmUp".into(), 10));
    let shown = |app: &ShellApp, id: &str| bfe_shell::screens::match_pages::shown(&app.host_config.settings, id);
    assert_eq!((shown(&app, "maxPlayers"), shown(&app, "warmUp")), ("64".to_string(), "45".to_string()), "a count above the most is the most");
    app.host_control(HostControl::Page(Some(1)));
    assert_eq!(app.host_form.page, Some(bfe_shell::screens::match_pages::Page::Host));
    app.host_control(HostControl::Cancel);
    assert_eq!((app.host_form.page, app.current_screen()), (None, ScreenId::HostDialog), "BACK leaves a settings page first");
}
#[test]
fn the_public_notice_can_be_reopened_before_hosting_on_the_internet() {
    let mut app = app();
    app.mp_needs_notice = true;
    app.host_control(HostControl::Select(1));
    app.host_control(HostControl::Choice(0));
    assert!(!app.host_config.lan_only);
    app.host_control(HostControl::Start);
    assert!(app.popup.is_some());
    app.back();
    assert_eq!(app.current_screen(), ScreenId::HostDialog);
    assert!(app.mp_needs_notice);
    app.host_control(HostControl::Start);
    assert!(app.popup.is_some());
    assert!(app.take_action().is_none());
    if let Some(bfe_shell::screens::PopupState::OnlineNotice {
        selected_accept, ..
    }) = app.popup.as_mut()
    {
        *selected_accept = true;
    }
    app.accept(&mut bfe_online::browser::ServerBrowser::default());
    assert!(matches!(
        app.take_action(),
        Some(ShellAction::LaunchMultiplayer(_))
    ));
}
#[test]
fn direct_connect_uses_address_and_port_and_brackets_ipv6() {
    for address in ["127.0.0.1", "::1"] {
        let mut app = app();
        app.back();
        app.push_screen(ScreenId::DirectConnect);
        app.direct_connect_draft = address.into();
        app.direct_port_draft = "19471".into();
        app.accept(&mut bfe_online::browser::ServerBrowser::default());
        let Some(ShellAction::LaunchMultiplayer(launch)) = app.take_action() else {
            panic!("direct launch")
        };
        assert_eq!(launch.port, Some(19471));
    }
}

#[test]
fn direct_connection_reaches_every_control_with_keys_and_keeps_its_place_after_an_error() {
    let mut browser = bfe_online::browser::ServerBrowser::default();
    let mut app = app();
    app.back();
    app.push_screen(ScreenId::DirectConnect);
    app.direct_connect_draft = "127.0.0.1".into();
    let mut press = |app: &mut ShellApp, key: &str| app.handle_key(key, false, false, false, &mut browser);

    // Address, port, CONNECT, WATCH, CANCEL and round again, both ways.
    for expected in [1, 2, 3, 4, 0] {
        assert!(press(&mut app, "Tab"));
        assert_eq!(app.direct_field, expected);
    }
    for expected in [4, 3, 2, 1, 0] {
        assert!(app.direct_key("Tab", true));
        assert_eq!(app.direct_field, expected);
    }

    // Typing goes to the port once it is focused, and nowhere from a button.
    press(&mut app, "Tab");
    app.direct_port_draft.clear();
    for digit in ["1", "9", "4", "7", "1"] {
        press(&mut app, digit);
    }
    assert_eq!((app.direct_connect_draft.as_str(), app.direct_port_draft.as_str()), ("127.0.0.1", "19471"));
    press(&mut app, "Tab");
    assert!(!press(&mut app, "7") && !press(&mut app, "Backspace"));
    assert_eq!(app.direct_port_draft, "19471");

    // The arrows stay on the buttons, and Up returns to the port.
    for (key, expected) in [("ArrowLeft", 2), ("ArrowRight", 3), ("ArrowRight", 4), ("ArrowRight", 4), ("ArrowUp", 1)] {
        assert!(press(&mut app, key));
        assert_eq!(app.direct_field, expected, "{key}");
    }

    // A refused port says so. Dismissing the message comes back to the same button.
    app.direct_port_draft = "0".into();
    app.direct_field = 3;
    press(&mut app, "Enter");
    assert_eq!(app.current_screen(), ScreenId::Popup);
    press(&mut app, "Enter");
    assert_eq!((app.current_screen(), app.direct_field), (ScreenId::DirectConnect, 3));
    assert!(app.take_action().is_none());

    // WATCH joins to watch, on the port that was typed.
    app.direct_port_draft = "19471".into();
    press(&mut app, "Enter");
    let Some(ShellAction::LaunchMultiplayer(launch)) = app.take_action() else {
        panic!("direct launch")
    };
    assert_eq!((launch.port, launch.spectate), (Some(19471), true));

    // CANCEL goes back without joining, and the dialog opens on its address again.
    app.push_screen(ScreenId::DirectConnect);
    assert_eq!(app.direct_field, 0);
    app.direct_field = 4;
    press(&mut app, "Enter");
    assert_eq!(app.current_screen(), ScreenId::Multiplayer);
    assert!(app.take_action().is_none());
    app.push_screen(ScreenId::DirectConnect);
    assert_eq!(app.direct_field, 0);
}

// A port that is not one is refused as it stands: never cut down to one that is.
#[test]
fn direct_connect_tries_the_typed_port_or_refuses_it() {
    for (address, port) in [
        ("127.0.0.1", "184517"),
        ("127.0.0.1", "18a451"),
        ("127.0.0.1", "18:451"),
        ("::1", "18]451"),
        ("127.0.0.1", "65536"),
        ("127.0.0.1", "0"),
        ("127.0.0.1", ""),
    ] {
        let mut app = app();
        app.back();
        app.push_screen(ScreenId::DirectConnect);
        app.direct_connect_draft = address.into();
        app.direct_port_edited(port);
        app.submit_direct(false);
        assert!(app.take_action().is_none(), "{port}");
        let Some(bfe_shell::screens::PopupState::Notice { message }) = &app.popup else {
            panic!("{port}: no message")
        };
        assert_eq!(message, "PORT MUST BE 1 TO 65535", "{port}");
        assert_eq!((app.direct_connect_draft.as_str(), app.direct_port_draft.as_str()), (address, port));
    }
}

// The host screen offers only battles of a game this build can play, so a 2005
// map that shares a 2004 map's id is never hosted as the 2004 map.
#[test]
fn host_screen_offers_only_battles_of_a_playable_game() {
    let map = |family: GameFamily, id: &str, name: &str| ShellMap {
        family,
        id: id.into(),
        name: name.into(),
        title_resolved: true, name_key: None,
        extracted: Some(true),
        eras: [("gcw".into(), MapEraInfo::default())].into(),
        fly: None,
        load: None,
        mod_id: None,
        mod_name: None,
        mod_authors: Vec::new(),
    };
    let mut app = ShellApp::new(
        ShellData {
            maps: vec![
                map(GameFamily::Swbf2, "kam9", "Later kam9"),
                map(GameFamily::Swbf1, "kam9", "Earlier kam9"),
                map(GameFamily::Swbf1, "bes2", "bes2"),
            ],
            ..ShellData::default()
        },
        None,
    );
    app.profile.name = "PLAYER TWO".into();
    app.unlock_gate();
    app.push_screen(ScreenId::Multiplayer);
    app.request_host();
    let offered: Vec<(GameFamily, String, String)> = app.host_maps().into_iter().map(|m| (m.family, m.id, m.name)).collect();
    assert_eq!(
        offered,
        vec![(GameFamily::Swbf1, "kam9".to_string(), "EARLIER KAM9".to_string()), (GameFamily::Swbf1, "bes2".to_string(), "BES2".to_string())]
    );
    app.host_control(HostControl::Start);
    let Some(ShellAction::LaunchMultiplayer(launch)) = app.take_action() else {
        panic!("host launch");
    };
    assert_eq!((launch.family, launch.map.as_str(), launch.refused.as_deref()), (GameFamily::Swbf1, "kam9", None));
}
