//! Project the game onto the explicitly chosen Discord detail level.
//! The game thread only builds an activity when what friends can see changes.

use super::{AppState, BattleAuthority, ShellHost, StartupContentState};
use bfe_desktop::presence::{
    activity::{discord_activity, PresenceSceneState, PresenceServerInfo, DISCORD_LARGE_IMAGE},
    discord::DiscordPublisher,
};
use bfe_family::GameFamily;
use bfe_shell::{data::ShellMap, screens::MultiplayerKind};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Off,
    Game,
    Loader(&'static str),
    Menu(&'static str),
    // Each new battle, including a rotation, passes through BattleLoading.
    Battle,
}

pub(super) struct RichPresence {
    started: SystemTime,
    last: Scene,
    publisher: DiscordPublisher,
}

impl RichPresence {
    pub(super) fn new() -> Self {
        Self {
            started: SystemTime::now(),
            last: Scene::Off,
            publisher: DiscordPublisher::default(),
        }
    }

    pub(super) fn update(&mut self, detail: &str, state: &AppState, shell: Option<&mut ShellHost>) {
        let scene = match detail {
            "full" => match state {
                AppState::StartupLoader(StartupContentState::Preparing { .. }) => {
                    Scene::Loader("preparing")
                }
                AppState::StartupLoader(_) => Scene::Loader("startup"),
                AppState::Shell => Scene::Menu(
                    shell
                        .as_ref()
                        .map_or("main", |s| s.app.current_screen().media_id()),
                ),
                AppState::HostStarting { .. } | AppState::BattleLoading { .. } => {
                    Scene::Loader("battle")
                }
                AppState::SitOut { .. } => Scene::Menu("mp"),
                AppState::Battle(_) => Scene::Battle,
            },
            "game" => Scene::Game,
            _ => Scene::Off,
        };
        if self.last != scene {
            self.last = scene;
            let mut input = match scene {
                Scene::Off => PresenceSceneState::default(),
                Scene::Game => PresenceSceneState {
                    scene: "game".into(),
                    ..Default::default()
                },
                Scene::Loader(loader) => PresenceSceneState {
                    scene: "loader".into(),
                    loader: Some(loader.into()),
                    ..Default::default()
                },
                Scene::Menu(screen) => PresenceSceneState {
                    scene: "menu".into(),
                    screen: Some(screen.into()),
                    ..Default::default()
                },
                Scene::Battle => {
                    let AppState::Battle(battle) = state else {
                        return;
                    };
                    let (era, server) = match &battle.authority {
                        BattleAuthority::InstantAction { era, .. } => (era, None),
                        BattleAuthority::Online {
                            launch,
                            era,
                            server_name,
                            ..
                        } => (era, Some((launch.kind, server_name.as_deref()))),
                    };
                    let maps = shell
                        .as_ref()
                        .map_or(&[][..], |s| s.app.data.maps.as_slice());
                    battle_scene(
                        maps,
                        battle.authority.family(),
                        battle.map_id(),
                        era,
                        server,
                    )
                }
            };
            input.started = Some(
                self.started
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            );
            self.publisher
                .set(discord_activity(&input, detail, DISCORD_LARGE_IMAGE));
        }
        if let Some(shell) = shell {
            shell.update_discord_status(detail, self.publisher.connected());
        }
    }
}

fn battle_scene(
    maps: &[ShellMap],
    family: GameFamily,
    map: &str,
    era: &str,
    server: Option<(MultiplayerKind, Option<&str>)>,
) -> PresenceSceneState {
    let id = map.rsplit('/').next().unwrap_or(map);
    let name = maps
        .iter()
        .find(|m| m.family == family && m.id.eq_ignore_ascii_case(id) && m.title_resolved)
        .map(|m| m.name.as_str())
        .or_else(|| match family {
            GameFamily::Swbf1 => bfe_family::swbf1::map_title(id),
            GameFamily::Swbf2 => bfe_family::swbf2::map_title(id),
        });
    PresenceSceneState {
        scene: "battle".into(),
        map: Some(id.into()),
        map_name: name.map(str::to_owned),
        era: Some(era.into()),
        network: server.is_some(),
        lan: matches!(server, Some((MultiplayerKind::Lan, _))),
        server: server.map(|(_, name)| PresenceServerInfo {
            name: name.map(str::to_owned),
            ..Default::default()
        }),
        since: Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        ),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn map_and_server_uses_the_played_game_and_public_name_only() {
        let maps = bfe_shell::data::read_maps(
            Some(&json!({"nab2":{"name":"THEED"}, "swbf2/nab2":{"name":"NABOO CITY"}})),
            &Default::default(),
        );
        let name = bfe_desktop::presence::server_name("  Example\n\u{202e} server  ");
        let mut scene = battle_scene(
            &maps,
            GameFamily::Swbf2,
            "swbf2/nab2",
            "gcw",
            Some((MultiplayerKind::Online, name.as_deref())),
        );
        scene.started = Some(100);
        let full = discord_activity(&scene, "full", DISCORD_LARGE_IMAGE).unwrap();
        assert_eq!(full["details"], "Online: Naboo City");
        assert_eq!(full["state"], "Example server");
        assert_eq!(full["timestamps"]["start"], scene.since.unwrap());
        assert!(full.get("party").is_none());

        let game = discord_activity(&scene, "game", DISCORD_LARGE_IMAGE).unwrap();
        assert_eq!(
            game,
            json!({
                "timestamps":{"start":100},
                "assets":{"large_image":"logo","large_text":"Battlefront Eternal"}
            })
        );
        assert_eq!(discord_activity(&scene, "off", DISCORD_LARGE_IMAGE), None);
    }

    #[test]
    fn no_address_or_fake_player_count_for_an_unnamed_lan_server() {
        let scene = battle_scene(
            &[],
            GameFamily::Swbf1,
            "nab2",
            "cw",
            Some((MultiplayerKind::Lan, None)),
        );
        let activity = discord_activity(&scene, "full", "").unwrap();
        assert_eq!(activity["details"], "LAN: Naboo: Theed");
        assert_eq!(activity["state"], "Clone Wars");
        assert!(activity.get("party").is_none());
        let solo = battle_scene(&[], GameFamily::Swbf1, "nab2", "cw", None);
        assert_eq!(
            discord_activity(&solo, "full", "").unwrap()["details"],
            "Instant Action: Naboo: Theed"
        );
    }
}
