//! The optional gameplay rules of a hosted battle, from the Host page or a dedicated server's
//! `config.json` through a real server to every player's join: the host, a player who joins him
//! and one who joins late read the same rules, the next battle has its own, and a server without
//! the rules gives none.
#[path = "../../../bfe-server/tests/common/mod.rs"]
mod common;

use bfe_client::{app::shell::host_options_from_shell, online::info};
use bfe_family::GameFamily;
use bfe_online::gameplay_rules::{in_query, Overrides, Rule, Rules};
use bfe_server::{config::{self, ServerConfig}, identity::ServerIdentity, local_server::{with_match_param, LocalDedicatedServer}};
use bfe_shell::{launch::PlaylistEntry, screens::{match_pages, HostConfig}};
use std::path::Path;

/// The Host page with `rule` switched, and a second battle that has it `second` for itself.
fn host_page(rule: Rule, on: Option<bool>, second: Option<bool>) -> serde_json::Value {
    let mut page = HostConfig {
        playlist: vec![PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "yard", Some("cw"), "duel"), PlaylistEntry::new("nab2", Some("cw"))],
        ..HostConfig::default()
    };
    if let Some(on) = on {
        match_pages::set(&mut page.settings, rule.key(), i32::from(!on));
    }
    page.playlist[1].scenario = second.map(|on| bfe_online::scenario::Scenario { id: 1, gameplay_rules: Overrides::from([(rule, on)]), ..Default::default() });
    // The page is kept in the player's settings: what is hosted after a restart is the same.
    let page: HostConfig = serde_json::from_str(&serde_json::to_string(&page).unwrap()).unwrap();
    host_options_from_shell(&page).to_server_config_json(Path::new("engine"), Path::new("content"), 18461, "")
}

fn dedicated(rule: Rule, on: Option<bool>, second: Option<bool>) -> serde_json::Value {
    let mut file = serde_json::json!({"rotation": ["swbf2/yard:cw:duel", "swbf1/nab2:rep:conquest"]});
    if let Some(on) = on {
        file[rule.key()] = on.into();
    }
    if let Some(on) = second {
        file["rotationScenarios"] = serde_json::json!({"swbf1/nab2:rep:conquest": [{"id": 1, "gameplayRules": {rule.key(): on}}]});
    }
    file
}

/// The battle the server at `address` runs, as a player's join takes it, still connected.
fn join(address: &str, dir: &Path, player: &str) -> (String, Box<bfe_transport::endpoint::Endpoint>) {
    let root = dir.join("content");
    let (_, selection, endpoint) = info::prepare(address, &root, &dir.join(player), player, None, None, bfe_test_gate::OPEN).unwrap();
    (selection.query, endpoint)
}

#[test]
fn the_host_a_joiner_and_a_late_joiner_have_the_servers_rules_in_every_battle() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let root = common::minimal_content_dir(dir);
    common::invented_battle(&GameFamily::Swbf2.content_dir(&root));
    let identity = ServerIdentity::load(dir).unwrap();
    let tokens = ["a".repeat(32), "b".repeat(32)];
    let start = |config: &ServerConfig, token: &str, from| {
        LocalDedicatedServer::start_with_match_token(config, &identity, |_| false, |_, _, _, _, _, _| {}, Some(token), from).unwrap()
    };
    for rule in Rule::ALL {
        let expected = |on: bool| if on { Rules::from([rule]) } else { Rules::new() };
        for source in [host_page, dedicated] {
            // The query a battle had before there were any rules, for the battles with none on.
            let mut plain: Vec<String> = Vec::new();
            for (on, second) in [(None, None), (Some(false), None), (Some(true), None), (Some(true), Some(false)), (Some(false), Some(true))] {
                let mut config = ServerConfig::from_json_value(&source(rule, on, second)).unwrap();
                // A restarted server reads the file it wrote.
                config = ServerConfig::from_json_value(&config.to_json_value()).unwrap();
                (config.data, config.game_port, config.discovery, config.gate) = (root.to_string_lossy().into_owned(), Some(0), false, bfe_test_gate::OPEN);
                let hosted = on == Some(true);

                let first = start(&config, &tokens[0], None);
                let address = format!("127.0.0.1:{}", first.port);
                let (host, _host) = join(&address, dir, "Host");
                let (joiner, _joiner) = join(&address, dir, "Joiner");

                // The next battle is announced, to a player who joins during the results too.
                config.rotate_to(1);
                let entry = config.rotation[0].clone();
                let next = config::with_friendly_fire(&config::query_for_rotation(&entry, &config.ai).unwrap(), config.friendly_fire);
                let next = with_match_param(&config::with_ai_settings(&next, &config), &tokens[1]);
                first.match_rotate(&next, 200);
                let (late, _late) = join(&address, dir, "Late");
                assert_eq!((&host, &host), (&joiner, &late), "one battle for all");
                assert_eq!(in_query(&host), expected(hosted), "{host}");
                assert_eq!(first.udp.lock().unwrap().joiner_match_event().unwrap()["query"], next.as_str());

                let battle = start(&config, &tokens[1], Some(first.hand_over()));
                battle.udp.lock().unwrap().pending_match = None;
                let (played, _played) = join(&address, dir, "Host");
                assert_eq!(played, next);
                assert_eq!(in_query(&played), expected(second.unwrap_or(hosted)), "{played}");
                if plain.is_empty() {
                    plain = vec![host.clone(), played.clone()];
                }
                for (query, old) in [&host, &played].into_iter().zip(&plain) {
                    assert_eq!(&query.replace(&format!("&{}=1", rule.key()), ""), old, "nothing else changes");
                }
            }
        }
        // The same player on a server that knows no rules, afterwards.
        let stock = ServerConfig { data: root.to_string_lossy().into_owned(), rotation: vec!["swbf2/yard:cw:duel".into()], game_port: Some(0),
            discovery: false, gate: bfe_test_gate::OPEN, ..Default::default() };
        let stock = start(&stock, &tokens[0], None);
        assert!(in_query(&join(&format!("127.0.0.1:{}", stock.port), dir, "Joiner").0).is_empty());
    }
}
