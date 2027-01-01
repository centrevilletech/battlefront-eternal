//! Unified battle controller for Instant Action (`WorldThread`) and Online (`online::client::Client`)
//! battles, integrating `bfe-battle-ui` (`SpawnScreenController`, `ScoreboardController`,
//! `PauseMenu`, `ChatController`) over the native 3D `Scene` and `HudModel`.
//!
//! ## Architecture and Invariants
//! - **Single Unified 3D + HUD Framebuffer**: Both Instant Action and Online battles
//!   render 3D world geometry, sky, terrain, units, particles, and 2D/3D-anchored HUD
//!   and battle overlays (`SpawnScreenController`, `ScoreboardController`, `PauseMenu`,
//!   `ChatController`) into `Scene.canvas.framebuffer` via a single `scene.draw(&view)`
//!   pass per frame.
//! - **Exclusive `Context::world_admit` Admission**: Instant Action admits the mission
//!   simulation exclusively through `WorldThread::admit_selected` (`Prepared::selected` ->
//!   `Context::world_admit`) on a dedicated `"bfe-world-60hz"` thread; no stand-in or
//!   fallback authority exists. If admission fails, the error is surfaced to the player.
//! - **Non-blocking Render/World Coupling**: The render thread drains `Publication`
//!   batches via `try_recv` and sends `WorldMessage::Step` via `mpsc::Sender::send`,
//!   guaranteeing `0` render-thread blocks on the 60 Hz world thread.
//!
//! ## Coordinate Spaces and HUD / Overlay Composition
//! - **3D World Pass (`Scene::draw`)**:
//!   Renders skybox, terrain heightmap/blendmap, static props, water reflections,
//!   skeletal/skinned soldiers and vehicles, ordnances, explosions, particles, and
//!   post-processing into `Scene.canvas.framebuffer` using the interpolated [`View`]
//!   camera matrix.
//! - **In-Battle HUD (`HudModel`)**:
//!   Maintains a pre-allocated 2048-quad batch (`scene.bridge.hud_model.batch`) in a
//!   1024-wide logical interface space (`height = interface_height(w, h)`).
//!   During steady combat (all 2D overlays closed), `hud_model_update()` and
//!   `hud_model.build(0)` update only dirty quad vertex ranges (`start..end`),
//!   and `bridge.hud_sync_batch(false)` copies only the modified slice into
//!   `scene.core`'s HUD pass with zero heap allocations.
//! - **Battle UI Overlays (`bfe-battle-ui`)**:
//!   When `SpawnScreenController`, `ScoreboardController`, `PauseMenu`, or
//!   `ChatController` is open:
//!   1. [`BattleController::sync_ports_cold`] copies the latest reinforcement ticket
//!      counts, command post owners, player life state, and scoreboard roster rows
//!      from `replicas.hud` and `Receiver` into [`LiveSpawnPort`] and [`LiveScoreboardPort`].
//!   2. [`BattleController::update_and_build_overlays`] updates the active controller
//!      and emits its quads into `hud_model.batch` (either directly via `HudBatchSurface`
//!      or by compositing `self.overlay_batch` via [`BattleController::append_batch`]).
//!   3. `bridge.hud_sync_batch(true)` uploads the full active quad range for that frame.
//!
//! ## Instant Action vs Online Authority Parity
//! | Aspect | `BattleAuthority::InstantAction` | `BattleAuthority::Online` |
//! |---|---|---|
//! | World Admission | `WorldThread::admit_selected` (`Context::world_admit`) | Remote/local `bfeserver` (`GET /info` + UDP/WebRTC) |
//! | Simulation Thread | Dedicated 60 Hz `"bfe-world-60hz"` thread | Server-authoritative 60 Hz loop |
//! | Snapshot Delivery | Lock-free `mpsc::Receiver<Publication>` (`poll_publications`) | Network datagrams (`OnlineClient::receive`) |
//! | Input Delivery | `WorldMessage::Step { command, look, flight }`, stamped for its world tick | `OnlineClient::step` + `OnlineClient::send` |
//! | Client Prediction | `Sender::tick` + `Replay::frame` + `MapCamera::follow` | `OnlineClient::step` + `OnlineClient::present` |
//! | Spawn / Respawn | `WorldMessage::Spawn` / `WorldMessage::Respawn` | `Sender::request_spawn` / `Sender::request_suicide` |
//! | Pause Behavior | Pauses `"bfe-world-60hz"` (`world.set_paused(true)`) | Simulation continues on server; shows `PLAYER LIST` |
//! | Restart Mission | Re-admits current playlist entry from tick 0 | Hidden in online mode (`PauseRestartMode::Hidden`) |
//!
//! ## Scoreboard Pages and Post-Match Flow (`LiveScoreboardPort` + `ScoreboardController`)
//! - **`BoardPage::Table`**:
//!   Displays the two faction headers (`REPUBLIC` vs `CIS` or `REBEL ALLIANCE` vs
//!   `GALACTIC EMPIRE`), live reinforcement ticket counts, and sorted per-unit rows
//!   with `Name`, `Kills`, `Deaths`, `Team Kills`, `Points`, and online `Ping`.
//! - **`BoardPage::Details`**:
//!   Displays personal match/career statistics (`PersonalStatRow`) for the highlighted
//!   player or AI unit slot.
//! - **`BoardPage::Awards`**:
//!   Available when the match ends (`BoardState::End`); displays post-battle medals
//!   and awards (`AwardRow`) together with the `DONE` action button.
//! - **Playlist Progression on `DONE`**:
//!   Activating `DONE` invokes [`ScoreboardPort::restart`] on [`LiveScoreboardPort`],
//!   which sets `done_triggered = true`. On the next [`BattleController::step_and_draw`]
//!   tick, `done_triggered` emits [`BattleTransition::NextPlaylistBattle`] in Instant
//!   Action (advancing `playlist_index -> playlist_index + 1` in `request.playlist`)
//!   or [`BattleTransition::LeaveOnline`] in Online mode.
//!
//! ## Spawn Screen Tactical Map and Class Selection (`LiveSpawnPort` + `SpawnScreenController`)
//! - **Class Roster (`rosters[0..2]`)**:
//!   Populated from `replicas.hud.class_meta` with up to 5 playable classes per faction,
//!   preserving each class's network registry ID (`class_registry_ids`) and localized
//!   weapon list (`BLASTER RIFLE`, `BLASTER PISTOL`, `THERMAL DETONATOR`, etc.).
//! - **Command Posts (`posts` & `post_ids`)**:
//!   Populated from `replicas.hud.post_meta` with world-space `[x, y, z]` coordinates
//!   projected onto the overhead map via `MapProjection` (`map_x`, `map_z`, `map_half`,
//!   `post_icon_size`). Posts owned by the player's team (or neutral) are marked
//!   `eligible = true`.
//! - **Spawn Dispatch (`PendingSpawnChoice`)**:
//!   Confirming spawn (`Enter`, `Space`, or clicking `SPAWN`) records a
//!   [`PendingSpawnChoice`] on [`LiveSpawnPort`], which [`BattleController::flush_spawn_requests`]
//!   sends as `WorldMessage::Spawn { team, class_name, post_name }` in Instant Action
//!   or `Sender::request_spawn(team, class_reg_id, post_reg_id)` in Online mode.
//!
//! ## Escape Pause Menu (`PauseMenu`)
//! - **Instant Action Mode**: Exposes `RESUME`, `RESPAWN`, `RESTART MISSION`
//!   (`PauseRestartMode::Custom`), `OPTIONS`, `CONTROLS`, `QUIT TO MAIN MENU`,
//!   and `EXIT TO <system>`. Battlefront II also offers `FREE CAMERA` and `FAKE CONSOLE` on foot.
//!   The menu and its free camera both pause the 60 Hz world thread.
//! - **Online Mode**: Hides `RESTART MISSION` (`PauseRestartMode::Hidden`), enables
//!   `PLAYER LIST` (`show_player_list = true`), and keeps the network session
//!   running while the overlay is open.

pub mod screens;
use screens::HeroRow;
#[cfg(test)]
mod admission_controls;
mod change_screen;
mod free_camera;
mod fake_console;
mod name_tags;
mod screenshot;
mod shortcuts;
pub(crate) mod spawn_answer;
#[cfg(feature = "host-stills")]
mod stills_aim;
use bfe_interface::hotkeys::ControlContext;
use crate::{
    app::settings::AppSettingsStore,
    audio::SharedAudioRouter,
    generated_input::{ClientCommand, ClientFlightCommand, ClientLook},
    host::{World, STEP},
    input::{BattleInput, InputTrigger, ViewActions},
    local::{
        options::Options as LocalOptions,
        thread::{WorldMessage, WorldThread, WorldTickStats},
    },
    online::{
        client::Client as OnlineClient,
        hud::{Hud, HudClassMeta, HudOwnSummary, HudPostMeta},
        input::Sender,
        receiver::Receiver,
        replay::Replay,
    },
    scene::{MapCamera, Scene, View},
};
use bfe_battle_ui::{
    hud_input::{route_battle_key, BattleKeyAction, ChatController},
    pause::{ConfirmKind, PauseMenu, PauseRespawnConfig, PauseRestartMode},
    scoreboard::{
        AwardRow, BoardPage, BoardState, CharacterRecord, CharacterStatsEntry, MatchStateFlags,
        PersonalStatRow, PlayerListRow, ScoreRow, ScoreboardAction, ScoreboardController,
        ScoreboardPad, ScoreboardPort, TeamHeader, WorldScoreboardPort,
    },
    shapes::{
        interface_height, root_anchor, to_interface, BattleUiAssets, GameFamily, HudBatchSurface,
    },
    spawn::{
        CameraShot, HumanSpawnFacts, MapProjection, OpenReason, SpawnClassEntry, SpawnHitTarget, SpawnInputAction,
        SpawnPort, SpawnPostEntry, SpawnRequest, SpawnScreenController, SpawnTeamFacts,
    },
};
use bfe_presentation::{aim::View as AimView, cameras::math::V8};
use bfe_render::{
    hud as render_hud,
    hud_model::layout::{HudArt as A, HudFrame as H},
    interface::{alpha, translate, Batch, Color, Draw, UV},
};
use bfe_shell::{launch::BattleRequest, screens::MultiplayerLaunch};
use std::path::Path;
use winit::{event::MouseButton, keyboard::KeyCode};

/// Commands one rendered frame may make: as the client's input clock
/// (maxSteps), so a frame of 0.1 s still makes one
/// for each of its six ticks.
const MAX_FRAME_STEPS: usize = 8;

fn initial_policy(source: &bfe_content::Value, era: &str) -> bfe_content::mission::Policy {
    let query = bfe_content::mission::Query::parse(&format!("?era={era}"));
    let world = bfe_content::mission::select_mission(source, &query);
    bfe_content::mission::spawn_policy(&query, world.get("mission"))
}

/// The Hero page's rule as the hero award takes it.
pub(crate) fn hero_settings(rule: &bfe_shell::screens::match_pages::HeroRule) -> bfe_sim::battle::rules::hero_award::HeroSettings {
    use bfe_sim::battle::rules::hero_award::{HeroAssign, HeroSettings, HeroUnlock};
    HeroSettings {
        unlock: if rule.by_points { HeroUnlock::Points(rule.points) } else { HeroUnlock::Seconds(rule.seconds) },
        assign: match rule.assign { 1 => HeroAssign::Worst, 2 => HeroAssign::Random, _ => HeroAssign::Best },
        humans_only: rule.humans_only,
        respawn: rule.respawn,
    }
}

fn next_online_launch(launch: &MultiplayerLaunch, next: Option<&crate::online::rotation::NextMatch>) -> MultiplayerLaunch {
    let mut launch = launch.clone();
    if let Some(next) = next {
        launch.family = next.family;
        launch.map.clone_from(&next.map);
        launch.side.clone_from(&next.side);
        if next.family == GameFamily::Swbf2 {
            launch.era.clone_from(&next.era);
        }
    } else {
        // Turned away because the server changed battle meanwhile: which battle it
        // runs now is known once it answers (the loading screen follows then).
        launch.map.clear();
    }
    launch
}

/// The Instant Action player: his profile's name and its Battlefront II career (how many of
/// each medal it holds; none for a fresh one).
#[derive(Clone, Copy, Debug)]
pub struct IaPlayer<'a> {
    pub audio_language: &'a str,
    pub name: &'a str,
    pub career: Option<[u16; 9]>,
}

/// Worker-owned admission results contain no GL objects or render-thread Rc values.
pub struct InstantAdmission {
    pub(super) setup: Option<super::replays::LocalSetup>,
    pub(super) playback: Option<super::replays::Playback>,
    pub(super) request: BattleRequest,
    pub(super) playlist_index: usize,
    pub(super) family: GameFamily,
    pub(super) map_id: String,
    pub(super) era: String,
    pub(super) mode: String,
    pub(super) world: WorldThread,
    pub(super) admitted: crate::local::thread::AdmittedWorldInfo,
    /// The AI the battle fields, as a bug report names it ([`ai_words`]).
    pub(super) ai: String,
    /// The game folder the world and scene were read from, held from the moment it was composed
    /// for the battle's life; none for a replay (composed when it opens).
    pub(super) played: Option<bfe_content::mods::HeldRoot>,
}
pub struct OnlineAdmission {
    launch: MultiplayerLaunch,
    /// The `HOST:PORT` that answered; later /info probes (rotation, rejoin) ask it.
    target: String,
    server_info: crate::online::info::Server,
    /// The battle the server named, resolved once before any content was read.
    selection: crate::online::selection::Selection,
    endpoint: Box<bfe_transport::endpoint::Endpoint>,
    /// The scene of the battle this join plays; none for a battle it sits
    /// out.
    graphics: Option<crate::scene::Prepared>,
    /// The games this build plays: a battle of one it does not is sat out.
    gate: bfe_family::Gate,
    /// The root the scene was read from, held from the moment it was composed for the battle's
    /// life.
    played: bfe_content::mods::HeldRoot,
    library: bool,
}

impl OnlineAdmission {
    /// The map-free connection of a battle this join sits out, of either
    /// game, with the launch to carry on to the next battle; none for a battle
    /// it plays.
    pub fn sit_out(self, record:Option<&std::path::Path>) -> Result<(crate::online::sitout::SitOut, MultiplayerLaunch), Self> {
        use crate::online::sitout::{SitOut, Why};
        if self.graphics.is_some() {
            return Err(self);
        }
        let Some(expected) = self.selection.join.clone() else { return Err(self) };
        let why = if self.launch.spectate { Why::Spectator } else if self.gate.plays(self.selection.family) { Why::NoMap } else { Why::Unavailable };
        let client = crate::online::lobby_client::LobbyClient::connect(self.endpoint, expected);
        let recording=record.and_then(|dir|crate::online::recording::Scores::create(dir,&self.selection,&self.server_info).map_err(|e|eprintln!("Score recording unavailable: {e}")).ok());
        // A battle on a server's mod map the player lacks names the mods it needs.
        let needs=with_coming(crate::online::info::needed_mods(&self.server_info,&self.selection),self.selection.family);
        let mut session=SitOut::new(client,self.target,self.server_info.query,why);session.recording=recording;session.needs=needs;
        Ok((session,self.launch))
    }
}

/// The needed mods the player lacks that the featured list holds for a later client, each with
/// what the game waits on (`entry_coming`): the sit-out screen says so.
fn with_coming(
    mut needs: Vec<crate::online::sitout::NeededMod>,
    family: bfe_family::GameFamily,
) -> Vec<crate::online::sitout::NeededMod> {
    use crate::online::sitout::Held;
    if needs.iter().all(|needed| needed.held == Held::Ready) {
        return needs;
    }
    let mods = crate::app::settings::current_desktop_paths().user_data.join("mods");
    let catalogue = bfe_desktop::mods::catalogue::load_cached_catalogue(&mods);
    for needed in needs.iter_mut().filter(|needed| needed.held != Held::Ready) {
        needed.coming = catalogue
            .mods
            .iter()
            .find(|entry| entry.id == needed.id && entry.game == family)
            .and_then(super::mods_manager::entry_coming);
    }
    needs
}

/// A join's error when the player leaves the loading screen while it waits on the server
/// (Escape or the controller's back): the shell is already back at the server list.
pub(crate) const JOIN_CANCELLED: &str = "The join was cancelled.";
/// No target of a join could be reached (see [`join_targets`]).
const NOT_REACHED: &str = "The listed address does not answer.";

/// Waits `total` in short slices: false as soon as `cancelled` is set.
fn wait_unless_cancelled(cancelled: &std::sync::atomic::AtomicBool, total: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + total;
    loop {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
    }
}

/// A join's preparation over its direct `targets` (`prepare`: `online::info::prepare_for_role`
/// for one target), each in turn. A server changing battle or restarting may not answer for a
/// moment: while every target fails that way, try again for up to ten seconds. The first error
/// from a server that answered explains more than an unreachable address does. A reply naming a
/// battle this build will not join ends the join: the server's other addresses name the same
/// battle. A server whose battle is over (end table) names the next battle (`next_of`, told
/// once to `announced`), and a server loading its next battle answers with the battle before in
/// its loading state: in both the join waits until that battle runs and joins it (up to 90 s),
/// rather than load the finished battle and be turned away. `cancelled` (the player left the
/// loading screen) is checked before every target and through every wait, in 50 ms slices: the
/// join ends at once with [`JOIN_CANCELLED`]. With `other_way`, a round in which no target could
/// be reached at all ends the join with [`NOT_REACHED`] for the caller to try its other way.
pub(crate) fn join_targets<R>(
    targets: &[String],
    other_way: bool,
    cancelled: &std::sync::atomic::AtomicBool,
    mut prepare: impl FnMut(&str) -> Result<R, crate::online::info::PrepareError>,
    next_of: impl Fn(&R) -> Option<String>,
    mut announced: impl FnMut(&str),
) -> Result<(String, R), String> {
    use crate::online::info::{loading, transient, unreachable, PrepareError};
    use std::time::{Duration, Instant};
    let pause = Duration::from_millis(500);
    let mut started = Instant::now();
    let mut between: Option<Instant> = None;
    let mut failure: Option<(bool, String)> = None;
    'rounds: loop {
        let mut retry = true;
        let mut reached = false;
        for target in targets {
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return Err(JOIN_CANCELLED.into());
            }
            let result = prepare(target);
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return Err(JOIN_CANCELLED.into());
            }
            match result {
                Ok(ready) => {
                    if let Some(next) = next_of(&ready) {
                        let since = *between.get_or_insert_with(|| {
                            eprintln!("online join: {target} is between battles; waiting for the next one");
                            announced(&next);
                            Instant::now()
                        });
                        if since.elapsed() < Duration::from_secs(90) {
                            started = Instant::now();
                            if !wait_unless_cancelled(cancelled, pause) {
                                return Err(JOIN_CANCELLED.into());
                            }
                            continue 'rounds;
                        }
                    }
                    eprintln!("online join: {target} answered");
                    return Ok((target.clone(), ready));
                }
                Err(PrepareError::Refused(error)) => {
                    eprintln!("online join: {target}: {error}");
                    return Err(error);
                }
                // A server loading its next battle answers with the battle before: wait for the
                // next one as for a battle announced next, and say so if it takes too long.
                Err(PrepareError::Failed(error)) if loading(&error) => {
                    let since = *between.get_or_insert_with(|| {
                        eprintln!("online join: {target} is loading its next battle; waiting for it");
                        Instant::now()
                    });
                    if since.elapsed() < Duration::from_secs(90) {
                        started = Instant::now();
                        if !wait_unless_cancelled(cancelled, pause) {
                            return Err(JOIN_CANCELLED.into());
                        }
                        continue 'rounds;
                    }
                    eprintln!("online join: {target}: {error}");
                    retry = false;
                    reached = true;
                    failure = Some((true, error));
                }
                Err(PrepareError::Failed(error)) => {
                    eprintln!("online join: {target}: {error}");
                    retry &= transient(&error);
                    let answered = if other_way { !transient(&error) } else { !unreachable(&error) };
                    reached |= answered;
                    if failure.as_ref().is_none_or(|(had, _)| answered && !had) {
                        failure = Some((answered, error));
                    }
                }
            }
        }
        if other_way && between.is_none() && !reached {
            return Err(NOT_REACHED.into());
        }
        if !retry || started.elapsed() >= Duration::from_secs(10) {
            break;
        }
        if !wait_unless_cancelled(cancelled, pause) {
            return Err(JOIN_CANCELLED.into());
        }
    }
    let error = failure.map(|(_, e)| e).unwrap_or_default();
    Err(if transient(&error) {
        "The server did not answer: it may be changing battle or restarting. Try again in a moment.".to_string()
    } else {
        error
    })
}

/// The scene of the battle a join plays: a 2004 battle's from the content
/// root and its query, as released; a 2005 battle's by the 2005 loader from
/// the 2005 content folder and its content query, reading the files the
/// offered digest was computed from as they were then (the selection's pinned
/// generation, released once read); none for a battle the join sits out, of
/// either game, which reads none of that game's content.
fn online_scene(
    root: &Path,
    server: &crate::online::info::Server,
    selection: &mut crate::online::selection::Selection,
    textures: crate::scene::TextureOptions,
    audio_language: &str,
) -> Result<Option<crate::scene::Prepared>, String> {
    match selection.family {
        _ if selection.sits_out() => Ok(None),
        GameFamily::Swbf1 => Scene::prepare_online(root, &server.query, textures, audio_language).map(Some),
        GameFamily::Swbf2 => {
            let content = online_content_swbf2(root, server, selection, textures)?;
            Scene::prepare_online_content(content, &selection.map, audio_language).map(Some)
        }
    }
}

/// The content of a 2005 battle a join plays, from which its scene and its
/// prediction are made: the files its offered digest was computed from as
/// they were read then, every other file from the folder.
fn online_content_swbf2(
    root: &Path,
    server: &crate::online::info::Server,
    selection: &mut crate::online::selection::Selection,
    textures: crate::scene::TextureOptions,
) -> Result<bfe_content_native::BattleContent, String> {
    let query = bfe_family::swbf2::content_query(&server.query, &selection.map).ok_or("invalid Battlefront II battle query")?;
    let pinned = selection.pinned.take();
    Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(root), &selection.map, &query, textures, pinned)
}

/// Transition out of the active battle.
#[derive(Clone, Debug)]
///
/// Returned by [`BattleController::step_and_draw`] when the active battle concludes
/// (via post-match scoreboard `DONE`), restarts (`PauseMenu` `RESTART MISSION`),
/// returns to the front-end (`QUIT TO MAIN MENU` / `LEAVE GAME`), or exits to desktop.
pub enum BattleTransition {
    /// Advance to the next mission, wrapping an Instant Action playlist.
    NextPlaylistBattle {
        /// Launch parameters and playlist for the Instant Action session.
        request: BattleRequest,
    },
    /// Restart the current Instant Action mission from tick 0.
    RestartMission {
        /// Launch parameters and playlist for the Instant Action session.
        request: BattleRequest,
        /// Zero-based index of the mission to re-admit.
        playlist_index: usize,
    },
    /// Quit from an Instant Action battle back to the front-end Main Menu.
    QuitToMainMenu,
    /// Leave an Online battle (or disconnect) back to the Multiplayer Server Browser.
    LeaveOnline {
        /// Optional disconnect or network fault message to display in a popup.
        reason: Option<String>,
    },
    /// Rejoin the ready server match after the end table.
    NextOnlineBattle { launch: MultiplayerLaunch },
    /// The server's signed answer gave this 2005 join the sit-out role: the
    /// map-free session takes the battle's connection
    /// ([`BattleController::hand_over_sit_out`]).
    SitOutOnline,
    /// Exit the entire application to the desktop (`EXIT TO <system>`).
    ExitToWindows,
}

/// Pending spawn selection queued from `LiveSpawnPort::request`.
#[derive(Clone, Debug, PartialEq)]
///
/// Created by [`LiveSpawnPort::request`] when the player clicks `SPAWN` or presses
/// `Enter`/`Space` on the spawn screen, and consumed on the next frame by
/// [`BattleController::flush_spawn_requests`].
pub struct PendingSpawnChoice {
    /// Selected faction team index (`1` or `2`).
    pub team: u8,
    /// Zero-based class index within the team's spawn roster.
    pub class_idx: usize,
    /// The picked position for finding the nearest alternative if this post disappears.
    pub post_position: [f64; 3],
    /// Network registry ID of the selected unit class (`OnlineClient` spawn request).
    pub class_reg_id: u16,
    /// Network registry ID of the selected command post (`OnlineClient` spawn request).
    pub post_reg_id: u16,
    /// Engine class name (e.g. `"rep_inf_trooper"`, `"cis_inf_battledroid"`).
    pub class_name: String,
    /// Engine command post identifier (e.g. `"cp1"`, `"cp2"`).
    pub post_name: String,
}

/// Spawn screen port backed by the live battle HUD metadata and authority.
///
/// Implements [`bfe_battle_ui::spawn::SpawnPort`] by bridging the mission's replicated
/// [`HudClassMeta`], [`HudPostMeta`], team reinforcement ticket counters, and local
/// player life phase into `SpawnScreenController`.
pub struct LiveSpawnPort {
    /// Current human player life phase, selected team, class, and command post.
    pub human: HumanSpawnFacts,
    /// The screen is open for a change of unit at a post: no team switch.
    pub changing_unit: bool,
    /// Reason the world refused the last change of unit at a post, while the screen stays open.
    pub change_refused: Option<String>,
    /// Team headers, faction icons, objectives, and reinforcement ticket counts for teams 1 and 2.
    pub teams: [SpawnTeamFacts; 2],
    /// Selectable unit class rosters for teams 1 and 2.
    pub rosters: [Vec<SpawnClassEntry>; 2],
    /// Network registry IDs corresponding to each entry in `rosters`.
    pub class_registry_ids: [Vec<usize>; 2],
    /// Command posts displayed on the overhead tactical map.
    pub posts: Vec<SpawnPostEntry>,
    /// Network registry IDs corresponding to each entry in `posts`.
    pub post_ids: Vec<usize>,
    /// Spawn selection queued when the player clicks `SPAWN` or presses `Enter`/`Space`.
    pub pending_spawn: Option<PendingSpawnChoice>,
    /// Suicide / respawn flag queued when the player triggers respawn.
    pub pending_suicide: bool,
    post_vehicles:std::collections::HashMap<String,[Vec<String>;2]>,
    spawn_eligibility: HudOwnSummary,
    /// What a 2005 mission adds (nothing in a 2004 battle).
    pub mission: MissionLauncher,
}

/// What a 2005 mission adds to the launcher's port. The default, a 2004
/// battle's, adds nothing.
#[derive(Clone, Debug, Default)]
pub struct MissionLauncher {
    /// Seconds the mission's personal clock still holds a deployment (the
    /// 2005 game shows no number for it).
    pub deploy_wait: Option<f64>,
    /// Seconds until the spawn wave gives the player's chosen deployment a
    /// body (a server's battle: his team spawns every 15 seconds). The 2005
    /// game shows them once he has chosen, centred on the screen.
    pub deploy_due: Option<f64>,
    /// Seconds to the spawn wave the player can still make while he holds no pick (he took his back to
    /// choose again): the server deploys him with it if he picks before it comes, else with the wave after it.
    pub deploy_next: Option<f64>,
    /// The game's line under that count ("Change Unit or Spawn Point").
    pub ready_note: String,
    /// How the count moves: none for the game's still number (Classic).
    pub count_style: Option<super::spawn_count::Style>,
    /// The count's motion between frames.
    pub count: super::spawn_count::CountMotion,
    /// The mission places a player who names no post.
    pub places: bool,
    /// Scripted and mobile pins follow these permanent map posts.
    pub placed_posts: usize,
    /// A post without a display name shows none (the 2005 game names none of
    /// these posts on its spawn screen), never its mission label.
    pub unnamed_posts: bool,
    /// Per team, the points limit when the mission counts points (the plate's
    /// count is then the team's points).
    pub points: [Option<u32>; 2],
    /// The game's own line for a class at its limit.
    pub closed_note: String,
    /// The game's localized point deficit and unit-count formats.
    pub point_note: String,
    pub unit_note: String,
    pub maximum_note: String,
    pub specialists: [bfe_sim::battle::spawning::Specialists; 2],
    pub personal_points: i32,
    /// The player's open hero offer as the spawn screen shows it: the game's
    /// question with the hero's name ("Play as %s?") and the seconds left.
    pub hero_offer: Option<(String, f64)>,
}

/// How long the spawn page takes to put itself away for the wave (the menus' own fade).
pub const WAIT_FADE: f64 = bfe_shell::transition::PAGE_FADE;

/// Whether a keyboard key brings the spawn page back while only the wave countdown shows:
/// Escape (the 2004 and 2005 games' Back key on their ready screen; the pad's Back arrives as Escape)
/// and Backspace (the menus' secondary Back key).
pub fn spawn_wait_back_key(code: &str) -> bool {
    matches!(code, "Escape" | "Backspace")
}

/// Which of the spawn page and the scoreboard has the player's keys, pointer, wheel and pad, and which is drawn,
/// in both games: the one notion of "the spawn page is visible" every handler asks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverlayRoute {
    /// The spawn page is open (shown, or put away for the wave with only the count up).
    pub spawn_open: bool,
    /// The page is put away for the wave: only the count shows.
    pub spawn_hidden: bool,
    /// Either game's scoreboard is open.
    pub board_open: bool,
}

impl OverlayRoute {
    /// The spawn page is visible: open, not put away for the wave, no board over it.
    pub fn spawn_visible(self) -> bool {
        self.spawn_open && !self.spawn_hidden && !self.board_open
    }

    /// Tab opens the board in both games, alive or waiting for the wave; on the visible spawn page it steps the
    /// posts instead.
    pub fn tab_opens_board(self, code: &str, down: bool, repeat: bool) -> bool {
        code == "Tab" && down && !repeat && !self.board_open && !self.spawn_visible()
    }

    /// The board over the wait: the hidden page draws nothing and the board is updated and drawn.
    pub fn board_over_wait(self) -> bool {
        self.spawn_open && self.spawn_hidden && self.board_open
    }

    /// An open board takes the pointer, the clicks and the wheel before the spawn page.
    pub fn board_takes_pointer(self) -> bool {
        self.board_open
    }

    /// A Back key brings the put-away page back (or keeps the earlier pick) only with no board over it.
    pub fn back_reaches_page(self, code: &str) -> bool {
        spawn_wait_back_key(code) && self.spawn_open && !self.board_open
    }

    /// The pad's buttons speak the spawn page's keys (A spawns, the shoulders step the posts) only while it is
    /// visible; over a board they are the board's.
    pub fn pad_on_spawn_page(self) -> bool {
        self.spawn_visible()
    }
}

/// Escape (the pause action, by key or pad) on a 2005 Instant Action battle's end
/// table opens the pause menu, where RESTART MISSION plays the same battle again;
/// coming back from it leaves the results and their DONE as they were. On its
/// other pages the press first returns to the table, and online it keeps its own
/// meaning (the results there are the server's, with NEXT and the vote).
pub fn end_board_escape_opens_pause(state: BoardState, family: GameFamily, page: BoardPage, instant_action: bool) -> bool {
    instant_action && family == GameFamily::Swbf2 && state == BoardState::End && page == BoardPage::Table
}

/// Whether only the count shows: the battle holds a chosen deployment that still waits for its wave, and the
/// player has not brought the page back.
pub fn waiting_hidden(due: Option<f64>, page_back: bool) -> bool {
    due.is_some_and(|s| s.is_finite() && s > 0.) && !page_back
}

/// The spawn page's wave state: the player has chosen in a server battle and waits for his team's spawn wave. The
/// page fades away (`WAIT_FADE`) and only the count stays over the battle, until the player brings the page back
/// (`page_back`, Escape, Backspace or the pad's Back) to pick another unit or post; SPAWN puts it away again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpawnWait {
    /// The player brought the page back during the wait.
    pub page_back: bool,
    /// Seconds into the page's fade away, up to `WAIT_FADE`.
    pub fade: f64,
    /// In a server's battle the player took his pick back to choose again (both games' Back): the client
    /// asked the server to stop holding him ready, and keeps his earlier pick to send again if he leaves
    /// the page without choosing.
    pub browsing: bool,
}

/// What the wave count shows: the seconds and whether they are the wave he can still make while he chooses
/// (no pick held: the count says he is choosing and never promises a spawn), else his chosen pick's wave.
/// A server that ignores the take-back keeps him chosen: its count stays the chosen one.
pub fn shown_count(browsing: bool, due: Option<f64>, next: Option<f64>) -> (Option<f64>, bool) {
    match (browsing, due) {
        (true, None) => (next, true),
        _ => (due, false),
    }
}

impl SpawnWait {
    /// Back while only the count shows: the page comes back; in a server's battle the pick is taken back too
    /// (true: send the cancel).
    pub fn back(&mut self, online: bool) -> bool {
        self.page_back = true;
        self.browsing = online;
        online
    }

    /// Back again on the brought-back page without choosing: true when an earlier pick is to be sent again
    /// (he is ready with it as before); the page puts itself away for its wave.
    pub fn keep(&mut self) -> bool {
        let keep = self.browsing;
        if keep {
            self.browsing = false;
            self.page_back = false;
        }
        keep
    }

    /// A pick confirmed on the page: he is chosen again with it.
    pub fn picked(&mut self) {
        self.browsing = false;
        self.page_back = false;
    }

    /// Only the count shows: the page is open and not under the pause menu, and the wait is hidden.
    pub fn hidden(&self, open: bool, paused: bool, due: Option<f64>) -> bool {
        open && !paused && waiting_hidden(due, self.page_back)
    }

    /// The page has finished fading away.
    pub fn gone(&self, hidden: bool) -> bool {
        hidden && self.fade >= WAIT_FADE
    }

    /// The page's opacity: 1 shown, falling smoothly to 0 over `WAIT_FADE`.
    pub fn opacity(&self, hidden: bool) -> f64 {
        if !hidden {
            return 1.;
        }
        let t = (self.fade / WAIT_FADE).clamp(0., 1.);
        1. - t * t * (3. - 2. * t)
    }

    /// One frame: a page that closed or a choice the battle no longer holds ends the state; while hidden the fade
    /// runs, otherwise it restarts. True on the frame the fade ends (the page's stage stops being drawn).
    pub fn step(&mut self, open: bool, paused: bool, due: Option<f64>, dt: f64) -> bool {
        if !open || due.is_none() {
            self.page_back = false;
        }
        if !open {
            self.browsing = false;
        }
        if self.hidden(open, paused, due) {
            let before = self.fade;
            self.fade = (before + dt.max(0.)).min(WAIT_FADE);
            before < WAIT_FADE && self.fade >= WAIT_FADE
        } else {
            self.fade = 0.;
            false
        }
    }
}

#[cfg(test)]
mod spawn_wait_tests {
    use super::*;
    use bfe_battle_ui::scoreboard::{ScoreboardController, WorldScoreboardPort};
    use bfe_battle_ui::OwnedUiSurface;

    const FRAME: f64 = 1. / 60.;

    fn board(family: GameFamily) -> (ScoreboardController, WorldScoreboardPort, OwnedUiSurface) {
        let mut port = WorldScoreboardPort::new();
        port.family = family;
        port.network = true;
        (ScoreboardController::try_with_family(family, 768.).unwrap(), port, OwnedUiSurface::new(1024, 768))
    }

    // One frame of the battle's overlay update for the board, as `update_and_build_overlays` runs it: the
    // board is updated whenever the spawn page is not visible, told only whether the page is visible.
    fn frame(c: &mut ScoreboardController, port: &mut WorldScoreboardPort, surface: &OwnedUiSurface, route: OverlayRoute) {
        if !route.spawn_visible() {
            c.update(FRAME, port, surface, route.spawn_visible(), false);
        }
    }

    // Tab opens the board and a held Tab closes it on release, in both games, alive and dead (waiting for
    // the wave with only the count up); the 2005 battle always has its mission screen, which once kept
    // Tab from opening anything there.
    #[test]
    fn tab_opens_and_closes_the_board_in_both_games_alive_and_waiting() {
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            for (spawn_open, spawn_hidden, how) in [(false, false, "alive"), (true, true, "waiting for the wave")] {
                let (mut c, mut port, surface) = board(family);
                let mut route = OverlayRoute { spawn_open, spawn_hidden, board_open: false };
                assert!(route.tab_opens_board("Tab", true, false), "{family:?} {how}: Tab opens the board");
                assert!(c.peek(&port, &surface, route.spawn_visible(), false), "{family:?} {how}");
                let _ = c.input.key("Tab", true, false, false, false, |_, _| None);
                route.board_open = c.model.is_open();
                assert!(route.board_open && !route.spawn_visible());
                assert_eq!(route.board_over_wait(), spawn_hidden);
                assert!(!route.tab_opens_board("Tab", true, false), "an open board is not opened again");
                // Held past half a second: the board stays open while held, refreshed every frame.
                for _ in 0..40 {
                    frame(&mut c, &mut port, &surface, route);
                    assert!(c.model.is_open(), "{family:?} {how}: held, the board stays");
                }
                // Released: it closes.
                let _ = c.input.key("Tab", false, false, false, false, |_, _| None);
                frame(&mut c, &mut port, &surface, route);
                frame(&mut c, &mut port, &surface, route);
                assert!(!c.model.is_open(), "{family:?} {how}: released, the board closes");
                // A tap: the 2004 board stays pinned open; the 2005 board shows only while Tab is held.
                assert!(c.peek(&port, &surface, false, false));
                let _ = c.input.key("Tab", true, false, false, false, |_, _| None);
                frame(&mut c, &mut port, &surface, route);
                let _ = c.input.key("Tab", false, false, false, false, |_, _| None);
                for _ in 0..60 {
                    frame(&mut c, &mut port, &surface, route);
                }
                assert_eq!(c.model.is_open(), family == GameFamily::Swbf1, "{family:?} {how}: tapped");
            }
        }
        // On the visible spawn page Tab steps the posts.
        assert!(!OverlayRoute { spawn_open: true, spawn_hidden: false, board_open: false }.tab_opens_board("Tab", true, false));
    }

    // The board over the wait for the wave, in both games: it keeps the pointer, the clicks and the wheel,
    // Back keys do not pull the page back under it (nor keep the earlier pick), and the pad's buttons are the
    // board's; with the board closed the wait is as before.
    #[test]
    fn the_board_over_the_wave_wait_keeps_the_input_and_the_page_stays_put_away() {
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let over = OverlayRoute { spawn_open: true, spawn_hidden: true, board_open: true };
            assert!(!over.spawn_visible() && over.board_over_wait(), "{family:?}");
            assert!(over.board_takes_pointer());
            assert!(!over.back_reaches_page("Backspace") && !over.back_reaches_page("Escape"));
            assert!(!over.pad_on_spawn_page());
            // The scoreboard told the page is visible would close itself: it is told it is not.
            let (mut c, mut port, surface) = board(family);
            assert!(c.peek(&port, &surface, over.spawn_visible(), false));
            c.update(FRAME, &mut port, &surface, over.spawn_visible(), false);
            assert!(c.model.is_open(), "{family:?}: the board over the wait stays open");
            // Without the board: Back brings the page back, the pad speaks the page's keys once it is back.
            let wait = OverlayRoute { board_open: false, ..over };
            assert!(wait.back_reaches_page("Backspace") && wait.back_reaches_page("Escape"));
            assert!(!wait.board_takes_pointer() && !wait.pad_on_spawn_page());
            let back = OverlayRoute { spawn_hidden: false, ..wait };
            assert!(back.spawn_visible() && back.pad_on_spawn_page());
        }
    }

    // The pause action on a 2005 Instant Action battle's end table reaches the pause
    // menu (RESTART MISSION): on its other pages the press first returns to the table,
    // and coming back from pause leaves the results and DONE working. The 2004 board,
    // a board during play and every online board (NEXT and the vote) keep Escape.
    #[test]
    fn escape_opens_pause_only_on_the_2005_instant_action_end_table() {
        use bfe_battle_ui::scoreboard::ScoreboardAction;
        let opens = |state, family, page, instant_action| end_board_escape_opens_pause(state, family, page, instant_action);
        assert!(opens(BoardState::End, GameFamily::Swbf2, BoardPage::Table, true));
        assert!(!opens(BoardState::End, GameFamily::Swbf2, BoardPage::Table, false), "online keeps Escape");
        assert!(!opens(BoardState::End, GameFamily::Swbf1, BoardPage::Table, true), "the 2004 board keeps Escape");
        assert!(!opens(BoardState::Peek, GameFamily::Swbf2, BoardPage::Table, true), "during play Escape closes the board");
        for page in [BoardPage::Details, BoardPage::Awards, BoardPage::Players] {
            assert!(!opens(BoardState::End, GameFamily::Swbf2, page, true), "{page:?} first returns to the table");
        }
        // The board itself through one visit: details back to the table, then (with the
        // pause menu opened and closed over it, which does not touch it) DONE still quits.
        let (mut c, mut port, _surface) = board(GameFamily::Swbf2);
        port.network = false;
        port.can_restart = true;
        port.characters = vec![CharacterStatsEntry { slot: 0, team: 1, name: "Aster".into(), human: true, local: true, ..CharacterStatsEntry::default() }];
        c.model.open(BoardState::End, &port);
        assert!(opens(c.model.state, c.model.family, c.model.page, true));
        c.act(ScoreboardAction::Details, &mut port, 768.);
        assert!(!opens(c.model.state, c.model.family, c.model.page, true));
        c.back(&port, 768.);
        assert_eq!((c.model.state, c.model.page, c.model.is_open()), (BoardState::End, BoardPage::Table, true));
        assert!(c.quit(&mut port), "DONE still takes the next battle");
        assert_eq!(port.restarted_count, 1);
    }

    // Only a chosen deployment that still waits hides the page; the player bringing it back shows it.
    #[test]
    fn only_a_waiting_choice_hides_the_page() {
        assert!(!waiting_hidden(None, false), "nothing chosen: the page stays");
        assert!(waiting_hidden(Some(5.), false));
        assert!(!waiting_hidden(Some(5.), true), "brought back");
        assert!(!waiting_hidden(Some(0.), false), "the wave has come");
        assert!(!waiting_hidden(Some(f64::NAN), false));
    }

    // Back in a server's battle takes the pick back (a cancel is sent) and the count turns to the wave he can
    // still make, labelled as choosing; confirming holds a pick again; Back again keeps the earlier pick (sent
    // again); a server that ignores the take-back keeps him chosen and its count stays; Instant Action only
    // brings the page back.
    #[test]
    fn back_takes_the_pick_back_and_the_count_follows_the_server() {
        let frame = 1. / 60.;
        // A server that knows the rule: chosen (due 9 s), Back, then it reports him not chosen.
        let mut wait = SpawnWait::default();
        wait.step(true, false, Some(9.), WAIT_FADE);
        assert!(wait.back(true), "a cancel goes to the server");
        assert!(wait.browsing && wait.page_back);
        assert_eq!(shown_count(wait.browsing, Some(9.), Some(9.)), (Some(9.), false), "until the server answers");
        wait.step(true, false, None, frame);
        assert!(wait.browsing && !wait.hidden(true, false, None), "the page stays while he chooses");
        assert_eq!(shown_count(wait.browsing, None, Some(8.)), (Some(8.), true), "the wave he can still make");
        assert_eq!(shown_count(wait.browsing, None, None), (None, true), "no count from the server: none shows");
        // Confirming: chosen again; the server's count is his pick's.
        wait.picked();
        assert!(!wait.browsing && !wait.page_back);
        assert_eq!(shown_count(wait.browsing, Some(7.), None), (Some(7.), false));
        assert!(!wait.keep(), "nothing taken back: Back again keeps nothing");
        // Back, then Back again without choosing: the earlier pick goes again and the page puts itself away.
        wait.back(true);
        assert!(wait.keep() && !wait.browsing && !wait.page_back);
        wait.step(true, false, Some(6.), frame);
        assert!(wait.hidden(true, false, Some(6.)));
        // An older server ignores the take-back: still chosen, its count stays the chosen one.
        wait.back(true);
        wait.step(true, false, Some(5.), frame);
        assert!(!wait.hidden(true, false, Some(5.)), "the page is back as before");
        assert_eq!(shown_count(wait.browsing, Some(5.), None), (Some(5.), false));
        assert!(wait.keep());
        // The page closing (his body came) forgets the take-back.
        wait.back(true);
        wait.step(false, false, None, frame);
        assert_eq!(wait, SpawnWait::default());
        // Instant Action: the page only comes back; nothing to take back or keep.
        assert!(!wait.back(false));
        assert!(!wait.browsing && wait.page_back && !wait.keep());
    }

    // Escape (the original games' Back) and Backspace bring the page back; Space, Enter, Tab and chat do not.
    #[test]
    fn only_back_keys_bring_the_spawn_page_back() {
        assert!(spawn_wait_back_key("Escape"));
        assert!(spawn_wait_back_key("Backspace"));
        for other in ["Enter", "Space", "Tab", "KeyT", "KeyY", "ArrowDown", "F6"] {
            assert!(!spawn_wait_back_key(other), "{other} must not act as Back");
        }
    }

    // Pressing SPAWN in a server battle: the page fades away over WAIT_FADE and is gone; Escape brings it back at
    // once while the wait goes on; SPAWN hides it again (a new fade); the wave ends the state whether hidden or
    // open; the pause menu shows no clock-only state; a closed page forgets the choice to show it.
    #[test]
    fn the_page_fades_away_comes_back_and_goes_again() {
        let mut wait = SpawnWait::default();
        let due = Some(9.);
        let frame = 1. / 60.;
        assert!(!wait.step(true, false, None, frame), "choosing: nothing waits");
        assert_eq!(wait.opacity(wait.hidden(true, false, None)), 1.);
        let mut ended = 0;
        for _ in 0..20 {
            ended += u32::from(wait.step(true, false, due, frame));
        }
        let hidden = wait.hidden(true, false, due);
        assert!(hidden && wait.gone(hidden) && wait.opacity(hidden) == 0., "{wait:?}");
        assert_eq!(ended, 1, "the stage is put away once");
        // Halfway through a fade the page is half there.
        let mut half = SpawnWait::default();
        for _ in 0..((WAIT_FADE / 2. * 60.).round() as u32) {
            half.step(true, false, due, frame);
        }
        assert!((half.opacity(true) - 0.5).abs() < 0.05 && !half.gone(true));
        // Escape: the page is back at once, the wait goes on.
        wait.page_back = true;
        assert!(!wait.step(true, false, due, frame));
        assert!(!wait.hidden(true, false, due) && wait.opacity(false) == 1.);
        // SPAWN again: hidden again, a new fade.
        wait.page_back = false;
        assert!(!wait.step(true, false, due, frame) && !wait.gone(wait.hidden(true, false, due)));
        // The pause menu over it: no clock-only state.
        assert!(!wait.hidden(true, true, due));
        // The wave ends while the page is open: the state resets cleanly for the next life.
        wait.page_back = true;
        assert!(!wait.step(false, false, None, frame));
        assert_eq!(wait, SpawnWait::default());
        // The wave ends while hidden (clock-only): the state resets cleanly too.
        let mut direct = SpawnWait::default();
        direct.step(true, false, due, WAIT_FADE);
        assert!(direct.gone(direct.hidden(true, false, due)));
        assert!(!direct.step(false, false, None, frame));
        assert_eq!(direct, SpawnWait::default());
    }
}

/// The spawn screen's Math.random (gives its model no
/// other source): uniform in [0, 1) and different on every run, so a team
/// switch lands on any of the new team's posts, as the client's does.
pub(super) fn unit_random() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    static DRAWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64
}

impl MissionLauncher {
    pub fn specialist(&self, team: u8, index: usize) -> Option<bfe_sim::battle::spawning::Specialist> {
        self.specialists.get(usize::from(team.checked_sub(1)?))?.get(index).copied().flatten()
    }

    pub fn specialist_note(&self, team: u8, index: usize) -> String {
        let Some(row) = self.specialist(team, index) else { return String::new() };
        let missing = row.points.saturating_sub(self.personal_points);
        let reason = if missing > 0 {
            if self.point_note.is_empty() {
                bfe_render::counted!("Get {n} more points to unlock!", "Get {n} more point to unlock!", missing as usize)
            } else {
                self.point_note.replacen("%d", &missing.to_string(), 1)
            }
        } else if row.maximum.is_some_and(|max| row.alive >= max) {
            self.closed_note.clone()
        } else {
            String::new()
        };
        let count = match row.maximum {
            Some(max) if self.maximum_note.is_empty() => bfe_render::say!("Unit Count: {count}  Max: {max}", count = row.alive, max = max),
            None if self.unit_note.is_empty() => bfe_render::say!("Unit Count: {count}", count = row.alive),
            Some(max) => self.maximum_note.replacen("%d", &row.alive.to_string(), 1).replacen("%d", &max.to_string(), 1),
            None => self.unit_note.replacen("%d", &row.alive.to_string(), 1),
        };
        if reason.is_empty() { count } else { format!("{reason}\n{count}") }
    }
}

/// The name and emblem of the faction with this side code.
pub(super) fn faction(side: &str) -> (&'static str, &'static str) {
    match side {
        "rep" => ("REPUBLIC", "com_icon_republic"),
        "cis" => ("CIS", "com_icon_cis"),
        "all" => ("REBEL ALLIANCE", "com_icon_alliance"),
        "imp" => ("GALACTIC EMPIRE", "com_icon_imperial"),
        _ => ("", ""),
    }
}

impl LiveSpawnPort {
    /// The authority lists the player's eligible posts. A team preview
    /// uses ownership until that team's own list arrives.
    fn post_open(&self, team: u8, index: usize) -> bool {
        let Some(post) = self.posts.get(index) else { return false };
        post.eligible && if let Some(listed) = self.spawn_eligibility.listed_posts(team) {
            self.post_ids.get(index).is_some_and(|&id| listed.contains(&(id as u16)))
        } else {
            post.owner == team
        }
    }

    /// Input uses the hotspots of the frame the player saw. A mobile row can
    /// move in the list before the click is handled, so retain its pad name.
    pub(super) fn post_target(&self, team: u8, index: usize) -> Option<SpawnHitTarget> {
        let post = self.posts.get(index)?;
        if !self.post_open(team, index) {
            return None;
        }
        Some(if self.mission.places && index >= self.mission.placed_posts {
            SpawnHitTarget::Post(post.name.clone())
        } else {
            SpawnHitTarget::PostIndex(index)
        })
    }

    /// Constructs a [`LiveSpawnPort`] from the mission's extracted HUD class metadata,
    /// command post metadata, localization strings, and era (`"cw"` or `"gcw"`).
    ///
    /// ## Roster and Command Post Extraction
    /// 1. Selects faction side identifiers (`"rep"` vs `"cis"` for Clone Wars;
    ///    `"all"` vs `"imp"` for Galactic Civil War), display titles, and faction icon names.
    /// 2. Extracts up to 5 playable unit classes per faction from `class_meta`, preserving
    ///    their network registry IDs (`class_registry_ids`) and weapon loadout labels.
    /// 3. Populates the overhead map command post list (`posts` and `post_ids`) with
    ///    world-space `[x, y, z]` coordinates and initial team ownership.
    pub fn from_hud_meta(
        class_meta: &[HudClassMeta],
        post_meta: &[HudPostMeta],
        strings: &std::collections::HashMap<String, String>,
        era: &str,
    ) -> Self {
        // Resolve faction side keys, display titles, and emblem texture names for the era.
        let is_gcw = era.eq_ignore_ascii_case("gcw");
        // The mission, rather than the era, assigns faction to team number.
        // Keep the era defaults only for content-free interface fixtures.
        let side1 = class_meta
            .iter()
            .find(|c| c.team == 1)
            .map(|c| c.side.as_str())
            .unwrap_or(if is_gcw { "all" } else { "rep" });
        let side2 = class_meta
            .iter()
            .find(|c| c.team == 2)
            .map(|c| c.side.as_str())
            .unwrap_or(if is_gcw { "imp" } else { "cis" });
        let (name1, logo1) = faction(side1);
        let (name2, logo2) = faction(side2);

        let objective_text = strings
            .get("ifs.spawndisplay.spawnprompt")
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| {
                "ELIMINATE ENEMY REINFORCEMENTS OR CAPTURE ALL COMMAND POSTS".to_string()
            });

        let build_roster =
            |target_team: u8, target_side: &str| -> (Vec<SpawnClassEntry>, Vec<usize>) {
                let mut entries = Vec::new();
                let mut reg_ids = Vec::new();
                let mut classes: Vec<_> = class_meta
                    .iter()
                    .filter(|c| c.team == target_team)
                    .collect();
                classes.sort_by_key(|c| c.roster_order);
                for c in classes {
                    if entries.len() < 5 {
                        let weapons = if c.weapons.is_empty() {
                            vec!["BLASTER RIFLE".to_string(), "BLASTER PISTOL".to_string()]
                        } else {
                            c.weapons.clone()
                        };
                        entries.push(SpawnClassEntry {
                            class_name: c.class_name.clone(),
                            display_name: c.display_name.to_ascii_uppercase(),
                            weapons,
                            eligible: true,
                        });
                        reg_ids.push(c.registry_id);
                    }
                }
                if entries.is_empty() {
                    for (i, c) in class_meta.iter().take(5).enumerate() {
                        entries.push(SpawnClassEntry {
                            class_name: c.class_name.clone(),
                            display_name: c.display_name.to_ascii_uppercase(),
                            weapons: if c.weapons.is_empty() {
                                vec!["BLASTER RIFLE".to_string()]
                            } else {
                                c.weapons.clone()
                            },
                            eligible: true,
                        });
                        reg_ids.push(c.registry_id.max(i + 1));
                    }
                }
                if entries.is_empty() {
                    entries.push(SpawnClassEntry {
                        class_name: format!("{target_side}_inf_trooper"),
                        display_name: format!("{name1} TROOPER"),
                        weapons: vec![
                            "BLASTER RIFLE".to_string(),
                            "BLASTER PISTOL".to_string(),
                            "THERMAL DETONATOR (4)".to_string(),
                        ],
                        eligible: true,
                    });
                    reg_ids.push(1);
                }
                (entries, reg_ids)
            };

        let (roster1, ids1) = build_roster(1, side1);
        let (roster2, ids2) = build_roster(2, side2);

        // Populate command posts and their world-space `[x, y, z]` coordinates.
        let mut posts = Vec::new();
        let mut post_ids = Vec::new();
        for pm in post_meta {
            let owner = pm.team;
            posts.push(SpawnPostEntry {
                name: pm.name.clone(),
                display_name: pm.display_name.to_ascii_uppercase(),
                position: pm.position,
                owner,
                eligible: pm.active,
                vehicles: Vec::new(),
            });
            post_ids.push(pm.id);
        }
        if posts.is_empty() {
            posts.push(SpawnPostEntry {
                name: "cp1".to_string(),
                display_name: "COMMAND POST 1".to_string(),
                position: [-35.0, 0.0, -35.0],
                owner: 1,
                eligible: true,
                vehicles: Vec::new(),
            });
            post_ids.push(1);
            posts.push(SpawnPostEntry {
                name: "cp2".to_string(),
                display_name: "COMMAND POST 2".to_string(),
                position: [35.0, 0.0, 35.0],
                owner: 2,
                eligible: false,
                vehicles: Vec::new(),
            });
            post_ids.push(2);
        }

        Self {
            changing_unit: false,
            change_refused: None,
            human: HumanSpawnFacts {
                phase: "unspawned".to_string(),
                team: 1,
                class_name: roster1.first().map(|c| c.class_name.clone()),
                class_index: 0,
                // SpawnModel.open starts without a pick, as humanSpawn.state
                // does before the first life. Let choosePost find the front.
                post: None,
                can_switch_teams: true,
                spectator: false,
                over: false,
            },
            teams: [
                SpawnTeamFacts {
                    side: side1.to_string(),
                    name: name1.to_string(),
                    logo: logo1.to_string(),
                    translate_objectives: false,
                    objectives: vec![objective_text.clone()],
                    reinforcements: 150,
                },
                SpawnTeamFacts {
                    side: side2.to_string(),
                    name: name2.to_string(),
                    logo: logo2.to_string(),
                    translate_objectives: false,
                    objectives: vec![objective_text],
                    reinforcements: 150,
                },
            ],
            rosters: [roster1, roster2],
            class_registry_ids: [ids1, ids2],
            posts,
            post_ids,
            pending_spawn: None,
            pending_suicide: false,
            post_vehicles:std::collections::HashMap::new(),
            spawn_eligibility: HudOwnSummary::default(),
            mission: MissionLauncher::default(),
        }
    }

    fn sync_team_permission(&mut self, receiver: &Receiver) {
        self.human.can_switch_teams = receiver.welcomed && receiver.team_select;
    }

    /// Synchronizes reinforcement counts, command post ownership, and the local
    /// player's life phase from the latest HUD publication state.
    ///
    /// ## Live HUD Synchronization
    /// - Updates `self.human.phase` (`"alive"`, `"dead"`, `"ended"`, or `"awaiting"`)
    ///   from `own_alive` and `own_summary`.
    /// - Updates `self.teams[0..2].reinforcements` from `teams[1][0]` and `teams[2][0]`.
    /// - Updates command post ownership (`p.owner`) as posts are captured or neutralized.
    pub fn sync_from_hud(
        &mut self,
        teams: &[[f64; 4]; 8],
        post_meta: &[HudPostMeta],
        own_summary: &HudOwnSummary,
        own_alive: bool,
        own_team: u8,
    ) {
        self.spawn_eligibility = *own_summary;
        // The spawn port follows the server-selected side across death; the
        // default team must not turn an opposing human into a teammate.
        if (1..=2).contains(&own_team) {
            self.human.team = own_team;
        }
        self.human.phase = if own_alive {
            "alive".to_string()
        } else if own_summary.valid {
            if own_summary.ended {
                "ended".to_string()
            } else {
                match own_summary.phase {
                    0 => "unspawned".to_string(),
                    1 => "alive".to_string(),
                    2 => "dying".to_string(),
                    _ => "awaiting".to_string(),
                }
            }
        } else {
            "awaiting".to_string()
        };
        if teams[1][0] > 0.0 || teams[2][0] > 0.0 {
            self.teams[0].reinforcements = teams[1][0].round() as i32;
            self.teams[1].reinforcements = teams[2][0].round() as i32;
        }
        for (i, pm) in post_meta.iter().enumerate() {
            if let Some(p) = self.posts.get_mut(i) {
                p.owner = pm.team;
                p.position = pm.position;
                p.eligible = pm.active;
                if !p.display_name.eq_ignore_ascii_case(&pm.display_name) {
                    p.display_name = pm.display_name.to_ascii_uppercase();
                }
            }
        }
    }
}

// Implementation of `bfe_battle_ui::spawn::SpawnPort` for `LiveSpawnPort`.
// Bridges the live battle authority (`WorldThread` or `OnlineClient`) to
// `SpawnScreenController` without coupling `bfe-battle-ui` to network or simulation types.
impl SpawnPort for LiveSpawnPort {
    /// Returns the human player's current spawn state.
    fn human_state(&self) -> HumanSpawnFacts {
        // The screen of a change at a post switches no teams (the game hides its team buttons there).
        let mut human = self.human.clone();
        human.can_switch_teams &= !self.changing_unit;
        human
    }

    /// Returns faction metadata and reinforcement ticket count for `team` (`1` or `2`).
    fn team_facts(&self, team: u8) -> Option<SpawnTeamFacts> {
        match team {
            1 => Some(self.teams[0].clone()),
            2 => Some(self.teams[1].clone()),
            _ => None,
        }
    }

    /// Returns the selectable unit classes for `team` (`1` or `2`).
    fn roster(&self, team: u8) -> Vec<SpawnClassEntry> {
        match team {
            1 => self.rosters[0].clone(),
            2 => self.rosters[1].clone(),
            _ => Vec::new(),
        }
    }

    /// The authority's eligible post list includes moving command vehicles.
    /// A different team uses ownership until its own eligibility arrives.
    fn posts(&self, team: u8) -> Vec<SpawnPostEntry> {
        self.posts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut e = p.clone();
                e.eligible = self.post_open(team, i);
                if let Some(vehicles)=self.post_vehicles.get(&p.name) {e.vehicles.clone_from(&vehicles[usize::from(team==2)]);}
                e
            })
            .collect()
    }

    /// Queues a [`PendingSpawnChoice`] for the selected team, class, and command post.
    ///
    /// Resolves `choice.team` (`1` or `2`), looks up the zero-based `class_idx` and
    /// network `class_reg_id` in `self.rosters`, looks up `post_idx` and `post_reg_id`
    /// in `self.posts`, and stores the resulting [`PendingSpawnChoice`] in `self.pending_spawn`.
    fn request(&mut self, choice: &SpawnRequest) {
        let team = choice.team.clamp(1, 2);
        let t_idx = (team - 1) as usize;
        let class_idx = self.rosters[t_idx]
            .iter()
            .position(|c| c.class_name == choice.class_name)
            .unwrap_or(0);
        let class_reg_id = self.class_registry_ids[t_idx]
            .get(class_idx)
            .copied()
            .unwrap_or(1) as u16;
        // A request that names no post, or one the list lacks (a battle whose
        // mission hides its posts, as Capture the Flag does, opens the screen
        // with none selected), deploys at a post the authority lists as
        // eligible for the team, else one the team holds, as a local battle's
        // authority picks one; never at the list's first post, which may be the
        // enemy's and is refused.
        let listed = self.spawn_eligibility.listed_posts(team);
        let post_idx = self
            .posts
            .iter()
            .position(|p| p.name == choice.post)
            .or_else(|| self.post_ids.iter().position(|&id| listed.is_some_and(|ids| ids.contains(&(id as u16)))))
            .or_else(|| (0..self.posts.len()).find(|&i| self.posts[i].owner == team))
            .unwrap_or(0);
        let post_reg_id = self.post_ids.get(post_idx).copied().unwrap_or(1) as u16;

        self.human.team = team;
        self.human.class_name = Some(choice.class_name.clone());
        self.human.class_index = class_idx;
        self.human.post = Some(choice.post.clone());
        self.pending_spawn = Some(PendingSpawnChoice {
            team,
            class_idx,
            post_position: self.posts.get(post_idx).map_or([0.; 3], |p| p.position),
            class_reg_id,
            post_reg_id,
            class_name: choice.class_name.clone(),
            post_name: choice.post.clone(),
        });
    }

    /// Queues a suicide / respawn request.
    fn suicide(&mut self) {
        self.pending_suicide = true;
    }

    /// Cancels spawn selection without action.
    fn cancel(&mut self) {}

    /// Returns custom camera shots if any (handled natively by `MapCamera`).
    fn camera_shots(&self) -> Vec<CameraShot> {
        Vec::new()
    }

    /// Sets the active spawn screen camera preview shot.
    fn set_view_shot(&mut self, _shot: Option<CameraShot>) {}

    fn roster_len(&self, team: u8) -> usize {
        match team {
            1 => self.rosters[0].len(),
            2 => self.rosters[1].len(),
            _ => 0,
        }
    }

    /// A class of a 2005 mission's roster closes at its limit; every 2004 class stays open.
    fn class_open(&self, team: u8, index: usize) -> bool {
        match team {
            1 | 2 => self.rosters[usize::from(team == 2)].get(index).is_none_or(|c| c.eligible),
            _ => true,
        }
    }

    fn class_inspectable(&self, team: u8, index: usize) -> bool {
        self.class_open(team, index) || self.mission.specialist(team, index).is_some()
    }

    fn deploy_wait(&self) -> Option<f64> {
        self.mission.deploy_wait
    }

    fn post_required(&self) -> bool {
        !self.mission.places
    }

    fn change_refused(&self) -> Option<&str> {
        self.change_refused.as_deref()
    }
}

/// Scoreboard port wrapping [`WorldScoreboardPort`] and tracking `DONE` / restart triggers.
///
/// Implements [`bfe_battle_ui::scoreboard::ScoreboardPort`] over [`WorldScoreboardPort`],
/// synchronizing live unit kill/death/capture rows from [`Hud::roster`] and recording
/// when the player activates `DONE` at the end of a match (`done_triggered`).
pub struct LiveScoreboardPort {
    /// Underlying `bfe-battle-ui` scoreboard data model.
    pub inner: WorldScoreboardPort,
    /// Set to `true` when the player activates `DONE` on the end-of-match scoreboard.
    pub done_triggered: bool,
    pub next_ready: bool,
    /// What the results of an online battle say of the next one.
    next_foot: super::next_battle::Foot,
}

impl LiveScoreboardPort {
    /// Creates a new [`LiveScoreboardPort`] for the given network mode and era (`"cw"` or `"gcw"`).
    ///
    /// Initializes the two faction [`TeamHeader`] entries (`REBEL ALLIANCE` / `GALACTIC EMPIRE`
    /// for `"gcw"`, or `REPUBLIC` / `CIS` for `"cw"`) with 150 initial reinforcement tickets.
    pub fn new(network: bool, era: &str) -> Self {
        let mut inner = WorldScoreboardPort::new();
        inner.family = GameFamily::Swbf1;
        inner.network = network;
        inner.human_team = 1;
        let is_gcw = era.eq_ignore_ascii_case("gcw");
        inner.teams = if is_gcw {
            [
                Some(TeamHeader {
                    name: "REBEL ALLIANCE".to_string(),
                    reinforcements: 150,
                    side: Some("all".to_string()),
                    logo: Some("com_icon_alliance".to_string()),
                }),
                Some(TeamHeader {
                    name: "GALACTIC EMPIRE".to_string(),
                    reinforcements: 150,
                    side: Some("imp".to_string()),
                    logo: Some("com_icon_imperial".to_string()),
                }),
            ]
        } else {
            [
                Some(TeamHeader {
                    name: "REPUBLIC".to_string(),
                    reinforcements: 150,
                    side: Some("rep".to_string()),
                    logo: Some("com_icon_republic".to_string()),
                }),
                Some(TeamHeader {
                    name: "CIS".to_string(),
                    reinforcements: 150,
                    side: Some("cis".to_string()),
                    logo: Some("com_icon_cis".to_string()),
                }),
            ]
        };
        Self {
            inner,
            done_triggered: false,
            next_ready: !network,
            next_foot: Default::default(),
        }
    }

    /// Synchronizes team reinforcement counts, match-over flags, and per-character
    /// kill/death/capture rows from the replicated [`Hud`] and [`Receiver`].
    ///
    /// ## Scoreboard Row Construction
    /// - Updates `human_team`, `MatchStateFlags` (`over`, `game_over`, `finished`), and
    ///   team reinforcement counts (`hud.teams[1][0]`, `hud.teams[2][0]`).
    /// - Populates the table from the receiver's complete validated Character roster,
    ///   including kills, deaths, team kills, captures, RTT and transport kind.
    /// - Joins the local slot to its authoritative own team for offline publications.
    pub fn sync_from_state(&mut self, profile_name: &str, hud: &Hud, receiver: &Receiver) {
        self.inner.human_team = receiver.own.team.clamp(1, 2) as i32;
        self.inner.state = MatchStateFlags {
            over: hud.over,
            game_over: hud.game_over,
            finished: hud.finished,
        };
        if let Some(t1) = &mut self.inner.teams[0] {
            t1.reinforcements = hud.teams[1][0].round() as i32;
        }
        if let Some(t2) = &mut self.inner.teams[1] {
            t2.reinforcements = hud.teams[2][0].round() as i32;
        }

        self.sync_published_roster(receiver, hud.game_over, &hud.record_names, profile_name);
    }

    // The receiver retains the complete Character roster, including humans
    // admitted after the AI stock. Visible units and a truncated HUD copy
    // cannot identify a dead player or a Character beyond slot 63.
    fn sync_published_roster(&mut self, receiver: &Receiver, game_over: bool, names: &crate::online::hud::RecordNames, profile_name: &str) {
        self.inner.characters.clear();
        for (slot, c) in receiver.roster.rows() {
            let local = receiver.roster.local == Some(slot);
            // Local transport links are absent after admission. Its personal
            // correction still supplies the qualified Character's actual team.
            let team = if local && c.team == 0 {
                receiver.own.team
            } else {
                c.team
            };
            if team != 1 && team != 2 {
                continue;
            }
            let record = character_record(receiver.roster.record(slot, game_over), names);
            self.inner.characters.push(CharacterStatsEntry {
                slot,
                team: team as i32,
                name: if local {
                    profile_name.to_owned()
                } else {
                    c.name().into_owned()
                },
                kills: c.kills as i32,
                team_kills: c.team_kills as i32,
                deaths: c.deaths as i32,
                // shownStats.points is captures, not the weighted battle score.
                points: c.captures as i32,
                human: c.human || local,
                local,
                ping: if c.human { c.ping.map(i32::from) } else { None },
                link_kind: if local && c.link == 0 {
                    "local".into()
                } else {
                    crate::online::roster::LINKS[c.link].into()
                },
                record,
                tally: Default::default(),
            });
        }
    }
}

/// applyRecord: a Character's shared record as the
/// end-of-match screens read it, its favourites named from the content.
/// Without one (no tally above zero yet) the record is empty.
fn character_record(packed: Option<&crate::online::roster::Records>, names: &crate::online::hud::RecordNames) -> CharacterRecord {
    let mut record = CharacterRecord::default();
    for (out, packed) in record.slots.iter_mut().zip(packed.into_iter().flatten()) {
        let Some(p) = packed else { continue };
        let t = p.tallies;
        (out.team_kills, out.vehicles_destroyed, out.spree, out.survivalist, out.life_kills_best) =
            (t[0] as i32, t[1] as i32, t[2] as i32, t[3] as i32, t[4] as i32);
        (out.headshots, out.deaths, out.escapes, out.life_best, out.camp_best) = (t[5] as i32, t[6] as i32, t[7] as i32, t[8], t[9]);
        out.victims = p.victims.iter().map(|&(victim, n)| (usize::from(victim), i32::from(n))).collect();
        for (which, table) in [&mut out.classes, &mut out.weapons, &mut out.vehicles].into_iter().enumerate() {
            table.clear();
            let Some((id, time)) = p.favourites[which] else { continue };
            if let Some((key, label)) = names.favourite(which, id) {
                table.push(bfe_battle_ui::scoreboard::TimedEntry { key: key.into(), label: label.map(str::to_string), time });
            }
        }
    }
    record
}

// Implementation of `bfe_battle_ui::scoreboard::ScoreboardPort` for `LiveScoreboardPort`.
// Delegates table/details/awards queries to `self.inner` (`WorldScoreboardPort`)
// and captures the post-match `DONE` button action in `self.done_triggered`.
impl ScoreboardPort for LiveScoreboardPort {
    /// Returns the game family (`GameFamily::Swbf1`).
    fn family(&self) -> GameFamily {
        self.inner.family()
    }
    /// Returns `true` when connected to a multiplayer server.
    fn network(&self) -> bool {
        self.inner.network()
    }
    /// Returns the online player list rows for the pause menu player list dialog.
    fn players(&self) -> Option<Vec<PlayerListRow>> {
        self.inner.players()
    }
    /// Returns the sorted team scoreboard rows.
    fn roster(&self) -> Vec<ScoreRow> {
        self.inner.roster()
    }
    /// Returns the two faction team headers.
    fn teams(&self) -> [Option<TeamHeader>; 2] {
        self.inner.teams()
    }
    /// Returns personal career/match stat rows for `slot`.
    fn personal(&self, slot: usize) -> Vec<PersonalStatRow> {
        self.inner.personal(slot)
    }
    /// Returns post-match medal/award rows.
    fn awards(&self) -> Vec<AwardRow> {
        self.inner.awards()
    }
    /// Returns the 2005 medals the character at `slot` earned.
    fn medals(&self, slot: usize) -> Vec<(&'static str, u8)> {
        self.inner.medals(slot)
    }
    /// Returns the local player's team number (`1` or `2`).
    fn human_team(&self) -> i32 {
        self.inner.human_team()
    }
    /// Returns match-over flags (`over`, `game_over`, `finished`).
    fn state(&self) -> MatchStateFlags {
        self.inner.state()
    }
    /// Returns `true` so the end-of-match `DONE` button advances or exits the mission.
    fn can_restart(&self) -> bool {
        self.next().map_or(self.next_ready, |next| next.press)
    }
    fn next(&self) -> Option<&bfe_battle_ui::scoreboard::NextFoot> {
        self.next_foot.foot.as_ref()
    }
    /// Marks `done_triggered = true` when the player activates `DONE` at match end.
    fn restart(&mut self) -> bool {
        self.done_triggered = true;
        true
    }
}

/// Underlying battle simulation/network authority.
#[allow(clippy::large_enum_variant)]
///
/// Encapsulates the two supported battle backends:
/// - [`BattleAuthority::InstantAction`]: Local 60 Hz mission simulation admitted
///   exclusively through `Context::world_admit` on [`WorldThread`].
/// - [`BattleAuthority::Online`]: Remote or locally hosted `bfeserver` session
///   connected via [`OnlineClient`].
pub enum BattleAuthority {
    /// Local Instant Action battle admitted via `Context::world_admit` and stepped at 60 Hz on [`WorldThread`].
    InstantAction {
        /// Original launch request and mission playlist.
        request: BattleRequest,
        /// Index of the active mission within `request.playlist`.
        playlist_index: usize,
        /// The game the battle belongs to.
        family: GameFamily,
        /// Mission map identifier (e.g. `"nab2"`, `"tat1"`, `"bes1"`).
        map_id: String,
        /// Era code (`"cw"` or `"gcw"`).
        era: String,
        /// The battle's mode (`"conquest"` for every 2004 battle).
        mode: String,
        /// Dedicated 60 Hz background world simulation thread.
        world: WorldThread,
        /// Local snapshot/event publication receiver.
        receiver: Box<Receiver>,
        /// Client input command builder and history ring.
        sender: Box<Sender>,
        /// Client-side prediction replay state.
        replay: Box<Replay>,
        /// Interpolated 3D camera controller.
        camera: Box<MapCamera>,
        /// Monotonic elapsed simulation time in milliseconds.
        now_ms: f64,
        /// The AI the battle fields ([`ai_words`]): Instant Action's Global page may choose
        /// another than the Options screen's, so a bug report names this one.
        ai: String,
    },
    /// Online multiplayer battle connected to a remote or LAN `bfeserver`.
    Online {
        /// Multiplayer server launch descriptor.
        launch: MultiplayerLaunch,
        /// Public display name from admission. The launch ID can be a private address.
        server_name: Option<String>,
        /// The identity the server proved when it was joined.
        server_id: String,
        /// The match loaded for this connection, even as the next map starts.
        hosted_match: String,
        /// The game the battle belongs to, as the server's reply named it.
        family: GameFamily,
        /// Mission map identifier reported by `/info`.
        map_id: String,
        /// Era code (`"cw"` or `"gcw"`).
        era: String,
        /// The battle's mode, as the server's summary named it (conquest otherwise).
        mode: String,
        /// Live WebRTC / UDP online client session.
        client: Box<OnlineClient>,
    },
}

/// What the hero offer's keys do this step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeroKey {
    Nothing,
    /// Decline: the offer closes for the player.
    Decline,
    /// Accept while playing: the soldier is left (the pause menu's Respawn) for the deployment screen.
    LeaveSoldier,
    /// Accept on the deployment screen: the hero's row is picked.
    PickRow,
}

/// The game's hero offer keys: only while an offer to the player is open (not declined); Decline first when
/// both are pressed together.
pub(crate) fn hero_offer_key(open: bool, alive: bool, deploying: bool, accept: bool, decline: bool) -> HeroKey {
    match (open, decline, accept) {
        (false, ..) => HeroKey::Nothing,
        (true, true, _) => HeroKey::Decline,
        (true, false, true) if deploying => HeroKey::PickRow,
        (true, false, true) if alive => HeroKey::LeaveSoldier,
        _ => HeroKey::Nothing,
    }
}

/// A 2005 space craft's seat: the pilot flies it, every other seat works a turret, as the
/// battle screen shows it.
fn space_seat_context(mount: Option<usize>, seat: u8) -> Option<ControlContext> {
    mount.map(|_| if seat == 0 { ControlContext::Starfighter } else { ControlContext::Turret })
}

/// `BFE_INPUT_TRACE=1`: one line for each command that carries a press or a change of held keys, with what the window
/// reads the player to be (his control context, his seat, whether the receiver has him in flight controls): the key-to-command
/// log of a seated player.
fn trace_input(cmd: &ClientCommand, flight: &ClientFlightCommand, look: &ClientLook, context: Option<ControlContext>, receiver: &Receiver) {
    use std::cell::Cell;
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    thread_local! { static HELD: Cell<(u32, u32)> = const { Cell::new((0, 0)) }; }
    if !*ON.get_or_init(|| std::env::var_os("BFE_INPUT_TRACE").is_some()) { return; }
    let before = HELD.with(Cell::get);
    let now = (cmd.held, flight.held);
    HELD.with(|h| h.set(now));
    if cmd.actions == 0 && flight.actions == 0 && before == now { return; }
    eprintln!("INPUTTRACE tick {} actions {:#x} held {:#x} flightActions {:#x} flightHeld {:#x} look {:.0},{:.0} context {:?} mount {:?} mountKind {} flightControls {} inAircraft {}",
        cmd.tick, cmd.actions, cmd.held, flight.actions, flight.held, look.x, look.y, context, receiver.own.mount, receiver.own.mount_kind,
        receiver.uses_flight_controls(), receiver.in_aircraft());
}

fn swbf2_context(receiver: &Receiver, classes: &[HudClassMeta]) -> ControlContext {
    let own = &receiver.own;
    // An online Space seat or chair (the own body the server sends) first;
    // a local Space battle's chair and seats follow below.
    if receiver.in_space_chair() || receiver.in_space_gunner() {
        return ControlContext::Turret;
    }
    if receiver.in_space_pilot() {
        return ControlContext::Starfighter;
    }
    if own.mount.is_some() {
        if receiver.in_gunner_seat() {
            return ControlContext::Turret;
        }
        return if receiver.in_aircraft() { ControlContext::Starfighter } else { ControlContext::Vehicle };
    }
    if receiver.space.as_ref().and_then(|s| s.latest()?.chair).is_some() { return ControlContext::Turret; }
    if let Some(context) = receiver.space.as_ref().and_then(|s| s.latest()).and_then(|f| space_seat_context(f.mount, f.mount_seat)) {
        return context;
    }
    if own.flight.is_some() { return ControlContext::Starfighter; }
    if own.vehicle != 0. || own.walker { return ControlContext::Vehicle; }
    if classes.iter().any(|class| class.registry_id == own.class && class.jedi_controls) {
        return ControlContext::Jedi;
    }
    ControlContext::Infantry
}

impl BattleAuthority {
    /// The game the battle belongs to.
    pub fn family(&self) -> GameFamily {
        match self {
            Self::InstantAction { family, .. } | Self::Online { family, .. } => *family,
        }
    }

    /// The battle's mode.
    pub fn mode(&self) -> &str {
        match self {
            Self::InstantAction { mode, .. } | Self::Online { mode, .. } => mode,
        }
    }

    /// The receiver the battle's screens read, whichever authority runs it:
    /// the local thread's publication receiver or the network client's.
    pub fn receiver(&self) -> &Receiver {
        match self {
            Self::InstantAction { receiver, .. } => &**receiver,
            Self::Online { client, .. } => &client.receiver,
        }
    }
}

/// Unified controller for an active Instant Action or Online battle.
///
/// Owns the active [`BattleAuthority`] (`InstantAction` or `Online`), the 3D [`Scene`],
/// all four `bfe-battle-ui` controllers (`SpawnScreenController`, `ScoreboardController`,
/// `PauseMenu`, `ChatController`), and per-frame steady allocation counters.
pub struct BattleController {
    /// Active simulation or network authority (`InstantAction` or `Online`).
    pub authority: BattleAuthority,
    /// Native 3D scene, terrain/sky/unit passes, and HUD bridge.
    pub scene: Box<Scene>,
    /// Keyboard and mouse 3D gameplay input accumulator.
    pub input: BattleInput,
    /// Monotonic 60 Hz client input tick counter.
    pub input_tick: u32,
    /// The 2005 turret's Mouse Turn Assist: what a fast sweep left turning (`turretTurnAssist`).
    turn_assist: crate::input::TurnAssist,
    /// The flying pilot's mouse cursor (`flightMouseStyle` modern).
    mouse_aim: crate::input::mouse_aim::MouseAim,
    /// The hero offer was accepted while playing: the deployment screen picks the hero's row when it opens.
    hero_pick_pending: Option<String>,
    /// The spawn screens around the player (change_screen): the change of unit at a post, the death screen after
    /// the dying hold (whether he was alive last frame, and a death screen still due).
    screens: change_screen::Screens,
    /// The spawn page put away while its player waits for a server battle's spawn wave (only the count shows).
    spawn_wait: SpawnWait,
    /// The last pick sent to a server: sent again when the player takes it back to choose and leaves the page
    /// without choosing (a hero no longer his gives way to his last ordinary class).
    held_pick: Option<PendingSpawnChoice>,
    /// The SPAWN that waits for the battle's answer: said on the page and sent again when none comes.
    spawn_answer: spawn_answer::SpawnAnswer,
    /// Fractional frame time accumulator for 60 Hz input stepping.
    pub input_accumulator: f64,
    /// A paused or hidden local world has been sent the command that lets go of the keys.
    keys_released: bool,
    /// The fraction of a tick a stopped local world is drawn at.
    stopped_alpha: Option<f64>,
    /// The look stick's turn on foot in a local 2005 battle, between two ticks.
    stick_turn: crate::input::controller::StickTurn,
    /// Commands sent to the local world, and when the input line was last logged.
    commands_sent: u64,
    input_logged_s: f64,
    /// Live data port feeding the spawn screen.
    pub spawn_port: LiveSpawnPort,
    /// `bfe-battle-ui` spawn screen state machine and renderer.
    pub spawn_ctrl: SpawnScreenController,
    mission_screen: Option<Box<screens::Live>>,
    /// Live data port feeding the scoreboard.
    pub scoreboard_port: LiveScoreboardPort,
    /// `bfe-battle-ui` scoreboard state machine and renderer (`Table`, `Details`, `Awards`).
    pub scoreboard_ctrl: ScoreboardController,
    /// `bfe-battle-ui` in-battle Escape pause menu (`Resume`, `Respawn`, `Restart`, `Quit`, etc.).
    pub pause_menu: PauseMenu,
    camera_keys: free_camera::Keys,
    pub(super) console: fake_console::Session,
    /// True while an option page (opened from the pause menu's OPTIONS) is drawn over the paused battle.
    pub(super) options_open: bool,
    /// The VIEWPOINT the open option page last showed: only a change of that row moves the camera.
    pub(super) options_viewpoint: bool,
    /// The pause menu's bug report sheet: the player's message and its send.
    pub(super) bug: super::bug_report::BugSheet,
    pub(super) manage: super::host_manage::ManageView,
    /// The bug report sheet was up on the last frame.
    bug_sheet_up: bool,
    pub(super) pause_page: super::page_pause::PagePause,
    pub(super) page_battle: super::page_battle::PageBattle,
    /// `bfe-battle-ui` in-battle text chat controller (`All` / `Team`).
    pub chat: ChatController,
    /// This frame's 2005 HUD lists the chat and shows its entry line itself, so the
    /// shared chat box stays away.
    pub(super) hud_lists_chat: bool,
    /// How black this frame's 2005 end display fade is: the shared chat box darkens with it.
    pub(super) hud_end_darkness: f32,
    /// Where this Instant Action battle's medals stand in the profile's career.
    career: super::settings::CareerRecord,
    /// The map's boundary and the LEAVING BATTLEFIELD warning's state.
    leaving: super::leaving::LeavingFeed,
    /// The hold on the composed root the battle is played from (none for the library): kept for
    /// the battle's life, so no trim or prune takes it while the battle reads it.
    root_hold: Option<bfe_content::mods::OverlayHold>,
    /// The next online battle has been said in the log (the fade holds it for a moment and asks again
    /// every frame meanwhile).
    rotation_told: bool,
    frame_seconds: f64,
    /// Scratch quad batch used when compositing overlays onto `scene.bridge.hud_model.batch`.
    pub overlay_batch: Batch,
    /// Current viewport dimensions `[width, height]` in physical pixels.
    pub size: [i32; 2],
    /// Compositor logical extent for Page spawn, scoreboard and pause panels.
    pub page_size: [i32; 2],
    /// Logical 1024-wide interface height (`interface_height(w, h)`).
    pub height: f64,
    /// Viewport aspect ratio (`width / height`).
    pub aspect: f64,
    /// Last observed mouse cursor position `[x_px, y_px]` in physical window pixels.
    pub cursor_px: [f64; 2],
    /// Total frames rendered in the current battle.
    pub frames: u64,
    /// Count of steady gameplay frames rendered with all 2D overlays closed.
    pub steady_frames: u64,
    /// Frames included in the allocation sample, excluding warmup and overlays.
    pub steady_frames_measured: u64,
    /// Total elapsed seconds in the current battle.
    pub elapsed_s: f64,
    /// When the last `prediction:` line was written (battle seconds).
    prediction_logged: f64,
    /// Escape on an online battle's end table: leave for the Multiplayer screen.
    pub(super) leave_requested: bool,
    watch_available: bool,
    switch_role: bool,
    seek_receiver: Option<Box<Receiver>>,
    pub(super) playback: Option<super::replays::Playback>,
    /// This window shows the battle as over (the bench's `end=`).
    forced_end: bool,
    /// The deathCamera setting as last read (`"classic"` or `"enhanced"`).
    death_classic: bool,
    /// The footCamera setting as last read, likewise.
    foot_classic: bool,
    /// The field of view settings as last read: the player's lens and whether
    /// a first-person weapon follows the on-foot angle.
    lens: bfe_presentation::cameras::lens::Lens,
    weapon_scales: bool,
    /// Confirmed transitions into a living controlled body.
    pub player_spawns: u64,
    /// Whether the local player has spawned at least once in this battle.
    pub first_life_spawned: bool,
    /// A 2005 launcher has been fed from its mission's observation. An online
    /// battle has none while it is built: its launcher starts on the first
    /// frame that has one.
    launcher_started: bool,
    /// Whether a 2D overlay was open on the previous frame (triggers full HUD quad buffer upload).
    pub overlay_was_active: bool,
    /// Last synced `settings.interface.revision` for zero-allocation binding/flight updates.
    pub settings_revision: u64,
    /// The take-off button's name while the game pad is in use; none on keyboard and mouse.
    pad_takeoff: Option<&'static str>,
    /// Whether the window's own state (no interface over the battle) lets this frame draw straight into the window.
    pub direct_allowed: bool,
    utilities: bfe_interface::hotkeys::utility::Keys,
    screenshots: screenshot::Screenshots,
    /// True when `Shift` or `Ctrl` is held (`overlayChord` guard for `Backquote`).
    pub modifiers_shift_or_ctrl: bool,
    /// True when `Ctrl`, `Alt`, or `Meta` is held (chat open guard).
    pub modifiers_chat: bool,
}

/// Generates a fresh non-zero 32-bit battle seed at the app boundary for an
/// ordinary Instant Action launch or playlist handoff, distinct from `previous`
/// when given.
pub(super) fn fresh_instant_action_seed(previous: Option<u32>) -> u32 {
    use std::{
        collections::hash_map::RandomState,
        hash::{BuildHasher, Hasher},
        sync::atomic::{AtomicU32, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    static COUNTER: AtomicU32 = AtomicU32::new(1);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    if let Ok(since) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u32(since.subsec_nanos());
        hasher.write(&since.as_secs().to_le_bytes());
    }
    let bytes = hasher.finish().to_le_bytes();
    let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let high = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let mixed = low ^ high;
    let candidate = if mixed == 0 { 1 } else { mixed };
    if previous == Some(candidate) {
        let next = candidate.wrapping_add(0x9e37_79b9);
        if next == 0 { 1 } else { next }
    } else {
        candidate
    }
}

/// Assigns a fresh app-boundary battle seed to an ordinary Instant Action
/// launch unless the request already carries an explicit seed.
pub(super) fn seed_instant_action_launch(mut request: BattleRequest) -> BattleRequest {
    if request.seed.is_none() {
        request.seed = Some(fresh_instant_action_seed(None));
    }
    request
}

/// Resolves the battle seed for Instant Action admission:
/// an explicit `BFE_BENCH` `seed=` override always wins, followed by the
/// request's app-boundary seed, falling back to `playlist_index + 1` for
/// deterministic bench/script/fixture requests.
fn instant_action_seed(
    bench_seed: Option<u32>,
    request_seed: Option<u32>,
    playlist_index: usize,
) -> u32 {
    bench_seed.or(request_seed).unwrap_or(playlist_index as u32 + 1)
}

/// Advances an Instant Action request to the next playlist round, preserving
/// its seeding mode: an ordinary seeded session rolls a fresh seed for the
/// next battle (including across playlist wraps), while an unseeded
/// deterministic/bench/script request stays unseeded.
fn advance_instant_action_request(
    current: &BattleRequest,
    rand: impl FnMut() -> f64,
    mut next_seed: impl FnMut() -> u32,
) -> BattleRequest {
    let mut next = current.next(rand);
    if current.seed.is_some() {
        next.seed = Some(next_seed());
    }
    next
}

fn take_local_stick<'a>(
    stick: &mut crate::input::controller::StickTurn, receiver: &Receiver, before_poll: [f64; 3],
    looks: impl Iterator<Item = (&'a mut ClientLook, Option<[f64; 2]>)>, alpha: f64,
) {
    // One poll can skip straight from a living soldier to his replacement.
    let on_foot = crate::online::input::local_on_foot(receiver);
    if !on_foot || before_poll != [receiver.epoch, receiver.own.id, receiver.own.generation] {
        *stick = Default::default();
    }
    if on_foot {
        stick.take(looks, alpha);
    }
}

/// The local player's own view for one frame, from the looks the commands have taken and the loose rest.
fn present_local_view(receiver: &Receiver, sender: &mut Sender, replay: &mut Replay, dt: f64) {
    sender.preview(receiver);
    sender.ease_walker_turn(receiver, dt);
    if receiver.infantry_view.is_some() {
        replay.present_local(receiver, sender, dt);
        sender.note_replayed_zoom(replay.predicted_zoom());
    } else {
        replay.frame(receiver, sender);
        sender.note_replayed_state(replay.body.as_ref().and_then(|_| replay.swbf2_state()));
        sender.note_replayed_melee(replay.body.as_ref().and_then(|_| replay.swbf2_melee()).map(|m| m.turn_factor));
        sender.note_replayed_zoom(replay.predicted_zoom());
        replay.present(sender.history.loose.alpha, dt, &sender.history.loose, &receiver.own);
    }
}

/// The input clock runs on while a local world is stopped, but no command moves the predicted player
/// past his last tick. Hold the drawn fraction, and carry on from it, so he does not sway between two ticks.
fn drawn_alpha(held: &mut Option<f64>, stopped: bool, alpha: f64, accumulator: &mut f64) -> f64 {
    if stopped {
        return *held.get_or_insert(alpha);
    }
    held.take().map_or(alpha, |alpha| {
        *accumulator = alpha * STEP;
        alpha
    })
}

impl BattleController {
    fn is_friend(&self, slot: usize, name: &str) -> bool {
        self.pause_menu.is_friend(slot, name)
    }

    pub(super) fn deployment_icons(&self, class: &str) -> &[slint::Image] {
        self.mission_screen.as_ref().and_then(|screen| screen.weapon_icons.get(class))
            .map(Vec::as_slice).unwrap_or_default()
    }

    /// Admits and starts an Instant Action battle for `request.playlist[playlist_index]`
    /// through the authority for its selected game family.
    ///
    /// Resolves the selected mission and its canonical startup faction, then
    /// admits a paused local World. The loading worker owns this cold call;
    /// open_instant_action later creates display resources on the GL thread.
    /// The worker receives the AI policy snapshot before admitting tick zero.
    pub fn prepare_instant_action(
        played: bfe_content::mods::HeldRoot,
        request: BattleRequest,
        playlist_index: usize,
        bots: &BotSettings,
        player: IaPlayer<'_>,
        textures: crate::scene::TextureOptions,
        scene_ready: impl FnOnce(Result<crate::scene::Prepared, String>) + Send,
    ) -> Result<InstantAdmission, String> {
        // Resolve the target map ID and era from `request.playlist[playlist_index]` or `request`
        // (`BattleRequest::battle_at`, which the loading screen reads too). A game this build
        // cannot play is refused before any content is read.
        let default_era = request.era.clone().unwrap_or_else(|| "cw".to_string());
        // The AI chosen on Instant Action's Global page, else the Options screen's.
        let chosen_bots = battle_bots(bots, request.ai.as_ref());
        let bots = &chosen_bots;
        let ai = ai_words(bots);
        let planned = request.battle_at(playlist_index);
        super::instant::check(planned).map_err(|e| e.to_string())?;
        let (family, mode) = (planned.family, planned.mode.to_string());
        let (map_id, era) = (
            planned.map.to_string(),
            planned.era.map(str::to_string).unwrap_or(default_era),
        );

        // launchUrl carries map/era, not a faction pick. Use the canonical
        // spawnPolicy over the selected mission, including team1's fallback
        // when DEFAULT_UNIT is absent (Hoth's first team is Imperial).
        use bfe_content::files::{DirFiles, Files};
        if map_id.is_empty()
            || !map_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err("invalid map name".into());
        }
        let content_dir = played.root.as_path();
        let seed = instant_action_seed(super::bench::seed(), request.seed, playlist_index);
        if family == GameFamily::Swbf2 {
            use bfe_content_native::setup::{Ai, BattleOptions};
            use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
            let space = mode == "ass";
            let side = swbf2_mission_side(
                &era,
                std::env::var("BFE_DEV_SWBF2_TEAM").ok().as_deref(),
            )?;
            let selection = MissionSelection { family, map: map_id.clone(), era: era.clone(), mode: mode.clone(), seed };
            // The Hero page: heroes on or off, and the award's unlock, choice and return.
            let no_values = bfe_shell::screens::match_pages::Values::new();
            let mut hero = bfe_shell::screens::match_pages::hero_rule(request.ai.as_ref().map_or(&no_values, |ai| &ai.rules));
            // A bench battle may unlock the hero by time (`heroAtTime=S` in BFE_BENCH).
            if let Some(seconds) = super::bench::hero_seconds() {
                (hero.on, hero.by_points, hero.seconds) = (true, false, seconds);
            }
            let launch = BattleOptions { family, map: map_id.clone(), mode: mode.clone(), seed,
                side: side.into(), unit: std::env::var("BFE_DEV_SWBF2_UNIT").ok(), heroes: hero.on,
                ai: if bots.mode == "enhanced" { Ai::Enhanced } else { Ai::Classic } };
            launch.check()?;
            let population = bfe_sim::world::admit::Bots { friendly_fire: bots.friendly_fire,
                ..bfe_sim::world::admit::Bots::read(&bots.mode, &bots.difficulty, &bots.size) };
            let options = LocalOptions::world_from(launch, Some(player.name), population)?;
            let assault_target = std::env::var("BFE_DEV_SWBF2_ASSAULT_TARGET").ok()
                .map(|value| value.parse().map_err(|_| "invalid mission score limit"))
                .transpose()?;
            // The mode page's values the player changed in Instant Action.
            let rules = request.ai.as_ref()
                .map(|ai| bfe_shell::screens::ia_setup::mode_rules(&ai.rules, &mode))
                .unwrap_or_default();
            let chosen = match (space, std::env::var_os("BFE_DEV_SWBF2_ASSAULT_BOTS")) {
                (true, Some(value)) => Some(value.to_str().and_then(|v| v.parse().ok())
                    .ok_or("invalid Space Assault bot count")?),
                _ => match super::bench::mission_ai_units_per_team()? {
                    Some(units) => Some(units),
                    None => rules.units_per_team.or(request.ai.as_ref().and_then(|ai| ai.units_per_team)),
                },
            };
            let bots_per_team = swbf2_ai_units_per_team(&population, chosen);
            let preferences = MissionPreferences {
                assault_target,
                bots_per_team,
                // Both battles open the spawn launcher; a developer start may deploy at once.
                direct_spawn: std::env::var("BFE_DEV_SWBF2_DIRECT_SPAWN").as_deref() == Ok("1"),
                time_limit_minutes: rules.time_limit_minutes,
                score_limit: rules.score_limit,
                reinforcement_percent: super::bench::reinforcement_percent().or(rules.reinforcement_percent),
                heroes: Some(hero_settings(&hero)),
                // The profile's career decides when a medal gives its bonus (Instant Action only).
                career: player.career,
                ..Default::default()
            };
            // The mission script composes the battle's description in a fraction
            // of a second; building its world takes seconds. The scene's content
            // is read from that description on a thread of its own as soon as the
            // admission announces it, and handed to the window at once: the
            // display resources are made while the world is still being built,
            // as a 2004 battle's are.
            let setup = super::replays::LocalSetup { options: options.clone(), mission: Some((selection.clone(), preferences)),
                request: request.clone(), index: playlist_index as u32, era: era.clone(), craft_rigs: None };
            let (announce, announced) = std::sync::mpsc::channel::<(String, String)>();
            let map_name = map_id.as_str();
            let started = std::time::Instant::now();
            let (admission, read) = std::thread::scope(|scope| {
                let reader = std::thread::Builder::new()
                    .name("bfe-battle-scene".into())
                    .stack_size(8 << 20)
                    .spawn_scoped(scope, move || {
                        let (query, mission) = announced.recv().ok()?;
                        scene_ready(Scene::prepare_scripted(content_dir, map_name, &query, &mission, textures, true, player.audio_language));
                        let scene_at = started.elapsed();
                        // Once the window has the scene, this reader is free to
                        // fingerprint the same query while the world finishes.
                        let fingerprint = bfe_content_native::fingerprint::hash_for_family(
                            &DirFiles::from_resolved_root(content_dir, family), family, &query,
                        );
                        eprintln!("battle loading: scene sent at {:.0} ms, fingerprint at {:.0} ms",
                            scene_at.as_secs_f64() * 1000., started.elapsed().as_secs_f64() * 1000.);
                        Some((query, mission, fingerprint))
                    });
                let admission = WorldThread::admit_scripted(content_dir, options, selection, preferences, move |query: &str, mission: &str| {
                    eprintln!("battle loading: mission at {:.0} ms", started.elapsed().as_secs_f64() * 1000.);
                    let _ = announce.send((query.to_string(), mission.to_string()));
                });
                eprintln!("battle loading: world at {:.0} ms", started.elapsed().as_secs_f64() * 1000.);
                let read = reader.ok().and_then(|reader| reader.join().ok().flatten());
                (admission, read)
            });
            let (world, mut admitted) = admission?;
            let mission = admitted.mission_json.take().ok_or("missing admitted mission")?;
            let fingerprint = match read {
                Some((query, read, fingerprint)) if query == admitted.query && read == mission => fingerprint?,
                Some((query, ..)) => return Err(format!("world admitted {} but the scene was read for {query}", admitted.query)),
                None => return Err("the admission announced no mission to read the scene for".into()),
            };
            eprintln!("Instant Action {family:?}/{map_id}:{era}:{mode} {fingerprint}; world {}", admitted.query);
            return Ok(InstantAdmission { setup:Some(setup), playback: None, request, playlist_index, family, map_id, era, mode, world, admitted, ai, played: Some(played) });
        }
        let files = DirFiles::new(content_dir, bfe_family::GameFamily::Swbf1);
        let bytes = files
            .read_played(&format!("maps/{map_id}/map.json"))
            .ok_or("missing map mission metadata")?;
        let source = bfe_content::json::parse_bytes(&bytes).map_err(|e| format!("maps/{map_id}/map.json: {e}"))?;
        let policy = initial_policy(&source, &era);
        let (side, unit) = (policy.side, policy.class_name);
        let population = swbf1_instant_action_bots(
            bots,
            request.ai.as_ref(),
            &mode,
            super::bench::reinforcement_percent(),
        );

        // The world thread admits the battle while this worker reads the
        // scene's content for the same mission query (the query the admission
        // reports back, checked below) and hands it to the window at once.
        use bfe_content_native::setup::BattleOptions;
        let mut arguments = vec![
            "--map".to_string(), map_id.clone(), "--side".to_string(), side,
            "--unit".to_string(), unit, "--seed".to_string(),
            seed.to_string(),
            "--ai".to_string(), if bots.mode == "enhanced" { "enhanced" } else { "classic" }.to_string(),
        ];
        if bots.heroes { arguments.push("--heroes".to_string()); }
        let battle = BattleOptions {
            family, mode: mode.clone(), ..BattleOptions::from_args(&arguments)?
        };
        let options = LocalOptions::world_from(battle, Some(player.name), population)?;
        let bots_fielded = options.bots.fielded;
        let setup = super::replays::LocalSetup { options: options.clone(), mission: None,
            request: request.clone(), index: playlist_index as u32, era: era.clone(), craft_rigs: None };
        let spawn_screen = true;
        let mut query = options.query();
        query.push_str("&spawnscreen=1");
        let started = std::time::Instant::now();
        let (admission, world_time) = std::thread::scope(|scope| {
            let world = scope.spawn(|| {
                let admission = WorldThread::admit_selected(content_dir, options, spawn_screen, population.friendly_fire);
                (admission, started.elapsed())
            });
            let scene = Scene::prepare_selected(content_dir, family, &map_id, &query, textures, true, player.audio_language);
            scene_ready(scene);
            eprintln!(
                "battle loading: scene content prepared in {:.0} ms",
                started.elapsed().as_secs_f64() * 1000.
            );
            world.join().unwrap_or_else(|_| (Err("world admission stopped".into()), started.elapsed()))
        });
        eprintln!("battle loading: world admitted in {:.0} ms", world_time.as_secs_f64() * 1000.);
        let (world, admitted) = admission?;
        eprintln!("battle loading: world {} with bots {}", admitted.query, if bots_fielded { "on" } else { "off" });
        if admitted.query != query {
            return Err(format!("world admitted {} but the scene was read for {query}", admitted.query));
        }
        Ok(InstantAdmission {
            setup:Some(setup), playback: None,
            request,
            playlist_index,
            family,
            map_id,
            era,
            mode,
            world,
            admitted,
            ai,
            played: Some(played),
        })
    }

    /// Creates the scene's display resources, then waits for the world's
    /// admission (`world`), which may still be under way on its thread.
    pub async fn open_instant_action(
        content_dir: &Path,
        graphics: crate::scene::Prepared,
        world: impl std::future::Future<Output = Result<InstantAdmission, String>>,
        size: [i32; 2],
        settings: &AppSettingsStore,
        mut make_gl: impl FnMut() -> glow::Context,
    ) -> Result<Self, String> {
        let mut graphics = graphics;
        graphics.shadows(&settings.interface.get_string("shadows"));
        let (mut scene, camera) = Scene::open_prepared(graphics, size, &mut make_gl).await?;
        crate::loading_work::frame().await;
        // The world may still be on its way (a 2005 battle's is built while its
        // scene opens). The lamp lighting's program rebuild needs the scene
        // alone, so it is made now rather than after the world arrives; the
        // settings applied at the opening then find it done.
        eprintln!("battle loading: applying scene lighting");
        if let Err(err) = scene.set_lamp_lighting(settings.interface.get_bool("lampLighting")).await {
            eprintln!("battle settings: lamp lighting not applied: {err}");
        }
        eprintln!("battle loading: scene ready for local world");
        let InstantAdmission {
            setup: _, playback, played,
            request,
            playlist_index,
            family,
            map_id,
            era,
            mode,
            mut world,
            admitted,
            ai,
        } = world.await?;
        eprintln!("battle loading: connecting local world to scene");
        // Route the live battle sound mixer into `SharedAudioRouter`.
        let replicas = scene.online.as_mut().ok_or("missing online replicas")?;
        if world.stream.is_none() && replicas.wire_bounds != admitted.wire_bounds {
            return Err("world and scene loaded different position bounds".into());
        }
        replicas.hud.auto_build = false;
        replicas.hud.show_squad_orders(settings.interface.get_string("aiMode") != "off");

        // Initialize the local `Receiver`, client-side `Replay`, and `Sender`.
        let mut receiver = Box::new(if world.stream.is_some() {
            Receiver::with_bounds(replicas.descriptor.clone(),replicas.wire_bounds)
        } else {Receiver::with_bounds(admitted.registry,admitted.wire_bounds)});
        receiver.control_family = family;
        if world.stream.is_none() && family == GameFamily::Swbf2 {
            receiver.enable_local_infantry_view();
            if admitted.space_counts.any() {
                receiver.space = Some(crate::local::space::History::new(admitted.space_counts));
                if admitted.space_counts.fighters > 0 {
                    replicas.reserve_space_fleet(admitted.space_counts.fighters);
                }
            }
        }
        if admitted.space_counts.any() {
            receiver.space = Some(crate::local::space::History::new(admitted.space_counts));
            if admitted.space_counts.fighters > 0 {
                if let Some(fleet) = &mut replicas.space_fleet {
                    fleet.reserve(admitted.space_counts.fighters);
                }
                if let Some(effects) = &mut replicas.space_effects {
                    effects.reserve_fleet(admitted.space_counts.fighters);
                }
            }
        }
        receiver.registry = true;
        receiver.welcomed = true;
        receiver.own.id = admitted.player_id;
        receiver.deployed_local = true;

        let replay = Box::new(
            replicas
                .replay
                .take()
                .ok_or("native prediction resources already admitted")?,
        );
        if let Some(stream)=&world.stream {
            stream.configure(&mut receiver,&replay,replicas.wire_bounds)?;
            if let Some(space)=&replay.space { replicas.reserve_space_fleet(space.meta.counts.fighters); }
        }
        let mut sender = Box::new(Sender::for_battle(replicas));
        sender.auto_spawn = false;

        // Drain the initial tick-0 publication so `replicas.hud` has the mission's
        // authoritative command posts, unit classes, and reinforcement counts.
        eprintln!("battle loading: reading initial world state");
        scene.infantry.poll(&mut world, &mut receiver, 0.0)?;
        crate::loading_work::frame().await;
        eprintln!("local welcome received: welcomed={} packets={} corrections={} alive={}",
            receiver.welcomed, receiver.packets, receiver.corrections, receiver.own.alive);
        replicas
            .hud
            .frame(&mut scene.bridge, &receiver, &replay, 0.0);
        receiver.publications.clear();
        crate::loading_work::frame().await;

        let mut spawn_port = LiveSpawnPort::from_hud_meta(
            &replicas.hud.class_meta,
            &replicas.hud.post_meta,
            &replicas.hud.strings,
            &era,
        );
        spawn_port.sync_from_hud(
            &replicas.hud.teams,
            &replicas.hud.post_meta,
            &replicas.hud.own_summary,
            receiver.own.alive,
            receiver.own.team,
        );

        crate::loading_work::frame().await;
        let replay_camera = playback.as_ref().map(|_| camera.position);
        // The root the world and scene were read from, held for the battle's life.
        let played = played.unwrap_or_else(|| super::instant::battle_root(content_dir, bfe_shell::launch::PlannedBattle {
            family, map: &map_id, era: Some(&era), mode: &mode,
        }));
        let battle_root = played.root.clone();
        let leaving = super::leaving::LeavingFeed::load(&battle_root, &map_id);
        let mut battle = Self::finish_init(
            &battle_root,
            battle_root == super::instant::content_root(content_dir, family).as_ref(),
            BattleAuthority::InstantAction {
                request,
                playlist_index,
                family,
                map_id,
                era: era.clone(),
                mode,
                world,
                receiver,
                sender,
                replay,
                camera: Box::new(camera),
                now_ms: 0.0,
                ai,
            },
            scene,
            spawn_port,
            false,
            &era,
            size,
            settings,
        )
        .await?;
        if let Some(position) = replay_camera {
            battle.spawn_ctrl.close(&mut battle.spawn_port);
            battle.spawn_port.human.spectator = true;
            battle.scene.spectator = Some(crate::spectator::Spectator::new(position));
            battle.playback = playback;
        }
        battle.leaving = leaving;
        battle.root_hold = played.hold;
        Ok(battle)
    }

    /// Handover owns both clocks: loading audio remains alive through the
    /// final picture, and local gameplay cannot advance behind that picture.
    pub fn activate(&mut self, audio_router: &SharedAudioRouter) {
        audio_router.set_shell(None);
        if let Some(replicas) = &mut self.scene.online {
            audio_router.set_live(replicas.sound.output.take());
        }
        if let BattleAuthority::InstantAction { world, .. } = &self.authority {
            world.set_paused(false);
        }
    }

    /// Reads and verifies server metadata and content on the loading worker.
    /// GL resource construction and connection presentation happen in open_online.
    /// `cancelled`: set when the player leaves the loading screen (Escape or the controller's back);
    /// the join's waits on the server end at once with [`JOIN_CANCELLED`].
    pub fn prepare_online(
        content_dir: &Path,
        launch: MultiplayerLaunch,
        server_address: Option<String>,
        settings: &AppSettingsStore,
        textures:crate::scene::TextureOptions,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        mut on_map: impl FnMut(&crate::online::selection::Selection, Option<&Path>),
    ) -> Result<OnlineAdmission, String> {
        // A listing that names a game this build cannot play (or two games) is refused before
        // the server is contacted; the server's fresh reply is checked again below.
        if let Some(why) = &launch.refused {
            return Err(why.clone());
        }
        // Targets in order: the listing's endpoints (or the LAN/direct address),
        // then an explicit override, then a `HOST:PORT` server id or `BFE_SERVER_TARGET`.
        let mut targets = launch.direct_targets();
        // Explicit fallback addresses must not bypass a relay-only listing.
        let relay_only = launch.kind == bfe_shell::screens::MultiplayerKind::Online
            && bfe_online::relay_ping::always_relay();
        if targets.is_empty() && !relay_only {
            targets.extend(server_address.or_else(|| {
                if launch.server_id.contains(':') && launch.server_id != "host:local" {
                    Some(launch.server_id.clone())
                } else {
                    std::env::var("BFE_SERVER_TARGET").ok()
                }
            }));
        }
        let id_path = crate::online::info::default_identity()?;
        // What this build plays (both games); a battle whose game data the
        // player has not prepared is sat out.
        let gate = bfe_family::Gate::BUILT;
        // A server on the internet list whose listed port cannot be reached (its router does not
        // forward it) is joined as one without an address: its router is opened from inside.
        let other_way = launch.kind == bfe_shell::screens::MultiplayerKind::Online && launch.listed_identity().is_some();
        let direct = if targets.is_empty() {
            None
        } else {
            let joined = join_targets(
                &targets,
                other_way,
                &cancelled,
                |target| {
                    crate::online::info::prepare_for_role(
                        target,
                        content_dir,
                        &id_path,
                        &settings.player.profile_name,
                        launch.password.as_ref().map(bfe_shell::screens::password::Secret::reveal),
                        launch.listed_identity(),
                        launch.spectate,
                        gate,
                    )
                },
                |ready| ready.0.next.as_ref().map(|next| next.query.clone()),
                |next| {
                    if let Ok(next) = crate::online::selection::Selection::announced(next) {
                        on_map(&next, None);
                    }
                },
            );
            match joined {
                Err(error) if error == NOT_REACHED => {
                    eprintln!("online join: the listed address does not answer; asking the server through the online service");
                    None
                }
                joined => Some(joined?),
            }
        };
        // A listed server without a direct address: its listing and the master's
        // signalling (hole punching, then the relay) replace /info.
        let Some((target, (server_info, mut selection, endpoint))) = direct else {
            let Some(id) = launch.listed_identity().map(str::to_string) else {
                return Err("No server address specified for online join".to_string());
            };
            let (server_info, selection, endpoint) = crate::online::info::prepare_listed_for_role(
                &id,
                content_dir,
                &id_path,
                &settings.player.profile_name,
                launch.password.as_ref().map(bfe_shell::screens::password::Secret::reveal),
                launch.spectate,
                gate,
                cancelled.clone(),
                // Signalling checks the announced query before it reaches this callback.
                &mut |query| {
                    if let Ok(next) = crate::online::selection::Selection::announced(query) {
                        on_map(&next, None);
                    }
                },
            )?;
            on_map(&selection, None);
            let mut selection = selection;
            let played = crate::online::info::session_root_held(content_dir, &server_info, &selection);
            if played.root != content_dir {
                on_map(&selection, Some(&played.root));
            }
            let language = settings.audio_language(selection.family);
            let graphics = online_scene(&played.root, &server_info, &mut selection, textures, &language)?;
            return Ok(OnlineAdmission {
                launch,
                target: format!("{}{id}", crate::online::info::LISTED),
                server_info,
                selection,
                endpoint,
                graphics,
                gate,
                library: played.root == content_dir,
                played,
            });
        };
        on_map(&selection, None);

        // A battle on a server's mod map reads the player's copy of that mod.
        let played = crate::online::info::session_root_held(content_dir, &server_info, &selection);
        if played.root != content_dir {
            on_map(&selection, Some(&played.root));
        }
        let language = settings.audio_language(selection.family);
        let graphics = online_scene(&played.root, &server_info, &mut selection, textures, &language)?;
        Ok(OnlineAdmission {
            launch,
            target,
            server_info,
            selection,
            endpoint,
            graphics,
            gate,
            library: played.root == content_dir,
            played,
        })
    }
    /// The map-free session of an online join the server gave the sit-out
    /// role, with the launch it carries on to the next battle.
    /// The join this online battle came from (none in Instant Action).
    pub fn online_launch(&self) -> Option<&MultiplayerLaunch> {
        match &self.authority {
            BattleAuthority::Online { launch, .. } => Some(launch),
            _ => None,
        }
    }
    /// The server, the loaded match and the player on this connection.
    pub(super) fn online_identities(&self) -> Option<(&str, &str, &[u8])> {
        match &self.authority {
            BattleAuthority::Online { server_id, hosted_match, client, .. } => Some((server_id, hosted_match, &client.endpoint.identity)),
            _ => None,
        }
    }
    pub fn hand_over_sit_out(&mut self) -> Option<(crate::online::sitout::SitOut, MultiplayerLaunch)> {
        match &mut self.authority {
            BattleAuthority::Online { client, launch, .. } => client.hand_over().map(|session| (session, launch.clone())),
            _ => None,
        }
    }
    pub async fn open_online(
        prepared: OnlineAdmission,
        size: [i32; 2],
        settings: &AppSettingsStore,
        record: bool,
        _audio_router: &SharedAudioRouter,
        mut make_gl: impl FnMut() -> glow::Context,
    ) -> Result<Self, String> {
        let OnlineAdmission {
            launch,
            target,
            server_info,
            selection: chosen,
            endpoint,
            graphics,
            gate: _,
            library,
            played,
        } = prepared;
        let graphics = graphics.ok_or("a battle sat out has no scene")?;
        let (map, era) = chosen.display(&launch.map, &launch.era);
        let map_id = map.value().to_owned();
        let era = era.value().to_owned();
        // The root the scene was read from, held for the battle's life.
        let root = super::instant::content_root(&played.root, chosen.family).into_owned();

        // Load the 3D scene and HUD replicas for the server's active mission query.
        let mut graphics=graphics;
        graphics.shadows(&settings.interface.get_string("shadows"));
        let (mut scene, camera) = Scene::open_prepared(graphics, size, &mut make_gl).await?;

        let replicas = scene.online.as_mut().ok_or("missing online replicas")?;
        replicas.hud.auto_build = false;

        let spawn_port = LiveSpawnPort::from_hud_meta(
            &replicas.hud.class_meta,
            &replicas.hud.post_meta,
            &replicas.hud.strings,
            &era,
        );

        // Open the WebRTC / UDP session to `bfeserver`.
        let mut client = Box::new(OnlineClient::connect(endpoint, replicas, camera, target, chosen.query.clone())?);
        if record {
            client.receiver.recording = Some(crate::online::recording::Recording::new(settings.paths.user_data_dir.join("replays"), &chosen, &server_info, replicas.wire_bounds));
        }
        client.watch_expected = launch.spectate;
        client.needs = with_coming(crate::online::info::needed_mods(&server_info, &chosen), chosen.family);
        client.receiver.control_family = chosen.family;
        client.sender.auto_spawn = false;
        // A 2005 match: nothing it sends is read before its signed answer names the
        // match this join asked for, with a record table this build reads.
        if let Some(expected) = chosen.join.clone() {
            client.expect_match(expected);
        }

        let watching = launch.spectate.then_some(client.camera.position);
        let leaving = super::leaving::LeavingFeed::load(root.as_ref(), &map_id);
        let mut battle = Self::finish_init(
            root.as_ref(),
            library,
            BattleAuthority::Online {
                launch,
                server_name: bfe_desktop::presence::server_name(&server_info.name),
                server_id: server_info.id.clone(),
                hosted_match: bfe_content::mission::Query::parse(&chosen.query).get("match").to_string(),
                family: chosen.family,
                map_id,
                era: era.clone(),
                mode: chosen.mode,
                client,
            },
            scene,
            spawn_port,
            true,
            &era,
            size,
            settings,
        )
        .await?;
        battle.watch_available = !server_info.spectators.unavailable();
        if let Some(position) = watching {
            battle.spawn_ctrl.close(&mut battle.spawn_port);
            battle.spawn_port.human.spectator = true;
            battle.scene.spectator = Some(crate::spectator::Spectator::new(position));
        }
        battle.leaving = leaving;
        battle.root_hold = played.hold;
        Ok(battle)
    }

    /// Shared initialization for `SpawnScreenController`, `ScoreboardController`, `PauseMenu`,
    /// and `ChatController` once the `Scene` and `BattleAuthority` are ready.
    ///
    /// ## UI Controller Initialization
    /// - Computes logical interface height (`interface_height(w, h)`) for the 1024-wide
    ///   3D HUD coordinate space.
    /// - Initializes `SpawnScreenController` (for the battle's game family), copying `MapProjection`
    ///   from `replicas.hud.map` and `BattleUiAssets` from `scene.bridge.hud_model`,
    ///   and opens the spawn screen (`OpenReason::Start`).
    /// - Initializes `ScoreboardController`, `PauseMenu` (with `RESTART MISSION` in
    ///   Instant Action and `PLAYER LIST` in Online), and `ChatController`.
    async fn finish_init(
        family_root: &Path,
        library: bool,
        authority: BattleAuthority,
        mut scene: Scene,
        mut spawn_port: LiveSpawnPort,
        is_online: bool,
        era: &str,
        size: [i32; 2],
        settings: &AppSettingsStore,
    ) -> Result<Self, String> {
        // The battle's views follow the game of its map.
        let family = authority.family();
        let aspect = size[0].max(1) as f64 / size[1].max(1) as f64;
        let height = interface_height(size[0] as f64, size[1] as f64);

        // Configure `SpawnScreenController` with the mission's overhead map projection and UI assets.
        let mut spawn_ctrl = match family {
            GameFamily::Swbf1 => SpawnScreenController::try_with_family(family, height).map_err(|e| e.to_string())?,
            GameFamily::Swbf2 => SpawnScreenController::for_mission(height),
        };
        if let Some(replicas) = &scene.online {
            if let Some(map_arr) = replicas.hud.map {
                spawn_ctrl.view.map_proj = MapProjection {
                    map_x: map_arr[0],
                    map_z: map_arr[1],
                    map_half: map_arr[2],
                    post_icon_size: 6.0 * map_arr[3],
                };
            }
            let surface = HudBatchSurface {
                height,
                aspect,
                batch: &mut scene.bridge.hud_model.batch,
                fonts: &scene.bridge.hud_model.fonts,
                assets: &scene.bridge.hud_model.assets,
                textures: Some(&replicas.hud.names),
                strings: Some(&replicas.hud.strings),
            };
            spawn_ctrl.view.assets = BattleUiAssets::from_surface(&surface);
        }
        for (team, objectives) in spawn_port.teams.iter_mut().zip(&scene.spawn_objectives) {
            team.objectives.clone_from(objectives);
            team.translate_objectives = library && family == GameFamily::Swbf1;
        }
        spawn_port.post_vehicles=std::mem::take(&mut scene.spawn_vehicles);
        if is_online {
            spawn_port.sync_team_permission(authority.receiver());
        }
        if family == GameFamily::Swbf1 {
            spawn_ctrl.open(&mut spawn_port, OpenReason::Start, height);
            eprintln!("spawn screen shown: initial class and post selection");
        }

        let mut scoreboard_port = LiveScoreboardPort::new(is_online, era);
        scoreboard_port.inner.family = family;
        for (header, team) in scoreboard_port.inner.teams.iter_mut().zip(&spawn_port.teams) {
            if let Some(header) = header {
                header.name=team.name.clone();header.side=Some(team.side.clone());header.logo=Some(team.logo.clone());
            }
        }
        let mut scoreboard_ctrl = match family {
            GameFamily::Swbf1 => ScoreboardController::try_with_family(family, height).map_err(|e| e.to_string())?,
            GameFamily::Swbf2 => {
                let mut controller = ScoreboardController::new(height);
                controller.family = family;
                controller
            }
        };

        // Configure `PauseMenu` (`RESTART MISSION` enabled in Instant Action, `PLAYER LIST` in Online).
        let mut pause_menu = match family {
            GameFamily::Swbf1 => PauseMenu::try_with_family(family).map_err(|e| e.to_string())?,
            GameFamily::Swbf2 => PauseMenu::new(),
        };
        pause_menu.enable_respawn(Some(PauseRespawnConfig {
            label: None,
            prompt: None,
            available: true,
        }));
        pause_menu.show_player_list = is_online;
        pause_menu.bug_credit_suggestion = super::bug_report::credit_name(&settings.player.profile_name)
            .unwrap_or_default().to_owned();
        pause_menu.restart_mode = if is_online {
            PauseRestartMode::Hidden
        } else {
            PauseRestartMode::Custom {
                label: None,
                prompt: None,
            }
        };

        let chat = ChatController::new(&settings.player.profile_name);
        let pause_page = super::page_pause::PagePause::admit(&mut scene,size,settings)?;

        scene.loading_step().await;
        let page_battle = super::page_battle::PageBattle::new(&mut scene,size,settings)?;
        scene.loading_step().await;
        if page_battle.spawn { spawn_ctrl.view.theme_hotspots=Some(Vec::with_capacity(64)); }
        if page_battle.scoreboard { scoreboard_ctrl.view.theme_hotspots=Some(Vec::with_capacity(128)); }
        let mission_screen = match &authority {
            BattleAuthority::InstantAction { family:GameFamily::Swbf2, map_id, mode, .. }
            | BattleAuthority::Online { family:GameFamily::Swbf2, map_id, mode, .. } =>
            {
                let mut live = screens::Live::admit(&mut scene, family_root, map_id, mode, &settings.player.profile_name).await?;
                live.screens.catalog.set_mission(library, map_id, mode);
                Some(Box::new(live))
            }
            _ => None,
        };
        scene.loading_step().await;
        // A 2005 mission's map, as its admission completed it, places the launcher's posts.
        if let (Some(_), Some(map_arr)) = (&mission_screen, scene.online.as_ref().and_then(|r| r.hud.map)) {
            spawn_ctrl.view.map_proj = MapProjection {
                map_x: map_arr[0],
                map_z: map_arr[1],
                map_half: map_arr[2],
                post_icon_size: 6.0 * map_arr[3],
            };
        }
        let mut ctrl = Self {
            mission_screen,
            authority,
            scene: Box::new(scene),
            input: BattleInput::default(),
            input_tick: 0,
            turn_assist: Default::default(),
            mouse_aim: Default::default(),
            hero_pick_pending: None,
            screens: Default::default(),
            spawn_wait: SpawnWait::default(),
            held_pick: None,
            spawn_answer: Default::default(),
            input_accumulator: 0.0,
            keys_released: false,
            stopped_alpha: None,
            stick_turn: Default::default(),
            commands_sent: 0,
            input_logged_s: 0.,
            spawn_port,
            spawn_ctrl,
            scoreboard_port,
            scoreboard_ctrl,
            pause_menu,
            camera_keys: Default::default(),
            console: Default::default(),
            options_open: false,
            options_viewpoint: false,
            bug: Default::default(),
            manage: Default::default(),
            bug_sheet_up: false,
            pause_page,
            page_battle,
            chat,
            hud_lists_chat: false,
            hud_end_darkness: 0.,
            career: Default::default(),
            leaving: Default::default(),
            root_hold: None,
            rotation_told: false,
            frame_seconds: 0.,
            overlay_batch: Batch::new(),
            size,
            page_size: size,
            height,
            aspect,
            cursor_px: [size[0] as f64 * 0.5, size[1] as f64 * 0.5],
            frames: 0,
            steady_frames: 0,
            steady_frames_measured: 0,
            elapsed_s: 0.0,
            prediction_logged: 0.0,
            leave_requested: false,
            watch_available: false,
            switch_role: false,
            playback: None,
            seek_receiver: None,
            forced_end: false,
            death_classic: false,
            foot_classic: false,
            lens: bfe_presentation::cameras::lens::Lens::player(1.0, 1.0, 1.0),
            weapon_scales: false,
            player_spawns: 0,
            first_life_spawned: false,
            launcher_started: false,
            overlay_was_active: true,
            settings_revision: u64::MAX,
            pad_takeoff: None,
            direct_allowed: false,
            utilities: Default::default(),
            screenshots: Default::default(),
            modifiers_shift_or_ctrl: false,
            modifiers_chat: false,
        };
        // Applying every setting at a battle's opening builds programs and
        // worlds: in loading steps, so the loading screen keeps drawing.
        ctrl.apply_settings(settings).await;
        ctrl.set_first_person(settings.player.ground_first_person.unwrap_or(false));
        ctrl.start_launcher()?;
        Ok(ctrl)
    }

    /// A 2005 launcher's start, once its mission has been observed: its
    /// emblems, and the launcher itself for a player who is not alive (a
    /// joining player chooses his team, class and post there). Instant Action
    /// observes its mission before the battle is built; an online battle on the
    /// first frame after both the world and its own player have arrived.
    fn start_launcher(&mut self) -> Result<(), String> {
        if self.scene.spectator.is_some() || self.launcher_started {
            return Ok(());
        }
        // A shared snapshot can arrive before our own team assignment.
        // Opening with the default team then offers the wrong classes.
        if matches!(&self.authority, BattleAuthority::Online { client, .. } if !client.receiver.has_player_state())
            || !self.feed_launcher()
        {
            return Ok(());
        }
        self.launcher_started = true;
        self.launcher_emblems()?;
        if self.spawn_port.human.phase != "alive" && !self.spawn_ctrl.is_open() {
            self.spawn_ctrl.open(&mut self.spawn_port, OpenReason::Start, self.height);
            eprintln!("spawn screen shown: initial class and post selection");
        }
        Ok(())
    }

    pub(super) fn menu_chat(&mut self, band: Option<f64>, paint_entry: bool) -> Option<slint::Image> {
        let screen = self.mission_screen.as_mut()?;
        let tick = self.authority.receiver().mission_view.as_deref()?.tick;
        let fraction = (self.input_accumulator / STEP).clamp(0., 1.) as f32;
        screen.menu_chat(&mut self.chat, self.elapsed_s * 1000., (tick, fraction), self.size, band, paint_entry)
    }

    /// A 2005 mission's team icons stand on the launcher's stage as its emblems.
    fn launcher_emblems(&mut self) -> Result<(), String> {
        let Some(screen) = &self.mission_screen else {
            return Ok(());
        };
        for team in &self.spawn_port.teams {
            // The mission's own team icon, else its side's (the prepared content
            // may carry only the side icons).
            let texture = [team.logo.clone(), format!("{}_icon", team.side)]
                .iter()
                .find_map(|name| screen.art.handle(name))
                .and_then(|asset| self.scene.bridge.hud_model.assets.get(asset as usize))
                .map(|asset| asset.texture);
            eprintln!("launcher emblem: side={} icon={} texture={texture:?}", team.side, team.logo);
            if let Some(texture) = texture {
                self.page_battle.add_flat_logo(&mut self.scene, &team.side, texture)?;
            }
        }
        Ok(())
    }

    /// Fills the launcher's port from a 2005 mission's observation; false for a
    /// 2004 battle, whose port the released HUD feeder fills.
    fn feed_launcher(&mut self) -> bool {
        let (Some(screen), Some(replicas)) = (&mut self.mission_screen, &self.scene.online) else {
            return false;
        };
        let receiver: &Receiver = match &self.authority {
            BattleAuthority::InstantAction { receiver, .. } => receiver,
            BattleAuthority::Online { client, .. } => &client.receiver,
        };
        let Some(observed) = receiver.mission_view.as_deref() else {
            return false;
        };
        let selected_team = (observed.choose_team && self.spawn_ctrl.is_open()).then_some(self.spawn_ctrl.model.team);
        let hero = screen.feed_launcher(&mut self.spawn_port, observed, &replicas.hud, receiver, selected_team);
        // The awarded hero is the picked class when its row appears (the game's deployment
        // screen shows it picked); when the offer ends the picked class falls back to his last ordinary one.
        match hero {
            HeroRow::Offered(index) => {
                self.spawn_ctrl.model.select_class(&self.spawn_port, index);
            }
            HeroRow::Gone if self.spawn_ctrl.model.class_index >= self.spawn_port.roster_len(self.spawn_ctrl.model.team) => {
                let fallback = self.ordinary_index(self.spawn_ctrl.model.team);
                self.spawn_ctrl.model.select_class(&self.spawn_port, fallback);
            }
            _ => {}
        }
        true
    }

    pub fn resize(
        &mut self,
        new_size: [i32; 2],
        scale_factor: f64,
        make_gl: impl FnMut() -> glow::Context,
    ) -> Result<(), String> {
        let page_size = new_size.map(|v| (v as f64 / scale_factor).round().max(1.) as i32);
        self.page_size = page_size;
        if new_size[0] <= 0 || new_size[1] <= 0 || new_size == self.size {
            return Ok(());
        }
        self.size = new_size;
        self.aspect = new_size[0].max(1) as f64 / new_size[1].max(1) as f64;
        self.height = interface_height(new_size[0] as f64, new_size[1] as f64);
        self.pause_page.blur.resize(new_size)?;
        self.scene.resize(new_size, make_gl)?;
        let hud = &mut self.scene.bridge.hud_model.fonts;
        let screen = self.mission_screen.as_mut().map(|screen| &mut screen.art.fonts);
        for own in hud.iter_mut().chain(screen.into_iter().flatten()).filter_map(|font| font.own.as_mut()) {
            own.unit = f64::from(new_size[1]) / 768.;
        }
        if let Some(screen) = &mut self.mission_screen {
            screen.resize_fonts(&mut self.scene.bridge, new_size);
        }
        match &mut self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.resize(new_size),
            BattleAuthority::Online { client, .. } => client.camera.resize(new_size),
        }
        self.overlay_was_active = true;
        Ok(())
    }

    /// Returns the active map ID (`"nab2"`, `"tat1"`, `"bes1"`, etc.).
    pub fn map_id(&self) -> &str {
        match &self.authority {
            BattleAuthority::InstantAction { map_id, .. } => map_id,
            BattleAuthority::Online { map_id, .. } => map_id,
        }
    }

    pub(super) fn can_spectate(&self) -> bool {
        (matches!(self.authority, BattleAuthority::InstantAction { .. }) || self.watch_available)
            && !self.free_camera_active()
            && !self.scoreboard_ctrl.ended && !self.scoreboard_ctrl.model.is_open()
            && !self.pause_menu.is_open && !self.chat.is_open()
    }

    pub(super) fn toggle_spectator(&mut self) {
        if !self.can_spectate() || self.playback.is_some() { return; }
        if matches!(self.authority, BattleAuthority::Online { .. }) { self.switch_role = true; return; }
        self.input.clear();
        self.screens.death_pending = false;
        if self.scene.spectator.take().is_some() {
            self.spawn_port.human.spectator = false;
            self.spawn_ctrl.open(&mut self.spawn_port, OpenReason::Start, self.height);
            return;
        }
        let BattleAuthority::InstantAction { world, receiver, camera, .. } = &self.authority else { return };
        if receiver.own.alive {
            // Leaving to spectate counts no death and takes no match point.
            world.send(WorldMessage::Spectate);
        }
        self.spawn_ctrl.close(&mut self.spawn_port);
        self.spawn_port.pending_spawn = None;
        self.first_life_spawned = false;
        self.spawn_port.human.spectator = true;
        self.scene.spectator = Some(crate::spectator::Spectator::new(camera.position));
    }

    fn mission_overlay(&self) -> bool {
        if self.scene.spectator.is_some() { return false; }
        match (&self.mission_screen, &self.scene.online) {
            (Some(screen), Some(replicas)) => screen.overlay(self.authority.receiver(),&replicas.hud),
            _=>false,
        }
    }

    /// Returns true if any 2D/3D battle overlay (`SpawnScreen`, `Scoreboard`, `PauseMenu`, `Chat`)
    /// is currently open and capturing or overlaying the battle view.
    #[inline]
    pub fn is_overlay_open(&self) -> bool {
        self.authority.receiver().voting.ballot.is_some() || self.mission_overlay() || self.spawn_ctrl.is_open()
            || self.scoreboard_ctrl.model.is_open()
            || self.pause_menu.is_open
            || self.pause_menu.waiting()
            || self.chat.is_open()
    }

    /// Whether the 2005 mission scoreboard (Tab) is currently open: the 2005 boards are the scoreboard's pages.
    pub fn mission_board_open(&self) -> bool {
        self.mission_screen.is_some() && self.scoreboard_ctrl.model.is_open()
    }

    /// Whether either game's scoreboard is open.
    pub fn any_board_open(&self) -> bool {
        self.scoreboard_ctrl.model.is_open()
    }

    /// Which of the spawn page and the scoreboard has the input and is drawn (see [`OverlayRoute`]).
    pub fn overlay_route(&self) -> OverlayRoute {
        OverlayRoute {
            spawn_open: self.spawn_ctrl.is_open(),
            spawn_hidden: self.spawn_waiting_hidden(),
            board_open: self.any_board_open(),
        }
    }

    /// Chosen in a server battle and waiting for the spawn wave, with the spawn page put away: only the count shows
    /// over the battle, as the 2005 game's ready screen. Escape (the games' Back), Backspace or the pad's Back
    /// brings the page back; SPAWN puts it away again.
    pub fn spawn_waiting_hidden(&self) -> bool {
        self.spawn_wait.hidden(self.spawn_ctrl.is_open(), self.pause_menu.is_open, self.spawn_port.mission.deploy_due)
    }

    /// The player took his pick back to choose again in a server's battle (see [`SpawnWait::browsing`]).
    pub fn spawn_browsing(&self) -> bool {
        self.spawn_wait.browsing
    }

    /// Whether the spawn page is drawn: open, and not yet faded away for the wave.
    pub fn spawn_page_shown(&self) -> bool {
        self.spawn_ctrl.is_open() && !self.spawn_wait.gone(self.spawn_waiting_hidden())
    }

    /// How far the page is through putting itself away for the wave: 1 shown, 0 gone.
    pub fn spawn_page_opacity(&self) -> f64 {
        self.spawn_wait.opacity(self.spawn_waiting_hidden())
    }

    /// One frame of the wave's clock-only state: the page fades away once the player has chosen, and the stage
    /// behind it stops being drawn when the fade ends.
    fn step_spawn_wait(&mut self, dt: f64) {
        let (open, paused, due) = (self.spawn_ctrl.is_open(), self.pause_menu.is_open, self.spawn_port.mission.deploy_due);
        if self.spawn_wait.step(open, paused, due, dt) {
            self.page_battle.put_away();
        }
        if self.spawn_wait.hidden(open, paused, due) {
            // Never let a stale held Space/Enter act on the hidden spawn page.
            self.spawn_ctrl.input.held.clear();
        }
    }

    /// SPAWN on the page (key, mouse or its button): the choice goes to the server, and while it waits for the
    /// wave the page puts itself away again (only when the choice was eligible and accepted).
    pub(super) fn commit_spawn(&mut self) {
        if self.spawn_ctrl.spawn(&mut self.spawn_port).is_some() {
            self.flush_spawn_requests();
            self.spawn_wait.picked();
        }
    }

    /// Back while only the wave count shows: the page comes back. In a server's battle the pick is taken
    /// back as both games do (a cancel): no wave takes him while he chooses. A server that ignores it keeps
    /// him chosen, and the page behaves as before.
    fn spawn_page_back(&mut self) {
        let online = matches!(self.authority, BattleAuthority::Online { .. }) && self.held_pick.is_some();
        if self.spawn_wait.back(online) {
            if let BattleAuthority::Online { client, .. } = &mut self.authority {
                client.sender.request_cancel(&client.receiver);
                eprintln!("spawn pick taken back to choose");
            }
        }
    }

    /// Back again on the brought-back page without choosing: his earlier pick is sent again and he is ready
    /// with it, as before; the page puts itself away for its wave. False when there is no pick to keep.
    fn keep_spawn_pick(&mut self) -> bool {
        let Some(mut pick) = self.held_pick.clone().filter(|_| self.spawn_wait.browsing) else {
            return false;
        };
        self.spawn_wait.keep();
        // A hero pick whose hero is no longer his (its row went): his last ordinary class instead, never the hero
        // again over the class the page now shows.
        let side = usize::from(pick.team == 2);
        if !self.spawn_port.class_registry_ids[side].contains(&usize::from(pick.class_reg_id)) {
            let index = self.ordinary_index(pick.team);
            if let Some(ordinary) = self.pick_of_class(pick.team, index, &pick) {
                let _ = self.spawn_ctrl.model.select_class(&self.spawn_port, index);
                eprintln!("spawn pick kept: the hero {} is no longer his; {} instead", pick.class_name, ordinary.class_name);
                pick = ordinary;
            }
        }
        eprintln!("spawn pick kept: team={} class={} post={}", pick.team, pick.class_reg_id, pick.post_reg_id);
        self.spawn_port.pending_spawn = Some(pick);
        self.flush_spawn_requests();
        true
    }

    /// The hero offered to this player, as the battle's record shows it: its class, its name, whether he has
    /// taken it (and not yet come back as it), and the seconds left on an open offer.
    fn own_hero_offer(&self) -> Option<(String, String, bool, f64)> {
        let o = self.authority.receiver().mission_view.as_deref()?;
        let (place, _) = o.local_character?;
        o.hero_offers.iter().find(|s| s.place == place).map(|s| (s.class.clone(), s.hero.clone(), s.taken, s.seconds))
    }

    /// The pick of the class at row `index` of `team`'s roster, at the post of `like`.
    fn pick_of_class(&self, team: u8, index: usize, like: &PendingSpawnChoice) -> Option<PendingSpawnChoice> {
        let side = usize::from(team == 2);
        let entry = self.spawn_port.rosters[side].get(index)?;
        let id = u16::try_from(*self.spawn_port.class_registry_ids[side].get(index)?).ok()?;
        Some(PendingSpawnChoice { team, class_idx: index, class_reg_id: id, class_name: entry.class_name.clone(), ..like.clone() })
    }

    /// The row of the class a hero pick goes back to on `team`: his last ordinary pick, else the ordinary class the
    /// battle last named for him, else the team's first class (as the battle itself puts a hero pick back).
    fn ordinary_index(&self, team: u8) -> usize {
        let side = usize::from(team == 2);
        let rows = &self.spawn_port.rosters[side];
        let ordinary = |i: &usize| rows.get(*i).is_some_and(|row| self.spawn_answer.hero_named(&row.class_name).is_none());
        let by_name = self.spawn_answer.last_ordinary(team)
            .and_then(|pick| rows.iter().position(|row| row.class_name == pick.class_name))
            .filter(ordinary);
        let o = self.authority.receiver().mission_view.as_deref();
        let by_record = o.and_then(|o| o.roster.get(o.local_character?.0).copied().flatten()?.class)
            .and_then(|id| self.spawn_port.class_registry_ids[side].iter().position(|&r| r == usize::from(id)))
            .filter(ordinary);
        by_name.or(by_record).unwrap_or(0)
    }

    /// Returns true when the window should lock/grab the mouse cursor for 3D camera look.
    #[inline]
    pub fn wants_pointer_lock(&self) -> bool {
        self.authority.receiver().voting.ballot.is_none() && !self.mission_overlay() && !self.spawn_ctrl.is_open()
            && !self.scoreboard_ctrl.model.is_open()
            && !self.pause_menu.is_open
            && !self.chat.is_open()
    }

    /// Whether the battle camera is in the first person (the GAME OPTIONS VIEWPOINT row).
    pub(super) fn first_person(&self) -> bool {
        match &self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.first_person,
            BattleAuthority::Online { client, .. } => client.camera.first_person,
        }
    }

    /// Sets the battle camera's perspective; the next step command carries it, as the `V` key's does.
    pub(super) fn set_first_person(&mut self, first: bool) {
        match &mut self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.choose_perspective(first),
            BattleAuthority::Online { client, .. } => client.camera.choose_perspective(first),
        }
    }

    /// Number of times the render thread blocked on the 60 Hz world thread (invariant: `0`).
    pub fn world_renderer_blocks(&self) -> u64 {
        match &self.authority {
            BattleAuthority::InstantAction { world, .. } => world.renderer_blocks(),
            BattleAuthority::Online { .. } => 0,
        }
    }

    /// Returns the 60 Hz world thread's tick-time distribution when running Instant Action.
    pub fn world_tick_stats(&self) -> Option<WorldTickStats> {
        match &self.authority {
            BattleAuthority::InstantAction { world, .. } => Some(world.tick_stats()),
            BattleAuthority::Online { .. } => None,
        }
    }

    /// The last player command the server confirmed during an online battle.
    pub fn confirmed_online_input(&self) -> Option<f64> {
        match &self.authority {
            BattleAuthority::Online { client, .. } if client.receiver.welcomed => {
                Some(client.receiver.corrected_sequence)
            }
            _ => None,
        }
    }

    /// Programmatically spawns the human player if the spawn screen is open.
    pub fn trigger_spawn(&mut self) {
        if self.spawn_ctrl.is_open() {
            // SpawnController.spawn can refuse an unavailable selection.
            // Keep choosing until a request exists, as the JS spawn screen
            // does while authoritative eligibility is still arriving.
            if self.spawn_ctrl.spawn(&mut self.spawn_port).is_some() {
                self.flush_spawn_requests();
                self.spawn_ctrl.close(&mut self.spawn_port);
            }
        }
    }

    /// The 2005 boards' pictures and words, in a 2005 battle.
    pub(super) fn board_art(&self) -> Option<&super::slint_battle_stats::BoardArt> {
        self.mission_screen.as_ref().map(|screen| &screen.board)
    }

    /// A tab of the 2005 board: its team stats, the selected player's stats, or the player list.
    pub(super) fn select_stats_page(&mut self, page: &str) {
        let now = self.scoreboard_ctrl.model.page;
        let actions: &[ScoreboardAction] = match (now, page) {
            (BoardPage::Players, "table") => &[ScoreboardAction::TeamStats],
            (BoardPage::Players, "details") => &[ScoreboardAction::TeamStats, ScoreboardAction::Details],
            (BoardPage::Details, "table") => &[ScoreboardAction::Back],
            (BoardPage::Details, "players") => &[ScoreboardAction::Back, ScoreboardAction::Players],
            (BoardPage::Table, "details") => &[ScoreboardAction::Details],
            (BoardPage::Table, "players") => &[ScoreboardAction::Players],
            _ => &[],
        };
        for &action in actions {
            self.scoreboard_ctrl
                .act(action, &mut self.scoreboard_port, self.height);
        }
    }

    /// Marks a 2004 battle as over for this window only, so its end screens can be captured
    /// without playing a whole battle (`BFE_BENCH` `end=SECONDS`).
    pub(super) fn force_victory(&mut self) {
        self.forced_end = true;
    }

    /// Dispatches any queued [`PendingSpawnChoice`] or suicide request from [`LiveSpawnPort`]
    /// to either the local `WorldThread` (`WorldMessage::Spawn` / `Respawn`) or `OnlineClient`.
    ///
    /// ## Spawn and Respawn Dispatch
    /// - In `BattleAuthority::InstantAction`, sends `WorldMessage::Spawn { team, class_name, post_name }`
    ///   or `WorldMessage::Respawn` over the non-blocking channel to `"bfe-world-60hz"`.
    /// - In `BattleAuthority::Online`, sends `request_team` (if changing teams) and
    ///   `request_spawn(team, class_reg_id, post_reg_id)` or `request_suicide` via `client.sender`.
    pub fn flush_spawn_requests(&mut self) {
        if self.scene.spectator.is_some() {
            self.spawn_port.pending_spawn = None;
            self.spawn_port.pending_suicide = false;
            return;
        }
        if let Some(choice) = self.spawn_port.pending_spawn.take() {
            eprintln!("spawn requested: team={} class={} post={}", choice.team, choice.class_name, choice.post_name);
            self.first_life_spawned = true;
            // The screen of a change at a post: the world replaces the soldier where he stands with the class picked
            // (it checks the rule and picks the post and place itself; nothing else is sent).
            let changing = self.screens.change.is_open() && self.authority.receiver().own.alive;
            if changing {
                self.screens.change.asked(self.authority.receiver().own.generation);
            } else {
                // Confirming on a brought-back spawn page (via Enter, pad A, Space, click or button)
                // puts the page away again while the wave continues underneath.
                self.spawn_wait.picked();
                self.held_pick = Some(choice.clone());
                // A pick of the hero offered to him (or taken by him): its answer is watched as a hero's.
                let hero = self.own_hero_offer().filter(|(class, ..)| *class == choice.class_name).map(|(_, hero, ..)| hero)
                    .or_else(|| self.spawn_answer.hero_named(&choice.class_name));
                self.spawn_answer.asked(choice.clone(), hero);
            }
            match &mut self.authority {
                BattleAuthority::InstantAction { world, .. } if changing => {
                    world.send(WorldMessage::ChangeUnit { team: choice.team, class_name: choice.class_name });
                }
                BattleAuthority::Online { client, .. } if changing => {
                    if client.changes_unit_at_posts() {
                        let _ = client.change_unit_at_post(&choice.class_name);
                    } else {
                        client.sender.request_change(&client.receiver, choice.class_reg_id as usize, choice.post_reg_id as usize);
                    }
                }
                BattleAuthority::InstantAction { world, .. } => {
                    world.send(WorldMessage::Spawn {
                        team: choice.team,
                        class_name: choice.class_name,
                        post_name: choice.post_name,
                    });
                }
                BattleAuthority::Online { client, .. } => {
                    dispatch_online_spawn(
                        &mut client.sender,
                        &client.receiver,
                        self.mission_screen.is_some(),
                        choice.team,
                        choice.class_reg_id as usize,
                        choice.post_reg_id as usize,
                    );
                }
            }
        }
        if self.spawn_port.pending_suicide {
            self.spawn_port.pending_suicide = false;
            match &mut self.authority {
                BattleAuthority::InstantAction { world, .. } => {
                    world.send(WorldMessage::Respawn);
                }
                BattleAuthority::Online { client, .. } => {
                    client.sender.request_suicide(&client.receiver);
                }
            }
        }
    }

    /// Samples one 60 Hz [`ClientCommand`], [`ClientLook`], [`ClientFlightCommand`], and [`ViewActions`]
    /// from `self.input` (or zeroes movement when a 2D overlay captures input).
    ///
    /// Applies the user's persisted `mouse_sensitivity` (`cmd.mouse_scale`) and
    /// vertical look inversion (`cmd.invert`) from `settings.player.shell`.
    /// When `active_gameplay` is `false` (unfocused window or open 2D overlay),
    /// clears held movement keys and returns zeroed look/flight/view deltas.
    /// Updates cached modifier state (`Shift`/`Ctrl` for `Backquote`, `Ctrl`/`Alt`/`Meta` for chat).
    pub fn set_modifiers(&mut self, shift_or_ctrl: bool, chat_modifiers: bool) {
        self.modifiers_shift_or_ctrl = shift_or_ctrl;
        self.modifiers_chat = chat_modifiers;
    }

    /// Synchronizes live battle settings, including graphics and input, when
    /// `settings.interface.revision` advances (zero steady-frame allocations).
    fn sync_input_settings(&mut self, settings: &AppSettingsStore) {
        // Runs every frame: nothing to do unless a setting changed.
        if self.settings_revision == settings.interface.revision {
            return;
        }
        crate::loading_work::finish(self.apply_settings(settings));
    }

    /// Applies the settings that changed since the last call. Outside loading
    /// it runs straight through (`sync_input_settings`); at a battle's start
    /// its heavy parts end a loading step when the frame's time is used up.
    async fn apply_settings(&mut self, settings: &AppSettingsStore) {
        let rev = settings.interface.revision;
        if self.settings_revision == rev {
            return;
        }
        self.settings_revision = rev;
        // Graphics settings the client applies as they change.
        self.scene.bridge.r.post_chain.set_picture(
            settings.interface.get_f64("brightness"),
            settings.interface.get_f64("contrast"),
        );
        let target=settings.interface.get_string("dynamicResolution").parse().unwrap_or(0.);
        let limit=settings.interface.get_string("frameLimit").parse().unwrap_or(0.);
        if let Err(err)=self.scene.set_resolution(settings.interface.get_f64("renderScale"),target,limit){eprintln!("battle settings: resolution not applied: {err}");}
        self.scene.bridge.r.post_chain.input[bfe_render::post_chain::layout::facts::SHARPNESS]=settings.interface.get_f64("upscaleSharpness").clamp(0.,1.);
        let (fade, far) = self.scene.set_view_distance(&settings.interface.get_string("viewDistance"));
        match &mut self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.set_view_range(fade, far),
            BattleAuthority::Online { client, .. } => client.camera.set_view_range(fade, far),
        }
        let saved_upscaler = settings.interface.get_string("upscaler");
        let upscaler = saved_upscaler.as_str();
        if let Err(err)=self.scene.set_post_effects(settings.interface.get_bool("bloom"), settings.interface.get_bool("bloomSwbf2"), settings.interface.get_bool("softFocus"), upscaler){eprintln!("battle settings: post effects not applied: {err}");}
        self.scene.set_lightning_flashes(settings.interface.get_bool("lightningFlashes"));
        self.scene.loading_step().await;
        if let Err(err)=self.scene.set_tree_detail(settings.interface.get_string("treeDetail")!="original"){eprintln!("battle settings: tree detail not applied: {err}");}
        if let Err(err)=self.scene.set_vehicle_blur(settings.interface.get_bool("vehicleMotionBlur")){eprintln!("battle settings: vehicle blur not applied: {err}");}
        self.scene.loading_step().await;
        if let Err(err)=self.scene.set_lamp_lighting(settings.interface.get_bool("lampLighting")).await{eprintln!("battle settings: lamp lighting not applied: {err}");}
        self.scene.loading_step().await;
        if let Err(err)=self.scene.set_far_terrain(settings.interface.get_string("farTerrain") == "reduced"){eprintln!("battle settings: far terrain not applied: {err}");}
        if let Err(err)=self.scene.set_shadows(&settings.interface.get_string("shadows")){eprintln!("battle settings: shadows not applied: {err}");}
        self.scene.set_ambient_occlusion(&settings.interface.get_string("ambientOcclusion"));
        self.scene.loading_step().await;
        self.scene.set_material_detail(settings.interface.get_bool("bumpMapping"), settings.interface.get_string("terrainDetail") == "enhanced");
        if let Err(err) = self
            .scene
            .set_antialiasing(&settings.interface.get_string("antialiasing"), upscaler)
        {
            eprintln!("battle settings: antialiasing not applied: {err}");
        }
        if let Err(err) = self.scene.set_anisotropy(settings.interface.get_f64("anisotropy")) {
            eprintln!("battle settings: anisotropy not applied: {err}");
        }
        let water = crate::water_host::Settings {
            quality: settings.interface.get_string("waterQuality"),
            ocean: settings.interface.get_string("oceanEffects"),
            environment: settings.interface.get_string("environmentEffects"),
        };
        if let Err(err) = self.scene.set_water_settings(&water) { eprintln!("battle settings: water not applied: {err}"); }
        let saber_enhanced = settings.interface.get_string("saberEffects") == "enhanced";
        if saber_enhanced != self.scene.saber_enhanced {
            eprintln!("battle sabers: {}", if saber_enhanced { "enhanced" } else { "classic" });
        }
        self.scene.saber_enhanced = saber_enhanced;
        // The spawn wave count: still (Classic, as the game shows it) or moving (Enhanced, in the switch's style).
        self.spawn_port.mission.count_style = (settings.interface.get_string("spawnCountEffects") != "classic")
            .then(super::spawn_count::Style::from_env)
            .flatten();
        // A soldier taken off for the hero or a change of unit fades away with the unit effects.
        self.scene.arrivals_enhanced = settings.interface.get_string("destructionEffects") == "enhanced";
        // The effect looks the client reads the same two settings for.
        let own_kills_only = settings.interface.get_string("killFeed") == "own";
        self.chat.log.long = settings.interface.get_string("chatDuration") == "long";
        if let Some(online) = &mut self.scene.online {
            online.hud.set_own_kills_only(own_kills_only);
            let enhanced = |name: &str| settings.interface.get_string(name) != "classic";
            let volume = |name: &str| {
                let v = settings.interface.get_f64(name);
                if v.is_finite() { v.clamp(0., 1.) } else { 1. }
            };
            online.set_volumes(
                ["masterVolume", "effectsVolume", "ambienceVolume", "musicVolume", "voiceVolume", "interfaceVolume"].map(volume),
            );
            online.set_audio(&crate::online::sound_output::AudioSettings {
                enhanced: settings.interface.get_string("audioQuality") != "original",
                output: settings.interface.get_string("audioOutput"),
                dynamics: settings.interface.get_string("audioDynamics"),
                mono: settings.interface.get_bool("audioMono"),
                clarity: settings.interface.get_bool("audioClarity"),
            });
            online.set_looks(crate::online::replicas::Looks {
                arcs: enhanced("arcCasterEffects"),
                shields: enhanced("droidekaEffects"),
                soft_particles: settings.interface.get_bool("softParticles"),
                bolts: enhanced("boltEffects"),
                sniper: enhanced("sniperEffects"),
                jetpack: settings.interface.get_string("jetpackEffects") == "enhanced",
                rain: settings.interface.get_string("rainEffects") == "enhanced",
                environment: settings.interface.get_string("environmentEffects") != "classic",
                destruction: settings.interface.get_string("destructionEffects") == "enhanced",
                exhaust: settings.interface.get_string("exhaustEffects") == "enhanced",
                rockets: settings.interface.get_string("rocketEffects") == "enhanced",
                reticle: enhanced("reticleEffects"),
            });
        }
        if own_kills_only {
            self.scene.bridge.hud_model.drop_other_kills();
        }
        let family = self.authority.family();
        self.input.set_profile(family, &settings.interface);
        self.utilities = bfe_interface::hotkeys::utility::Keys::read(&settings.interface, family);
        if let Some(live) = &mut self.mission_screen {
            live.apply_bindings(&settings.interface);
        }
        self.refresh_flight_caption(settings);
        // The 2004 change-unit prompt names the player's own Use key.
        let use_key = bfe_interface::player_bindings(settings.interface.get_bindings_ref("keyBindings"))
            .get("presses.use").and_then(|codes| codes.first().cloned()).unwrap_or_default();
        self.scene.set_use_hud_key(&bfe_interface::key_name(&use_key));
        let f_scale = settings.interface.get_f64("flightSensitivity");
        self.input.device.flight_scale = if f_scale.is_finite() && f_scale > 0.0 {
            f_scale.clamp(0.2, 3.0)
        } else {
            1.0
        };
        let f_curve = settings.interface.get_f64("flightResponseCurve");
        self.input.device.flight_curve = if f_curve.is_finite() && f_curve > 0.0 {
            f_curve.clamp(1.0, 3.0)
        } else {
            1.35
        };
        self.input.device.flight_invert = flight_invert(&settings.interface);
        self.death_classic = settings.interface.get_string("deathCamera") == "classic";
        self.foot_classic = settings.interface.get_string("footCamera") == "classic";
        self.lens = bfe_presentation::cameras::lens::Lens::from_settings(
            settings.interface.get_f64("fieldOfView"),
            settings.interface.get_f64("vehicleFieldOfView"),
            settings.interface.get_f64("flightFieldOfView"),
        );
        self.weapon_scales = settings.interface.get_bool("weaponFieldOfView");
        let first = settings.interface.get_bool("flightFirstPerson");
        match &mut self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.set_flight_perspective(first),
            BattleAuthority::Online { client, .. } => client.camera.set_flight_perspective(first),
        }
    }

    /// The battle as it is now, for a bug report: which game, map and mode, offline or on which
    /// server, and where the player is and what he is in. Never the player's name.
    pub(super) fn bug_moment(&self) -> super::bug_report::Moment {
        let game = if self.authority.family() == GameFamily::Swbf2 { "Battlefront II (2005)" } else { "Battlefront (2004)" };
        let receiver = self.authority.receiver();
        let own = &receiver.own;
        let (map, era, link) = match &self.authority {
            BattleAuthority::InstantAction { map_id, era, ai, .. } => (map_id.as_str(), era.as_str(), format!("offline (Instant Action), {ai}")),
            BattleAuthority::Online { map_id, era, launch, client, .. } => (
                map_id.as_str(),
                era.as_str(),
                format!(
                    "online ({}{}), server id {}, round trip {} ms, server ticks dropped {:.0}, corrections {}",
                    launch.kind.as_str(),
                    if launch.relay_always { ", relayed" } else { "" },
                    launch.server_id,
                    client.endpoint.connection.as_ref().map_or_else(|| "unknown".to_string(), |c| format!("{:.0}", c.rtt)),
                    client.receiver.server_dropped,
                    client.replay.smoother.count,
                ),
            ),
        };
        let battle = format!(
            "{game}, map {map}, mode {}, era {era}, {link}, battle time {:.0} s, tick {:.0}, frames {}, mean frame {:.1} ms",
            self.authority.mode(),
            self.elapsed_s,
            own.tick,
            self.frames,
            1000. * self.frame_seconds / self.frames.max(1) as f64,
        );
        let team = usize::from(own.team.clamp(1, 2)) - 1;
        let unit = self.spawn_port.class_registry_ids[team]
            .iter()
            .position(|id| *id == own.class)
            .and_then(|at| self.spawn_port.rosters[team].get(at))
            .map_or_else(|| format!("class {}", own.class), |class| class.class_name.clone());
        let state = if self.scene.spectator.is_some() {
            "watching as a spectator"
        } else if self.spawn_ctrl.is_open() && !own.alive {
            "on the spawn screen"
        } else if own.alive {
            "alive"
        } else {
            "dead"
        };
        let within = match self.controller_context() {
            ControlContext::Infantry => "on foot",
            ControlContext::Jedi => "on foot (Jedi controls)",
            ControlContext::Vehicle => "in a vehicle",
            ControlContext::Starfighter => "flying",
            ControlContext::Turret => "at a turret or gunner seat",
        };
        let camera = match &self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.position,
            BattleAuthority::Online { client, .. } => client.camera.position,
        };
        let player = format!(
            "team {}, unit {unit}, {state}, {within}, position [{:.1}, {:.1}, {:.1}], facing {:.0} degrees, pitch {:.0}, health {:.0}, mount {:?} (kind {}), {} view, camera [{:.1}, {:.1}, {:.1}]",
            own.team,
            own.position[0],
            own.position[1],
            own.position[2],
            own.yaw.to_degrees(),
            own.pitch.to_degrees(),
            own.health,
            own.mount,
            own.mount_kind,
            if self.first_person() { "first person" } else { "third person" },
            camera[0],
            camera[1],
            camera[2],
        );
        // Pause draws another world frame before the screenshot. Sample the
        // retained targets now, while they still contain the playing frame.
        let playing = if self.frames > 0 { self.scene.frame_report() } else { String::new() };
        super::bug_report::Moment { battle, player, playing, controls: self.input.controls_line(), title: format!("{game} {map} {}", self.authority.mode()) }
    }

    /// Either report text field is ready for keyboard or controller input.
    pub(super) fn bug_text_lit(&self) -> bool {
        use bfe_battle_ui::pause::{menu::{BUG_MESSAGE, BUG_NICKNAME}, PauseScreenState};
        matches!(self.pause_menu.top(), Some(PauseScreenState::BugReport { focus: BUG_MESSAGE | BUG_NICKNAME, .. }))
            && !self.bug.busy()
    }

    /// SEND was pressed on the bug report sheet since the last call.
    pub(super) fn take_bug_send(&mut self) -> bool {
        std::mem::take(&mut self.pause_menu.bug_send_triggered) > 0
    }

    /// Once a frame: takes a send's answer, returns to the pause menu when the thanks has
    /// stood, and forgets a failure's note when the sheet is left.
    pub(super) fn step_bug_report(&mut self) {
        let up = matches!(self.pause_menu.top(), Some(bfe_battle_ui::pause::PauseScreenState::BugReport { .. }));
        if self.bug.step() && up {
            self.pause_menu.leave_bug_report();
        }
        if self.bug_sheet_up && !up {
            self.bug.left();
        }
        self.bug_sheet_up = up;
        self.pause_menu.bug_busy = self.bug.busy();
    }

    pub(super) fn controller_context(&self) -> ControlContext {
        let receiver = self.authority.receiver();
        if self.authority.family() == GameFamily::Swbf1 {
            if receiver.in_aircraft() { return ControlContext::Starfighter; }
            if receiver.own.mount.is_some() || receiver.own.vehicle != 0. { return ControlContext::Vehicle; }
            return ControlContext::Infantry;
        }
        let classes = self.scene.online.as_ref().map_or(&[][..], |r| r.hud.class_meta.as_slice());
        swbf2_context(receiver, classes)
    }

    /// The player works a 2005 turret (not a Space chair or a vehicle's gun) that the battle
    /// turns by its class speeds: Instant Action always, online when the server's match names the
    /// turret aim record. The look stick then asks for a speed instead of moving the aim.
    pub(super) fn rate_turret(&self) -> bool {
        use bfe_presentation::network_layout::net_kind as k;
        use bfe_sim::wire::revisions::{Use, TURRET_AIM};
        if self.authority.family() != GameFamily::Swbf2 {
            return false;
        }
        let receiver = self.authority.receiver();
        let turret = receiver.own.mount.is_some() && receiver.own.mount_kind == k::TURRET
            && !receiver.in_space_chair() && !receiver.in_space_gunner();
        turret && match &self.authority {
            BattleAuthority::InstantAction { .. } => true,
            _ => receiver.swbf2_plan.as_ref().is_some_and(|plan| matches!(plan.of(TURRET_AIM), Use::Revision(_))),
        }
    }

    /// The 2005 turret the player mans, when the battle turns it by its class speeds: its top speed
    /// over its mouse gain (the Mouse Turn Assist's measure); none elsewhere.
    fn gunner_share(&self) -> Option<f64> {
        self.rate_turret().then(|| self.scene.online.as_ref()?.turrets.gunner_share).flatten()
    }

    /// The on-foot entry hint in an Instant Action space battle uses the mission's language.
    pub(super) fn craft_entry_pattern(&self) -> Option<&str> {
        if !self.scene.is_space || !matches!(self.authority, BattleAuthority::InstantAction { .. }) {
            return None;
        }
        super::text_language::table_words(&self.mission_screen.as_ref()?.screens.catalog, bfe_battle_ui::battle2::ENTER_VEHICLE)
    }

    pub(super) fn set_pad_captions(&mut self, captions: [&'static str; 3], hints: Vec<String>) {
        self.pad_takeoff = Some(captions[0]);
        self.scene.set_flight_hud_key(captions[0]);
        if let Some(live) = &mut self.mission_screen {
            screens::set_pad_captions(&mut live.screens, captions, hints);
        }
    }

    pub(super) fn restore_control_captions(&mut self, settings: &AppSettingsStore) {
        self.pad_takeoff = None;
        if let Some(live) = &mut self.mission_screen {
            screens::restore_key_captions(&mut live.screens, &settings.interface);
        }
        self.refresh_flight_caption(settings);
    }

    fn refresh_flight_caption(&mut self, settings: &AppSettingsStore) {
        let strings = self.scene.online.as_ref().map(|replicas| &replicas.hud.strings);
        let caption = super::control_strings::flight_caption(self.pad_takeoff, self.authority.family(), &settings.interface, |key| {
            strings?.get(&bfe_content::odf::fnv(key)).filter(|_| super::text_language::code() == "en").map(String::as_str)
        });
        self.scene.set_flight_hud_key(&caption);
    }

    fn sync_swbf2_context(&mut self) {
        if self.authority.family() != GameFamily::Swbf2 { return; }
        self.input.set_context(self.controller_context());
    }

    /// The hero offer's keys, the 2005 game's (Accept: Page Up or F1, Decline: Page Down or F2, as bound):
    /// Accept takes the hero: the soldier leaves the field without a death and the deployment screen opens
    /// with the hero's row picked (on that screen it picks the row again); Decline closes the offer for the
    /// player.
    fn hero_offer_keys(&mut self, accept: bool, decline: bool) {
        let receiver = match &mut self.authority {
            BattleAuthority::InstantAction { receiver, .. } => receiver,
            BattleAuthority::Online { client, .. } => &mut client.receiver,
        };
        let own = |taken: bool| {
            receiver.mission_view.as_deref().and_then(|o| {
                let (place, _) = o.local_character?;
                o.hero_offers.iter().find(|s| s.place == place && s.taken == taken).map(|s| (s.place, s.class.clone()))
            })
        };
        let (offer, taken) = (own(false), own(true));
        // A declined offer is forgotten when it ends, so a later one shows.
        if receiver.declined_offer.is_some() && receiver.declined_offer != offer {
            receiver.declined_offer = None;
        }
        let open = offer.clone().filter(|o| receiver.declined_offer.as_ref() != Some(o));
        let alive = receiver.own.alive;
        // Taken while playing: the deployment screen, once open, has the hero's row picked (the game's).
        if open.is_none() && taken.is_none() {
            self.hero_pick_pending = None;
        }
        let pick = if self.hero_pick_pending.is_some() && self.spawn_ctrl.is_open() {
            HeroKey::PickRow
        } else {
            hero_offer_key(open.is_some(), alive, self.spawn_ctrl.is_open(), accept, decline)
        };
        match pick {
            HeroKey::Nothing => {}
            HeroKey::Decline => {
                eprintln!("hero offer: declined");
                let place = open.as_ref().map(|(place, _)| *place);
                receiver.declined_offer = open;
                match &mut self.authority {
                    BattleAuthority::InstantAction { world, .. } => {
                        if let Some(place) = place {
                            world.send(WorldMessage::DeclineHero(place));
                        }
                    }
                    BattleAuthority::Online { client, .. } => {
                        let _ = client.decline_hero_offer();
                    }
                }
            }
            HeroKey::LeaveSoldier => {
                // The game's accept: the hero is the player's and the soldier leaves without a death; a server
                // without that answer is left the old way, through the respawn.
                eprintln!("hero offer: accepted; the soldier leaves for the deployment screen");
                let place = open.as_ref().map(|(place, _)| *place);
                match &mut self.authority {
                    BattleAuthority::InstantAction { world, .. } => {
                        if let Some(place) = place {
                            world.send(WorldMessage::AcceptHero(place));
                        }
                    }
                    BattleAuthority::Online { client, .. } => {
                        if !client.accept_hero_offer().unwrap_or(false) {
                            self.pause_menu.respawn_triggered += 1;
                        }
                    }
                }
                self.hero_pick_pending = open.as_ref().map(|(_, class)| class.clone());
            }
            HeroKey::PickRow => {
                let class = self.hero_pick_pending.clone().or(open.map(|(_, class)| class)).unwrap_or_default();
                let team = self.spawn_ctrl.model.team;
                if let Some(index) = self.spawn_port.roster(team).iter().position(|c| c.class_name == class) {
                    // Picked once the screen takes a choice (it may still be opening).
                    if self.spawn_ctrl.model.class_index == index || self.spawn_ctrl.model.select_class(&self.spawn_port, index) {
                        self.hero_pick_pending = None;
                    }
                }
            }
        }
    }

    /// The Enter/Use key at a command post (the 2005 game's rule, brought to 2004 battles as an addition):
    /// alive on foot with nothing to board, inside the capture region of a post his team holds and facing
    /// it, the deployment screen opens while he lives; the class picked there changes his unit where he
    /// stands, and closing the screen keeps his soldier.
    fn post_change_key(&mut self, pressed: bool, settings: &AppSettingsStore) {
        if !pressed || self.spawn_ctrl.is_open() || self.pause_menu.is_open || self.scene.spectator.is_some() {
            return;
        }
        let Some(post) = self.change_unit_post() else { return };
        eprintln!("post change: the deployment screen at {post}");
        self.spawn_port.changing_unit = true;
        self.sync_ports_cold(&settings.player.profile_name);
        self.spawn_ctrl.open(&mut self.spawn_port, OpenReason::Death, self.height);
        let _ = self.spawn_ctrl.model.select_post(&self.spawn_port, &post);
        self.screens.change.open(post);
    }

    /// The post the player may change unit at now, as his HUD reads the posts: none in a seat, by something
    /// to board (the key boards it first), while unsteady/incapacitated, or as a hero (whose class is on no roster).
    pub(crate) fn change_unit_post(&self) -> Option<String> {
        // Online 2005: only a server that takes the change (its match names POST_CHANGE). Online 2004: the change
        // is a spawn asked alive; a server without the rule ignores it.
        if let BattleAuthority::Online { client, .. } = &self.authority {
            if self.authority.family() == GameFamily::Swbf2 && !client.changes_unit_at_posts() {
                return None;
            }
        }
        let receiver = self.authority.receiver();
        let own = &receiver.own;
        let replicas = self.scene.online.as_ref()?;
        let held = replicas.animated.held(own.id as u32, own.generation as u32).is_some();
        if !receiver.own_steady_for_change(held) {
            return None;
        }
        let boarding = receiver.mission_view.as_deref().and_then(|o| o.enterable_mount).or_else(|| replicas.hud.enterable_mount());
        // A flag carrier changes no unit (the world refuses it the same way).
        if receiver.mission_view.as_deref().is_some_and(|o| o.carries_flag()) {
            return None;
        }
        let side = usize::from(own.team == 2);
        if boarding.is_some() || !self.spawn_port.class_registry_ids[side].contains(&own.class) {
            return None;
        }
        replicas.hud.change_unit_post(own.team, own.position, own.yaw, own.pitch).map(str::to_string)
    }

    /// Reason the world refused the last change of unit at a post, while the screen stays open.
    pub(crate) fn change_refused(&self) -> Option<&str> {
        self.screens.change.reason()
    }

    /// The page's line about a SPAWN the battle has not answered, or answered otherwise than picked (see
    /// `spawn_answer`).
    pub(crate) fn spawn_note(&self) -> Option<&str> {
        self.spawn_answer.note()
    }

    /// One frame of the wait for the battle's answer to SPAWN, read from the battle's records: a pick it did not
    /// take is said with its reason (a hero no longer his goes back to his last ordinary class, a lost post to his
    /// team's nearest), a pick it changed is shown as it holds it, and when no answer comes the pick is sent again.
    fn step_spawn_answer(&mut self, alive: bool, dt: f64) {
        let team = self.spawn_port.human.team;
        // The hero offered to him, kept by name after the offer ends.
        let own = self.own_hero_offer();
        self.spawn_answer.offered(own.as_ref().map(|(class, hero, taken, seconds)| (class.as_str(), hero.as_str(), (!*taken).then_some(*seconds))));
        let o = self.authority.receiver().mission_view.as_deref();
        // His team's tickets are no more than its soldiers alive (a 2005 battle's tickets; none in a mode
        // without them).
        let no_reinforcements = o.is_some_and(|o| {
            o.reinforcements.get(usize::from(team == 2)).copied().flatten().is_some_and(|tickets| {
                let living = o.bodies.iter().filter(|b| b.team == team && b.alive).count();
                i32::try_from(living).unwrap_or(i32::MAX) >= tickets
            })
        });
        let mut facts = spawn_answer::Facts {
            alive,
            open: self.spawn_ctrl.is_open() && self.scene.spectator.is_none(),
            browsing: self.spawn_wait.browsing,
            due: self.spawn_port.mission.deploy_due,
            no_reinforcements,
            over: self.authority.receiver().waiting_for_players.is_some(),
            ..Default::default()
        };
        if let (Some(o), Some(pick)) = (o, self.spawn_answer.pick()) {
            // The battle's record of him: chosen as which class.
            let me = o.local_character;
            facts.over |= o.score.outcome.is_some();
            facts.chosen = o.deploying;
            facts.class = me.and_then(|(slot, _)| o.roster.get(slot).copied().flatten()).and_then(|p| p.class);
            if self.spawn_answer.hero_pick() {
                if let Some((place, _)) = me {
                    (facts.hero, facts.hero_seconds) =
                        spawn_answer::hero_now(&o.hero_offers, &o.roster, place, &pick.class_name, pick.class_reg_id);
                }
            } else {
                let side = usize::from(pick.team == 2);
                facts.class_open = self.spawn_port.rosters[side]
                    .get(pick.class_idx)
                    .is_none_or(|row| row.class_name != pick.class_name || row.eligible);
                let mission = &self.spawn_port.mission;
                facts.class_points = mission.specialists[side].get(pick.class_idx).copied().flatten()
                    .is_none_or(|row| mission.personal_points >= row.points);
            }
            // The team he picked is the one the battle has him on (none yet before his first correction).
            let own = self.authority.receiver().own.team;
            facts.team_ours = own == 0 || own == pick.team;
            // A battle that hides its posts (Capture the Flag) places him itself.
            if !o.posts_hidden && !self.spawn_port.posts.is_empty() {
                // A different transport can occupy the old row after takeoff.
                facts.post_ours = self.spawn_port.post_ids.iter().position(|&id| id == usize::from(pick.post_reg_id))
                    .is_some_and(|index| self.spawn_port.post_open(pick.team, index));
                facts.any_post = (0..self.spawn_port.posts.len()).any(|i| self.spawn_port.post_open(pick.team, i));
            }
        }
        let held = self.spawn_answer.pick().cloned();
        match self.spawn_answer.frame(facts, dt) {
            spawn_answer::Act::Nothing => {}
            spawn_answer::Act::Resend(pick) => {
                eprintln!(
                    "spawn unanswered: {}; the pick is sent again (team={} class={} post={} times={})",
                    self.spawn_answer.note().unwrap_or_default(),
                    pick.team,
                    pick.class_name,
                    pick.post_name,
                    self.spawn_answer.resent,
                );
                self.spawn_port.pending_spawn = Some(pick);
                self.flush_spawn_requests();
            }
            spawn_answer::Act::FallBack(hero) => {
                // The hero pick is over: his last ordinary class, picked on the page and sent at the same post.
                let index = self.ordinary_index(hero.team);
                let Some(pick) = self.pick_of_class(hero.team, index, &hero) else { return };
                let _ = self.spawn_ctrl.model.select_class(&self.spawn_port, index);
                let name = self.spawn_port.rosters[usize::from(hero.team == 2)].get(index).map(|row| row.display_name.clone());
                self.spawn_answer.instead(name);
                eprintln!("spawn hero answer: {}; {} sent instead of {}", self.spawn_answer.note().unwrap_or_default(),
                    pick.class_name, hero.class_name);
                self.spawn_port.pending_spawn = Some(pick);
                self.flush_spawn_requests();
            }
            spawn_answer::Act::Follow(class) => {
                // The battle holds him as another class now: the page shows that one picked.
                let Some(held) = held else { return };
                let side = usize::from(held.team == 2);
                let Some(index) = self.spawn_port.class_registry_ids[side].iter().position(|&id| id == usize::from(class)) else { return };
                let Some(pick) = self.pick_of_class(held.team, index, &held) else { return };
                let _ = self.spawn_ctrl.model.select_class(&self.spawn_port, index);
                let name = self.spawn_port.rosters[side].get(index).map(|row| row.display_name.clone());
                self.spawn_answer.instead(name);
                eprintln!("spawn answer: {}; the battle holds {} for {}", self.spawn_answer.note().unwrap_or_default(),
                    pick.class_name, held.class_name);
                self.held_pick = Some(pick.clone());
                self.spawn_answer.adopt(pick);
            }
            spawn_answer::Act::Repost(lost) => {
                // The post he picked was lost: his team's nearest post to it.
                let from = lost.post_position;
                let distance = |p: [f64; 3]| (p[0] - from[0]).powi(2) + (p[2] - from[2]).powi(2);
                let Some(index) = (0..self.spawn_port.posts.len())
                    .filter(|&i| self.spawn_port.post_open(lost.team, i))
                    .min_by(|&a, &b| distance(self.spawn_port.posts[a].position).total_cmp(&distance(self.spawn_port.posts[b].position)))
                else {
                    return;
                };
                let post = &self.spawn_port.posts[index];
                let name = post.name.clone();
                let shown = Some(post.display_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "the nearest command post".into());
                let pick = PendingSpawnChoice {
                    post_position: post.position,
                    post_reg_id: self.spawn_port.post_ids.get(index).and_then(|&id| u16::try_from(id).ok()).unwrap_or(lost.post_reg_id),
                    post_name: name.clone(),
                    ..lost
                };
                let _ = self.spawn_ctrl.model.select_post(&self.spawn_port, &name);
                self.spawn_answer.instead(Some(shown));
                eprintln!("spawn answer: {}; sent again at {}", self.spawn_answer.note().unwrap_or_default(), pick.post_name);
                self.spawn_port.pending_spawn = Some(pick);
                self.flush_spawn_requests();
            }
        }
    }

    /// Before a 2005 player first stands the battle's music (and voice-over) is the team the
    /// spawn screen has picked, from the first note: the world's record of the player's team only
    /// follows at the deploy. See [`music_team`].
    fn sync_music_team(&mut self) {
        let alive = self.authority.receiver().own.alive;
        let page = self.spawn_ctrl.model.team;
        let screen = (self.spawn_ctrl.is_open() && matches!(page, 1 | 2)).then_some(page);
        // A spectator chooses no team: the world's record (if any) as before.
        let swbf2 = self.authority.family() == GameFamily::Swbf2 && self.scene.spectator.is_none();
        let deployed = self.player_spawns > 0;
        let Some(online) = self.scene.online.as_mut() else { return };
        let choosing = &mut online.sound.choosing_team;
        *choosing = if swbf2 { music_team(*choosing, screen, deployed, alive) } else { None };
    }

    fn sync_swbf2_sprint(&mut self) {
        if self.authority.family() != GameFamily::Swbf2 { return; }
        let predicted = match &self.authority {
            BattleAuthority::Online { client, .. } if client.replay.ahead() => {
                client
                    .replay
                    .swbf2_state()
                    .map(|s| (s.sprint_time.is_some(), s.exhausted))
            }
            _ => None,
        };
        let receiver = self.authority.receiver();
        let own = &receiver.own;
        let (sprinting, exhausted) = receiver
            .infantry
            .map(|sample| (sample.sprint, sample.exhausted))
            .or(predicted)
            .or_else(|| {
                receiver
                    .swbf2_display(own.id as u32, own.generation as u32)
                    .map(|display| (display.sprint, display.exhausted))
            })
            .unwrap_or((false, false));
        self.input.sync_swbf2_sprint(own.alive, sprinting, exhausted);
    }

    fn live_turret_input(&self, active_gameplay: bool) -> bool {
        active_gameplay && self.playback.is_none() && self.input.context() == Some(ControlContext::Turret)
    }

    fn take_step_command(
        &mut self,
        generation: u32,
        active_gameplay: bool,
        settings: &AppSettingsStore,
    ) -> (ClientCommand, ClientLook, ClientFlightCommand, ViewActions, Option<[f64; 2]>, crate::input::Swbf2Actions) {
        self.sync_swbf2_context();
        #[cfg(feature = "host-stills")]
        stills_aim::step(self, settings);
        self.sync_swbf2_sprint();
        self.input_tick = self.input_tick.wrapping_add(1);
        // The transport revision can consume the resolved 2005 actions at this boundary.
        let scale = settings.interface.mouse_scale();
        let invert = settings.player.shell.invert_y;
        let (mut commands, actions) = if self.spawn_ctrl.is_open() && !self.pause_menu.is_open && !self.chat.is_open() && !self.any_board_open() {
            self.input.sample_deployment(self.input_tick, generation, self.aspect, scale, invert)
        } else {
            self.input.sample_battle(self.input_tick, generation, active_gameplay, self.aspect, scale, invert)
        };
        // A gunner steers his rocket with the controls that aim the gun, so the
        // seat keeps its bindings (and the pad its look stick). The turret has no
        // boost of its own: the pilot's hold goes beside them, in every battle,
        // for the world to apply to that seat's rocket.
        if active_gameplay && self.authority.receiver().in_space_gunner()
            && self.input.context() == Some(ControlContext::Turret)
        {
            self.input.gunner_boost(&mut commands.2);
        }
        // Modern flight mouse: in a pilot's seat the mouse moves a cursor the craft turns toward, sent as a stick.
        let receiver = self.authority.receiver();
        let own = &receiver.own;
        let pilot = settings.interface.get_string("flightMouseStyle") == "modern" && own.alive
            && (own.flight.is_some() || receiver.in_space_pilot())
            && self.playback.is_none() && self.scene.spectator.is_none();
        let life = pilot.then_some([receiver.epoch, own.id, own.generation]);
        let (_, look, flight, _) = &mut commands;
        self.mouse_aim.step(life, active_gameplay, settings.interface.get_f64("flightCursorBounds"), flight, look);
        // A 2005 turret turned by its class speeds: the gunner's Mouse Turn Assist shapes the
        // mouse the gunner sends (their own input; the battle turns the turret as for any mouse).
        // Only while the battle has the input: chat, the pause menu, the scoreboard or another
        // window stops a run-on at once (the still mouse there is not a pointer resting at an edge).
        let turret = if active_gameplay {
            self.gunner_share().map(|share| (settings.interface.get_bool("turretTurnAssist"), share))
        } else {
            None
        };
        let (command, look, ..) = &mut commands;
        self.turn_assist.step(look, command.mouse_scale, turret);
        // Apply the sight once, after assist and before local and online delivery
        // split. Pending commands retain the sensitivity they were sampled with.
        if self.live_turret_input(active_gameplay) {
            use crate::online::cameras::Turning;
            let turning = if self.authority.receiver().in_space_chair() {
                Turning::Chair
            } else if self.rate_turret() {
                Turning::Rates
            } else {
                Turning::Servo
            };
            if let Some(online) = &mut self.scene.online {
                online.cameras.turret_input(&mut commands, &actions, turning);
            }
        }
        let (command, look, flight, view) = commands;
        let mouse = if active_gameplay { self.input.controller.mouse_before_stick } else { None };
        (command, look, flight, view, mouse, actions)
    }

    fn controller_assist(&self) -> Option<(crate::input::controller::assist::Assist, u32)> {
        let pad = &self.input.controller;
        if !pad.tuning.assist || !matches!(pad.seat, Some((_, ControlContext::Infantry | ControlContext::Jedi))) { return None; }
        let (receiver, replay, local) = match &self.authority {
            BattleAuthority::InstantAction { receiver, replay, .. } => (&**receiver, &**replay, true),
            BattleAuthority::Online { client, .. } if client.pad_aim_assist => (&*client.receiver, &*client.replay, false),
            _ => return None,
        };
        let resources = self.scene.online.as_ref()?;
        if receiver.control_family == GameFamily::Swbf2 && receiver.own.remote.is_some() {
            // The soldier's muzzle and aim ray stay with him while he pilots.
            return None;
        }
        let (enemy, target) = resources.hud.controller_enemy()?;
        let (origin, facing) = resources.aim_ray(receiver, replay)?;
        receiver.record(enemy.kind, f64::from(enemy.key.0), f64::from(enemy.key.1))?;
        let assist = crate::input::controller::assist::Assist::for_target(origin, facing, target, pad.moving(), local)?;
        resources.shot_aim.borrow().clear_to_unit(origin, target, receiver.own.id as u32, enemy.key.0).then_some((assist, enemy.key.0))
    }

    /// An Instant Action 2005 battle's end: the local player's medals join his profile's career,
    /// once, at the earliest End frame that shows his row with a medal (medals stop counting when the
    /// boards freeze, before End); a failed write is tried again. A network battle's medals never
    /// join (the game's network battles keep no career).
    fn record_career(&mut self, settings: &mut AppSettingsStore) {
        use super::settings::CareerRecord;
        if matches!(self.career, CareerRecord::Saved | CareerRecord::Assisted)
            || self.playback.is_some()
            || self.scoreboard_ctrl.model.state != BoardState::End
            || self.authority.family() != bfe_family::GameFamily::Swbf2
            || !matches!(&self.authority, BattleAuthority::InstantAction { world, .. } if !world.is_playback())
        {
            return;
        }
        let medals = self.scoreboard_port.inner.characters.iter().find(|c| c.local).map(|c| c.tally.medals);
        let mut career = settings.player.swbf2_career;
        self.career.step(medals, &mut career, |kept| {
            settings.player.swbf2_career = kept;
            settings.save_player()
        });
        settings.player.swbf2_career = career;
    }

    /// Keeps the view on foot, however it was changed, for the next battle.
    fn remember_view(&mut self, settings: &mut AppSettingsStore) {
        let first = match &self.authority {
            BattleAuthority::InstantAction { camera, .. } => camera.ground_perspective(),
            BattleAuthority::Online { client, .. } => client.camera.ground_perspective(),
        };
        if self.playback.is_some() || self.scene.spectator.is_some() || first == settings.player.ground_first_person.unwrap_or(false) {
            return;
        }
        settings.player.ground_first_person = Some(first);
        // Nothing else changed, so the battle need not take every setting again.
        let current = self.settings_revision == settings.interface.revision;
        if let Err(error) = settings.save_player() {
            eprintln!("Could not keep the view for the next battle: {error}");
        }
        if current {
            self.settings_revision = settings.interface.revision;
        }
    }

    /// Steps the battle simulation/network client and renders one complete frame into
    /// `self.scene.canvas.framebuffer`.
    ///
    /// ## Six-Stage Per-Frame Battle Pipeline
    /// 1. **Spawn Request Flush**: Forwards any pending `SPAWN` or `RESPAWN` action to
    ///    the local `WorldThread` or `OnlineClient`.
    /// 2. **Overlay Transition Check**: Inspects `PauseMenu` (`ExitToWindows`, `RestartMission`,
    ///    `QuitToMainMenu`, `LeaveOnline`) and `ScoreboardPort::done_triggered` (`NextPlaylistBattle`).
    /// 3. **Simulation / Network Step & Camera Interpolation**:
    ///    - Accumulates `dt` into 60 Hz `STEP` (`1/60 s`) increments and samples up to 8
    ///      [`ClientCommand`] steps via [`Self::take_step_command`].
    ///    - In `InstantAction`, drains non-blocking `Publication` frames from `WorldThread`,
    ///      sends `WorldMessage::Step`, steps client-side `Replay`, updates `MapCamera`,
    ///      and calls `scene.present_network`.
    ///    - In `Online`, calls `client.receive`, `client.step`, `client.present`, `client.send`,
    ///      and `scene.online_frame`.
    /// 4. **Life/Death & Match-Over Transitions**: Closes the spawn screen upon first spawn,
    ///    re-opens the spawn screen (`OpenReason::Death`) upon death, and synchronizes
    ///    ports when `game_over` becomes `true`.
    /// 5. **HUD & Battle UI Batch Assembly**: Builds either the active 2D overlay batch
    ///    ([`Self::update_and_build_overlays`]) or the live combat HUD (`hud_model_update` +
    ///    `hud_model.build(0)`), then synchronizes vertex ranges via `bridge.hud_sync_batch`.
    /// 6. **Unified 3D + HUD Draw & Allocation Accounting**: Invokes `scene.draw(&view)`
    ///    and records steady-state render-thread heap allocations after warmup.

    pub(crate) fn step_and_draw(
        &mut self,
        graphics: &crate::graphics::Context,
        dt: f64,
        focused: bool,
        hidden: bool,
        settings: &mut AppSettingsStore,
        _audio_router: &SharedAudioRouter,
    ) -> Result<Option<BattleTransition>, String> {
        if let Some(playback) = &mut self.playback {
            if playback.leave { return Ok(Some(BattleTransition::QuitToMainMenu)); }
            if let Some(error)=playback.error.take(){return Err(error);}
        }
        // A text preference can change independently of the input revision.
        if self.scene.bridge.hud_model.refresh_captions() {
            if let BattleAuthority::Online { client, .. } = &mut self.authority {
                if let Some(next) = client.receiver.next_match.as_mut() { next.refresh_language(); }
            }
            for line in &mut self.chat.log.messages {
                crate::online::chat::relabel(line);
            }
            if let Some(online) = self.scene.online.as_mut() {
                online.hud.refresh_keys(&mut self.scene.bridge);
                if let Some(live) = &mut self.mission_screen {
                    live.refresh_language(&online.hud);
                    live.apply_bindings(&settings.interface);
                }
            }
            self.spawn_answer.render();
        }
        let elapsed_dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.frame_seconds += elapsed_dt;
        let frame_timer=self.scene.bridge.r.core.profile.clock();
        self.scene.resolution_frame_begin();
        let dt = dt.clamp(0.0, 0.1);
        self.record_career(settings);
        self.remember_view(settings);
        self.pause_page.save(settings);
        if settings.take_hint_reset() {
            if let Some(screen) = &mut self.mission_screen {
                screen.restart_hints();
            }
        }
        // A paused frame can cache its backdrop before the next input tick.
        // Apply the revision that will key the cache before drawing it.
        self.sync_input_settings(settings);
        self.elapsed_s += elapsed_dt;

        if std::mem::take(&mut self.switch_role) {
            if let Some(mut launch) = self.online_launch().cloned() {
                launch.spectate = !launch.spectate;
                return Ok(Some(BattleTransition::NextOnlineBattle { launch }));
            }
        }
        if std::mem::take(&mut self.leave_requested) {
            return Ok(Some(BattleTransition::LeaveOnline { reason: None }));
        }
        if let BattleAuthority::Online { client, .. } = &mut self.authority {
            client.poll_rotation();
            self.scoreboard_port.next_ready = client.rotation_ready;
            self.scoreboard_port.next_foot.update(client.receiver.next_match.as_ref(), client.endpoint.now());
        }

        self.step_free_camera(focused);
        self.step_fake_console(focused);
        let free_camera = self.free_camera_active();
        let paused = self.pause_menu.is_open || free_camera;

        // Controllers queue interface cues independently of the scene. Drain
        // them before the next audio frame, including scoreboard DONE/idle.
        let ui_sounds_queued = !self.scoreboard_ctrl.sounds.is_empty();
        if let Some(replicas) = &mut self.scene.online {
            for name in self.scoreboard_ctrl.sounds.drain(..) {
                replicas.sound.interface(name);
            }
            for name in self.pause_menu.sounds.drain(..) {
                replicas.sound.interface(name);
            }
            for sound in self.spawn_ctrl.sounds.drain(..) {
                let name = match sound {
                    bfe_battle_ui::spawn::SpawnSound::SpawnPointChange => "SpawnDisplaySpawnPointChange",
                    bfe_battle_ui::spawn::SpawnSound::SpawnPointAccept => "SpawnDisplaySpawnPointAccept",
                };
                replicas.sound.interface(name);
            }
            // The Enhanced spawn wave count's last three seconds: the spawn display's own tick.
            if self.spawn_port.mission.count.take_tick() {
                replicas.sound.interface("SpawnDisplaySpawnPointChange");
            }
            replicas.sound.set_paused(paused);
            replicas.sound.set_board_open(self.scoreboard_ctrl.model.is_open());
        }

        // 1. Flush any pending spawn/respawn requests from UI interactions.
        self.flush_spawn_requests();

        // 2. Check pause/leave/restart triggers from PauseMenu and ScoreboardController.
        if self.pause_menu.window_close_triggered > 0 {
            self.pause_menu.window_close_triggered = 0;
            return Ok(Some(BattleTransition::ExitToWindows));
        }
        if self.pause_menu.custom_restart_triggered > 0 {
            self.pause_menu.custom_restart_triggered = 0;
            if let BattleAuthority::InstantAction {
                request,
                playlist_index,
                ..
            } = &self.authority
            {
                return Ok(Some(BattleTransition::RestartMission {
                    request: request.clone(),
                    playlist_index: *playlist_index,
                }));
            }
        }
        if self.pause_menu.respawn_triggered > 0 {
            self.pause_menu.respawn_triggered = 0;
            match &mut self.authority {
                BattleAuthority::InstantAction { world, .. } => {
                    world.send(WorldMessage::Respawn);
                }
                BattleAuthority::Online { client, .. } => {
                    client.sender.request_suicide(&client.receiver);
                }
            }
        }
        if let Some(leaving) = self.pause_menu.leaving.take() {
            if leaving.why == "restart" {
                if let BattleAuthority::InstantAction {
                    request,
                    playlist_index,
                    ..
                } = &self.authority
                {
                    return Ok(Some(BattleTransition::RestartMission {
                        request: request.clone(),
                        playlist_index: *playlist_index,
                    }));
                }
            }
            return match &self.authority {
                BattleAuthority::InstantAction { .. } => Ok(Some(BattleTransition::QuitToMainMenu)),
                BattleAuthority::Online { .. } => {
                    Ok(Some(BattleTransition::LeaveOnline { reason: None }))
                }
            };
        }
        // NetworkSession.scheduleRotation navigates as soon as the announced
        // match passes its readiness probe. DONE and the idle scoreboard clock
        // must not gate a server restart or a notification preceding game-over.
        if let BattleAuthority::Online { client, launch, .. } = &self.authority {
            if client.rotation_ready {
                let launch = next_online_launch(launch, client.receiver.next_match.as_ref());
                if !self.rotation_told {
                    eprintln!("online match ready: map={} side={}", launch.map, launch.side);
                }
                self.rotation_told = true;
                return Ok(Some(BattleTransition::NextOnlineBattle { launch }));
            }
        }
        // Let DONE's queued exit cue reach an audio frame before loading
        // detaches the old battle mixer.
        if self.scoreboard_port.done_triggered && !ui_sounds_queued {
            self.scoreboard_port.done_triggered = false;
            return match &mut self.authority {
                BattleAuthority::InstantAction {
                    request,
                    playlist_index,
                    ..
                } => {
                    // The authority keeps its explicit active index for mission
                    // restarts. Feed that index to the shared nextUrl rules so
                    // the final entry wraps, and random playlists reshuffle.
                    let mut current = request.clone();
                    if let Some(playlist) = &mut current.playlist {
                        playlist.round = *playlist_index;
                    }
                    let seed = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default().as_nanos() as u32;
                    let mut random = jsrt::ClassicRandom::from_state(seed);
                    Ok(Some(BattleTransition::NextPlaylistBattle {
                        request: advance_instant_action_request(
                            &current,
                            || random.next_f64(),
                            || fresh_instant_action_seed(current.seed),
                        ),
                    }))
                },
                BattleAuthority::Online { client, .. } => {
                    client.ready_for_next();
                    Ok(None)
                }
            };
        }

        let ui_captures_input = self.mission_overlay() || self.spawn_ctrl.is_open()
            || self.scoreboard_ctrl.model.is_open()
            || self.pause_menu.is_open
            || self.chat.is_open();
        let active_gameplay = focused && !ui_captures_input && self.scene.spectator.is_none();
        // Align render-thread steady allocation accounting with the 45-frame combat
        // warm-up window (`phase_frames == 45` in `script.rs`) so initial spawn and
        // welcome-snapshot presentation warm-up completes before steady counting starts.
        // The cameras are admitted with the scene, after the settings were first read.
        if let Some(online) = &mut self.scene.online {
            online.first_person.pause_steps = paused || self.playback.as_ref().is_some_and(|p| p.paused);
            online.cameras.death_classic = self.death_classic;
            online.cameras.foot_classic = self.foot_classic;
            online.cameras.lens = self.lens;
            online.cameras.weapon_scales = self.weapon_scales;
            if let Some(fleet) = &mut online.space_fleet {
                fleet.lens = self.lens;
            }
        }
        let measure_steady = !self.is_overlay_open() && self.steady_frames >= 45;

                //
        // The render loop runs at display refresh rate while simulation and network
        // input ticks run at a fixed 60 Hz (`STEP = 1.0 / 60.0` seconds).
        // We accumulate `dt` (clamped to `0.25s` max catch-up), consume up to 8
        // discrete 60 Hz steps per rendered frame (the client's input clock
        // takes as many: a slow frame sends a command for every tick it spans), and use the residual fraction
        // `alpha_interp = (input_accumulator / STEP)` to smoothly interpolate the
        // 3D camera between the previous and current 60 Hz simulation states.
        // 3. Pump publications / packets, step input, and compute camera View.
        let pace = match &self.authority {
            BattleAuthority::InstantAction { sender, .. } => sender.pace(),
            BattleAuthority::Online { client, .. } => client.sender.pace(),
        };
        self.input_accumulator = (self.input_accumulator + dt * pace).min(0.25);
        let mut steps = 0usize;
        while self.input_accumulator >= STEP && steps < MAX_FRAME_STEPS {
            self.input_accumulator -= STEP;
            steps += 1;
        }
        if steps == MAX_FRAME_STEPS && matches!(self.authority, BattleAuthority::InstantAction { .. }) {
            // The local world has run the rest of a long stall already.
            self.input_accumulator %= STEP;
        }
        let alpha_interp = (self.input_accumulator / STEP).clamp(0.0, 1.0);

        let (generation, flight_mode) = match &self.authority {
            BattleAuthority::InstantAction { receiver, .. } => {
                (receiver.own.generation as u32, receiver.uses_flight_controls())
            }
            BattleAuthority::Online { client, .. } => {
                (client.generation(), client.receiver.uses_flight_controls())
            }
        };
        if self.authority.family() == GameFamily::Swbf1 {
            self.input.device.flight_mode = flight_mode;
        } else {
            self.sync_swbf2_context();
        }
        let mut step_cmds: [Option<(
            ClientCommand,
            ClientLook,
            ClientFlightCommand,
            ViewActions,
            Option<[f64; 2]>,
            crate::input::Swbf2Actions,
        )>; MAX_FRAME_STEPS] = std::array::from_fn(|_| None);
        let assist = (active_gameplay && steps > 0).then(|| self.controller_assist()).flatten();
        self.input.controller.assist = assist.map(|(a, _)| a).unwrap_or_default();
        let pad_shot = assist.filter(|_| self.input.controller_primary_only()).and_then(|(a, id)| Some((a.target?, id)));
        for slot in step_cmds.iter_mut().take(steps) {
            *slot = Some(self.take_step_command(generation, active_gameplay, settings));
        }
        // Mouse motion those steps did not take (a frame between two ticks,
        // which is most frames above 60 a second): the view turns by it in
        // this frame, and the next step's command carries the same counts.
        let mut loose = if active_gameplay { self.input.device.loose_look() } else { ClientLook::default() };
        // A flyer's aim cursor takes the mouse with each step, so nothing turns between two of them.
        if self.mouse_aim.holds_mouse() {
            loose = ClientLook::default();
        }
        self.scene.bridge.hud_model.mouse_cursor = self.mouse_aim.cursor().filter(|_| active_gameplay);
        let (mouse_scale, invert_mouse) = (settings.interface.mouse_scale(), settings.player.shell.invert_y);
        if let Some(share) = self.gunner_share() {
            crate::input::TurnAssist::shape(&mut loose, mouse_scale, settings.interface.get_bool("turretTurnAssist"), share);
        }
        if self.live_turret_input(active_gameplay) {
            if let Some(online) = &self.scene.online {
                online.cameras.turret_look(&mut loose);
            }
        }
        for (_, _, _, actions, ..) in step_cmds.iter().flatten() {
            if actions.map {
                if let Some(screen) = &mut self.mission_screen {
                    screen.screens.toggle_map();
                } else {
                    self.scene.bridge.hud_model_observe(
                        bfe_render::hud_model::layout::HudCommand::TOGGLE_MAP,
                        0.0, 0.0, 0.0, 0.0,
                    );
                }
            }
            if actions.stats {
                let next = !settings.interface.get_bool("showStats");
                settings.keep_toggle("showStats", next);
                self.settings_revision = settings.interface.revision;
            }
        }
        let (accept, decline) = step_cmds.iter().flatten().fold((false, false), |(a, d), (.., keys)| (a || keys.accept, d || keys.decline));
        self.hero_offer_keys(accept, decline);
        let used = step_cmds.iter().flatten().any(|(cmd, ..)| cmd.actions & (1 << crate::generated_input::ClientAction::Use as u8) != 0);
        self.post_change_key(used, settings);

        let receive_timer=self.scene.bridge.r.core.profile.clock();
        let hitch_receive=bfe_render::hitch::span("battle receive and present");
        let mut view: View = match &mut self.authority {
            BattleAuthority::InstantAction {
                world,
                receiver,
                sender,
                replay,
                camera,
                now_ms,
                ..
            } => {
                // Drain non-blocking publications from `"bfe-world-60hz"`, forward input steps,
                // run client-side prediction replay, and interpolate the 3D camera.
                // A stopped world's clock stops with it, or its tick estimate
                // would run ahead of it for a second after it resumes.
                // Stopped means the pause menu, its free camera or a
                // hidden window. An unfocused window's world plays on and
                // must keep getting commands (empty ones: input is shut).
                // A decided 2005 battle goes on under its end display; it stops once the statistics show.
                let result_shown = self.playback.is_none() && self.mission_screen.as_ref().and_then(|s| s.end_shown()).is_some_and(|end| end.stats_due());
                let halted = paused || hidden || result_shown;
                // A paused observer alone keeps the display delta for flight.
                let local_dt = if free_camera { 0. } else { dt };
                let (battle_dt, playout_dt) = self.playback.as_ref().map_or((local_dt, local_dt), |p| {
                    super::replays::playback_deltas(
                        dt, p.quarters, halted || p.paused || p.seek.is_some(),
                        world.latest_tick() >= f64::from(p.duration),
                    )
                });
                if !halted {
                    *now_ms += battle_dt * 1000.0;
                }
                world.set_paused(paused || result_shown);
                // As the client's local world thread: a battle without the window's
                // focus plays on (a released mouse opens the pause menu, which
                // freezes it); only a hidden window suspends it.
                world.set_suspended(hidden);
                world.set_friendly_fire(settings.interface.get_bool("friendlyFire"));
                if let Some(stream)=world.stream.as_mut().filter(|s|s.seeking) {
                    stream.seeking=false;
                    let replicas=self.scene.online.as_ref().ok_or("Missing replay scene.")?;
                    let mut fresh=Box::new(Receiver::with_bounds(replicas.descriptor.clone(),replicas.wire_bounds));
                    fresh.control_family=receiver.control_family;
                    stream.configure(&mut fresh,replay,replicas.wire_bounds)?;
                    *receiver=fresh;*now_ms=0.;
                }
                let seeking=if let Some(playback)=&mut self.playback {
                    playback.poll_seek(world,receiver,&mut self.seek_receiver,now_ms)?
                } else {false};
                let life = [receiver.epoch, receiver.own.id, receiver.own.generation];
                if !seeking {self.scene.infantry.poll(world, receiver, *now_ms)?;}

                if self.frames == 60 {
                    eprintln!("local HUD publications: focused={} welcomed={} packets={} corrections={} alive={} active={} visible={}",
                        focused, receiver.welcomed, receiver.packets, receiver.corrections, receiver.own.alive,
                        receiver.active().count(), self.scene.online.as_ref().map_or(0, |r| r.visible));
                }
                sender.feedback(receiver);
                sender.local_lateness(world.command_counts()[2]);
                receiver.clock.advance(playout_dt).map_err(str::to_string)?;

                camera.set_flight_mode(receiver.uses_flight_controls());
                // The fraction `drawn_alpha` gives any frame that sends a command.
                let drawn = self.stopped_alpha.unwrap_or(alpha_interp);
                let looks = step_cmds.iter_mut().flatten().map(|(_, look, _, _, mouse, _)| (look, *mouse));
                take_local_stick(&mut self.stick_turn, receiver, life, looks, drawn);
                let mut held_now = 0;
                for (mut cmd, look, flight, actions, _, extra) in step_cmds.into_iter().flatten() {
                    if actions.perspective && camera.toggle_perspective() && receiver.uses_flight_controls() {
                        settings.keep_toggle("flightFirstPerson", camera.first_person);
                    }
                    // A stopped world takes one more command, the empty one
                    // that lets go of the held keys, and then none until it runs:
                    // commands stamped while it stands still would all be early.
                    if halted && self.keys_released {
                        continue;
                    }
                    self.keys_released = halted;
                    if self.scene.spectator.is_some() && !free_camera { continue; }
                    cmd.first_person = Some(camera.effective_first_person());
                    // A 2005 driver's latched boost rides the command as the sprint hold, as it does online.
                    if receiver.control_family == GameFamily::Swbf2 && extra.boost {
                        cmd.held |= 1 << bfe_sim::gen::ClientHeld::Sprint as u8;
                    }
                    trace_input(&cmd, &flight, &look, self.input.context(), receiver);
                    // A Space battle's pilot controls ride beside the command to the Space seat driver.
                    let pilot_controls = (receiver.control_family == GameFamily::Swbf2 && receiver.space.is_some())
                        .then(|| crate::local::space::controls(&cmd, &look, &flight,
                            crate::local::space::SeatHeld { eject: extra.use_held, lock: extra.target_lock_held }));
                    let infantry_controls = (receiver.control_family == GameFamily::Swbf2).then_some(bfe_sim::units::infantry::Controls {
                        sprint: extra.sprint, roll: extra.roll || extra.roll_held, block: extra.block, block_pressed: extra.block_pressed,
                        melee_held: extra.melee_held, melee_pressed: extra.melee_pressed,
                        offhand_pressed: extra.offhand_pressed,
                        lock_pressed: extra.target_lock, lock_held: extra.target_lock_held,
                        hold_to_block: settings.player.swbf2_hold_to_block.unwrap_or(false),
                    });
                    sender.local_next_tick(world.latest_tick() + 1.);
                    sender.tick_with_infantry(&cmd, &look, &flight, infantry_controls, receiver, 0.0, *now_ms);
                    // The world takes each command at the tick the sender stamped
                    // it for and acknowledges its sequence; prediction replays the
                    // same stamps, so the two agree.
                    cmd.sequence = sender.command_sequence();
                    cmd.tick = sender.command_tick();
                    self.commands_sent += 1;
                    held_now = cmd.held;
                    let fire_aim = pad_shot.and_then(|(point, id)| {
                        if cmd.secondary_count != 0 || cmd.held & (1 << crate::generated_input::ClientHeld::Secondary as u8) != 0 { return None; }
                        let scene = sender.aim_scene.as_ref()?.borrow();
                        scene.controller_round(&receiver.own, sender.yaw, sender.pitch, sender.fire_aim?, point, id)
                    }).or(sender.fire_aim);
                    world.send(WorldMessage::Step {
                        infantry: infantry_controls,
                        pilot: pilot_controls,
                        command: cmd,
                        look,
                        flight,
                        view_tick: crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest),
                        fire_aim,
                        flight_mode: receiver.uses_flight_controls(),
                    });
                }
                if !halted {
                    self.keys_released = false;
                }
                let alpha_interp = drawn_alpha(&mut self.stopped_alpha, self.keys_released, alpha_interp, &mut self.input_accumulator);
                // Once a second: what became of the player's commands. "sent"
                // against the world's "taken", "refused" and "late", the keys
                // of the newest one, and everything that can shut input off.
                if self.elapsed_s - self.input_logged_s >= 1. {
                    self.input_logged_s = self.elapsed_s;
                    let [taken, refused, late] = world.command_counts();
                    eprintln!("battle input: sent={} taken={taken} refused={refused} late={late} extra={} worldTick={} stamp={} sequence={} applied={} held={held_now:#x} alive={} generation={} focused={focused} hidden={hidden} paused={} suspended={} halted={halted} spawnScreen={} scoreboard={} chat={} steps={steps} position={:?}",
                        self.commands_sent, sender.extra_lead(), world.latest_tick(), sender.command_tick(), sender.command_sequence(), receiver.corrected_sequence,
                        receiver.own.alive, receiver.own.generation, world.is_paused(), world.is_suspended(),
                        self.spawn_ctrl.is_open(), self.scoreboard_ctrl.model.is_open(), self.chat.is_open(), receiver.own.position);
                }

                let mut own = receiver.own;
                let [x, y] = self.stick_turn.loose(alpha_interp);
                loose.x += x;
                loose.y += y;
                sender.set_loose(&loose, mouse_scale, invert_mouse, alpha_interp);
                present_local_view(receiver, sender, replay, local_dt);
                own.zoom = replay.display_zoom(&receiver.own);
                crate::app::trace_own_aim(receiver, sender, replay);
                if let Some(hull) = &replay.fleet.state {
                    let offset = replay.fleet.offset();
                    own.position = std::array::from_fn(|i| hull.position[i] + offset[i]);
                }
                if replay.fleet.identity.is_some() {
                    sender.yaw = replay.fleet.aim[0];
                    sender.pitch = replay.fleet.aim[1];
                }
                replay.follow(receiver, sender, &mut own, local_dt);
                // The observer writes its matrices into a copy. The next player
                // frame starts with the same chase/eye view as before the pause.
                let mut detached = free_camera.then(|| camera.as_ref().clone());
                let camera = detached.as_mut().unwrap_or(camera);
                if receiver.corrections != 0 {
                    let pos =
                        three::Vector3::new(own.position[0], own.position[1], own.position[2]);
                    let aim = AimView {
                        position: pos,
                        feet: pos,
                        yaw: sender.yaw,
                        pitch: sender.pitch,
                        posture: own.posture,
                        air: own.air != 0,
                        zoom: own.zoom,
                        ..Default::default()
                    }
                    .sample::<V8>();
                    camera.follow([aim.eye.x, aim.eye.y, aim.eye.z], sender.yaw, sender.pitch, local_dt);
                }
                camera.present(alpha_interp);
                if free_camera {
                    self.scene.place_free_camera(camera, receiver.own.class, dt);
                }
                self.scene.bridge.r.core.profile.cpu("receive/predict",receive_timer);
                self.scene.begin_headset_frame(graphics, camera.snapshot());
                self.scene
                    .present_network_timed(receiver, replay, &sender.history, camera, battle_dt, dt);
                super::bench::observe_tows(receiver);
                receiver.publications.clear();
                *camera.snapshot()
            }
            BattleAuthority::Online { client, .. } => {
                // Receive network packets, step client prediction, send input datagrams,
                // and present the interpolated online scene.
                if let Err(err) = client.receive(dt) {
                    return Ok(Some(BattleTransition::LeaveOnline { reason: Some(err) }));
                }
                if client.sits_out() {
                    return Ok(Some(BattleTransition::SitOutOnline));
                }
                for (mut cmd, look, flight, actions, _, extra) in step_cmds.into_iter().flatten() {
                    if client.receiver.control_family == GameFamily::Swbf2 {
                        extra.put(&mut cmd);
                        client.sender.soldier = extra.soldier(settings.player.swbf2_hold_to_block.unwrap_or(false));
                        client.sender.use_held = extra.use_held;
                    }
                    if let Err(err) = client.step(&cmd, &look, &flight, &actions, STEP) {
                        return Ok(Some(BattleTransition::LeaveOnline { reason: Some(err) }));
                    }
                    if actions.perspective && client.receiver.uses_flight_controls() {
                        settings.keep_toggle("flightFirstPerson", client.camera.first_person);
                    }
                }
                client.sender.set_loose(&loose, mouse_scale, invert_mouse, alpha_interp);
                client.present(alpha_interp);
                if let Err(err) = client.send() {
                    return Ok(Some(BattleTransition::LeaveOnline { reason: Some(err) }));
                }
                self.scene.bridge.r.core.profile.cpu("receive/predict",receive_timer);
                self.scene.begin_headset_frame(graphics, client.camera.snapshot());
                self.scene.online_frame(client, dt);
                // Every ten seconds: how often and how far the own prediction was corrected,
                // the command lead, and commands the server ran late.
                if self.elapsed_s - self.prediction_logged >= 10. && client.receiver.own.alive {
                    let r = &client.replay;
                    self.prediction_logged = self.elapsed_s;
                    eprintln!("prediction: corrections={} worst={:.2} m mean={:.3} m snaps={} lead={:.1} late={} late_ticks={:.0} rtt={:.0} server_dropped_ticks={} vehicle_corrections={} vehicle_worst={:.2} m vehicle_snaps={}",
                        r.smoother.count, r.smoother.worst, r.correction_metres / r.smoother.count.max(1.), r.snaps,
                        client.sender.lead(&client.receiver), client.sender.late, client.sender.late_ticks,
                        client.endpoint.connection.as_ref().map_or(f64::NAN, |c| c.rtt), client.receiver.server_dropped,
                        r.fleet.smoother.count, r.fleet.smoother.worst, r.fleet.snaps);
                }
                if self.frames == 60 {
                    eprintln!("online HUD publications: welcomed={} packets={} corrections={} alive={} active={} visible={}",
                        client.receiver.welcomed, client.receiver.packets, client.receiver.corrections,
                        client.receiver.own.alive, client.receiver.active().count(),
                        self.scene.online.as_ref().map_or(0, |r| r.visible));
                }
                *client.camera.snapshot()
            }
        };
        drop(hitch_receive);
        let hitch_hud=bfe_render::hitch::span("battle state and HUD");

                //
        // Track transitions of the local player's `own_alive` flag across frames:
        // - `false -> true`: Close `SpawnScreenController` once the first life spawns.
        // - `true -> false` (while `!game_over`): Re-open `SpawnScreenController`
        //   with `OpenReason::Death` so the player can select a new class/post.
        // - `game_over == true`: Synchronize `LiveScoreboardPort` so the post-battle
        //   scoreboard (`BoardState::End`) displays final tickets and awards.
        // 4. Inspect life/death and match-over transitions.
        {
            let receiver = match &self.authority {
                BattleAuthority::InstantAction { receiver, .. } => receiver,
                BattleAuthority::Online { client, .. } => &client.receiver,
            };
            super::bench::drawn_note(
                self.input.pointer_metrics().0,
                receiver.latest,
                receiver.own.id,
                receiver.own.generation,
            );
        }
        if let Some(replicas) = self.scene.online.as_mut().filter(|_| self.forced_end) {
            replicas.hud.over = true;
            replicas.hud.game_over = true;
            replicas.hud.finished = true;
        }
        let (own_alive, own_dead, own_removed, game_over) = match &self.authority {
            BattleAuthority::InstantAction { receiver, .. } => {
                let over = self
                    .scene
                    .online
                    .as_ref()
                    .is_some_and(|r| r.hud.game_over);
                (receiver.own.alive, receiver.own.dead, receiver.own.removed, over)
            }
            BattleAuthority::Online { client, .. } => {
                let over = self
                    .scene
                    .online
                    .as_ref()
                    .is_some_and(|r| r.hud.game_over);
                (
                    client.receiver.own.alive,
                    client.receiver.own.dead,
                    client.receiver.own.removed,
                    over,
                )
            }
        };

        self.start_launcher()?;
        // closes at battle.over, including when the
        // player was dead or had never spawned. Otherwise an open spawn
        // view would keep the end scoreboard from updating forever.
        if self.scene.online.as_ref().is_some_and(|r| r.hud.over)
            && self.spawn_ctrl.is_open()
        {
            self.spawn_ctrl.close(&mut self.spawn_port);
        }

        // Admission may already publish a living first body before the user
        // commits the screen. A real click must close it even without a new
        // false-to-true alive edge (the scripted driver used to close it itself).
        // The spawn screens around the player (change_screen::Screens, where each transition is tested): a change
        // of unit's screen closes when the new soldier stands or he falls; the death screen opens after the 4 s
        // dying hold (opening early hides the death shot and lets COMMIT_WAIT cancel an early SPAWN click), never
        // while a change screen still stands over him.
        let change_refused = match &mut self.authority {
            BattleAuthority::InstantAction { world, .. } => world.take_change_refused(),
            BattleAuthority::Online { client, .. } => client
                .receiver
                .mission
                .as_deref_mut()
                .and_then(crate::online::mission::Mission::take_change_refused),
        };
        if let Some(reason) = change_refused {
            eprintln!("post change refused: {reason}");
            apply_change_refusal(&mut self.screens.change, &mut self.spawn_ctrl, reason);
        }
        self.screens.change.sync_class(self.spawn_ctrl.model.class_index);
        let dying = (own_dead && !own_removed)
            || self.scene.online.as_ref().is_some_and(|r| r.hud.own_summary.valid && r.hud.own_summary.phase == 2);
        let facts = change_screen::Facts {
            alive: own_alive,
            generation: self.authority.receiver().own.generation,
            dying,
            first_life_spawned: self.first_life_spawned,
            death_screen: self.scene.spectator.is_none()
                && (self.authority.family() == GameFamily::Swbf1 || self.mission_screen.is_some())
                && !self.scene.online.as_ref().is_some_and(|r| r.hud.over),
            dt: elapsed_dt,
        };
        let changing = self.screens.change.is_open();
        let acts = self.screens.frame(&facts, self.spawn_ctrl.is_open());
        if acts.close {
            eprintln!("{}", if !changing { "spawn answer: authoritative player alive; closing spawn screen" }
                else if own_alive { "post change: the new soldier stands; closing spawn screen" }
                else { "post change: the soldier fell with the screen open; the death screen follows" });
            self.spawn_ctrl.close(&mut self.spawn_port);
        }
        if acts.spawned {
            self.player_spawns += 1;
        }
        self.sync_music_team();
        // The change screen's flag before any screen opens this frame (the death screen's ports read it).
        self.spawn_port.changing_unit = self.screens.change.is_open();
        let refused = self.screens.change.reason();
        if self.spawn_port.change_refused.as_deref() != refused {
            self.spawn_port.change_refused = refused.map(str::to_owned);
        }
        if acts.open_death && !self.spawn_ctrl.is_open() {
            self.sync_ports_cold(&settings.player.profile_name);
            self.spawn_ctrl.open(&mut self.spawn_port, OpenReason::Death, self.height);
        }
        self.step_spawn_answer(own_alive, elapsed_dt);

        // A 2005 battle decided while the player chooses how to deploy shows its end display.
        if self.mission_screen.is_some() && self.spawn_ctrl.is_open()
            && self.authority.receiver().mission_score.is_some_and(|score| score.outcome.is_some())
        {
            self.spawn_ctrl.close(&mut self.spawn_port);
        }
        if game_over && !self.scoreboard_ctrl.ended {
            self.sync_ports_cold(&settings.player.profile_name);
        }

                //
        // When an overlay (`SpawnScreen`, `Scoreboard`, `PauseMenu`, `Chat`) is open,
        // `update_and_build_overlays` populates `scene.bridge.hud_model.batch` and we
        // upload the full batch (`full_sync = true`).
        // When all overlays are closed, `hud_model_update()` + `hud_model.build(0)`
        // updates only the dirty in-battle HUD quad ranges in place with zero heap
        // allocations, and `steady_frames` increments after frame 2.
        // 5. Build HUD + battle UI overlay batch before `scene.draw(&view)`.
        if !self.spawn_ctrl.is_open() {
            self.page_battle.closed();
        }
        if let BattleAuthority::Online { client, .. } = &mut self.authority {
            self.chat.log.append_received(&mut client.receiver.chat, self.elapsed_s * 1000.0);
        }
        // A 2005 battle's end display keeps its own clock, whichever screen is drawn.
        if let (Some(screen), Some(replicas)) = (&mut self.mission_screen, &self.scene.online) {
            let receiver = match &self.authority {
                BattleAuthority::InstantAction { receiver, .. } => &**receiver,
                BattleAuthority::Online { client, .. } => &client.receiver,
            };
            screen.observe_end(receiver, &replicas.hud, alpha_interp as f32);
        }
        // Once its statistics are due the board takes the screen, for a spectator too, and
        // opens in the overlays' step.
        let board_due = !self.scoreboard_ctrl.ended
            && self.mission_screen.as_ref().and_then(|s| s.end_shown()).is_some_and(|end| end.stats_due());
        let overlay_active = self.is_overlay_open() || board_due || (game_over && !self.scoreboard_ctrl.ended);
        reset_hud_layer(&mut self.scene.bridge.hud_model.input);
        self.present_leaving();
        // Fades and message lifetimes keep elapsed time when a slow frame
        // exceeds the movement step limit.
        self.scene.bridge.hud_model.input[H::DT] = elapsed_dt;
        // A 2004 soldier who may change unit at the post he faces: the prompt in the tool-tip line.
        let post_change = self.authority.family() == GameFamily::Swbf1 && !self.is_overlay_open() && self.change_unit_post().is_some();
        self.scene.bridge.hud_model.input[H::POST_CHANGE] = f64::from(u8::from(post_change));
        self.scene.bridge.hud_model.in_cockpit = self.scene.in_cockpit();
        self.scene.bridge.hud_model.tooltips = settings.interface.get_bool("gameplayTips");
        self.scene.bridge.hud_model.stats_line.len = 0;
        let (screenshot, screenshot_notice) = self.screenshots.frame(!overlay_active && focused && !hidden);
        if let Some(message) = screenshot_notice {
            use std::fmt::Write;
            let _ = self.scene.bridge.hud_model.stats_line.write_str(super::text_language::caption(message));
        } else if settings.interface.get_bool("showStats") {
            self.update_stats_line(graphics);
        }
        if self.spawn_ctrl.is_open() && self.mission_screen.is_some() {
            self.sync_ports_cold(&settings.player.profile_name);
        }
        self.step_spawn_wait(dt);
        // The 2005 boards are pages of their own (the Slint board): the live screen gives way to them, while
        // the player plays and while he waits for his wave with only the count up.
        let board = board_due || self.scoreboard_ctrl.model.is_open();
        // The first world frame can precede the joining player's own correction.
        // A spectator never deploys, so the mission camera does not hold for one.
        let mission_entry = self.mission_screen.is_some() && self.player_spawns == 0 && !own_alive
            && self.scene.spectator.is_none()
            && !self.authority.receiver().mission_score.is_some_and(|score| score.outcome.is_some());
        // Locate once before the mission rejects off-screen labels. Only
        // the headset path needs the pause transition's value this early.
        let headset = !overlay_active && !mission_entry && self.scene.modern.is_some()
            && graphics.id() == "openxr";
        let early_blur = headset.then(|| self.pause_page.blur_factor(self.pause_menu.is_open));
        let tracked = early_blur.is_some_and(|blur| blur <= 0.005);
        let mut eyes = if tracked {
            super::bench::apply_view(&mut view);
            let (sight, zoom) = self.scene.online.as_ref().map_or((Default::default(), 1.), |o| {
                let own = &self.authority.receiver().own;
                let player = o.hud.scoped && own.alive && self.scene.spectator.is_none()
                    && !self.spawn_ctrl.is_open() && !board
                    && o.animated.held_camera(own.id as u32, own.generation as u32).is_none();
                (o.hud.sight, if player { o.cameras.sight_zoom() } else { 1. })
            });
            graphics.hud_frame(&view, sight, zoom).map(|mut frame| {
                frame.instrument_scale = settings.interface.get_f64("vrHudScale");
                frame
            })
        } else {
            None
        };
        bfe_text::begin_frame();
        self.scene.bridge.hud_model.batch.track_anchors = eyes.is_some();
        let players = name_tags::players(self, &view, !overlay_active && !mission_entry, eyes.as_ref());
        let tags = players.project(&view, eyes.as_mut());
        let mission_drawn = if let (Some(screen),Some(replicas)) =
            (&mut self.mission_screen,&self.scene.online) {
            let receiver = self.authority.receiver();
            if screen.end_shown().is_some_and(|end| end.stats_due()) {
                view = *screen.end_camera.get_or_insert(view);
            }
            if !own_alive || self.spawn_ctrl.is_open() {
                screen.screens.close_map();
            }
            screen.apply_bindings(&settings.interface);
            let held = replicas.animated.held(receiver.own.id as u32, receiver.own.generation as u32).is_some();
            (self.scene.spectator.is_none() || receiver.mission_score.is_some_and(|s| s.outcome.is_some())) && !self.pause_menu.is_open && !self.spawn_ctrl.is_open() && !board && screen.draw_live(receiver,&replicas.hud,held,replicas.flags.anchors(),&tags,&view,
                self.spawn_ctrl.view.map_proj,&mut self.scene.bridge.hud_model.batch,self.size,
                alpha_interp as f32,&mut self.chat,self.elapsed_s * 1000.0,eyes.as_mut(),
                |target, radius| replicas.cameras.covered(&view, target, radius))
        } else {false};
        if mission_drawn {
            // The 2005 mission HUD builds its own batch, bypassing HudModel::build.
            // Append the player's existing stats line using this game's fonts.
            if let Some(screen) = self.mission_screen.as_ref().filter(|_| !overlay_active) {
                let hud = &mut self.scene.bridge.hud_model;
                screen.art.draw_stats(&mut hud.batch, hud.stats_line.text());
                if let Some(cursor) = hud.mouse_cursor {
                    screen.art.draw_mouse_aim(&mut hud.batch, self.size, [hud.input[H::RETICLE_X], hud.input[H::RETICLE_Y]], cursor);
                }
            }
            // The Enhanced reticle's pictures this frame asked for, for the next frames.
            if let Some(screen) = self.mission_screen.as_mut() {
                screen.make_sharp(&mut self.scene.bridge);
            }
        }
        self.hud_lists_chat = mission_drawn && self.mission_screen.as_ref().is_some_and(|screen| screen.messages_drawn());
        let shown = self.mission_screen.as_ref().filter(|_| mission_drawn);
        self.hud_end_darkness = shown.map_or(0., |screen| screen.end_darkness());
        if mission_drawn {
            if !overlay_active && self.frames>2 {self.steady_frames+=1;}
        } else if let Some(observer) = self.scene.spectator.as_ref().filter(|_| !overlay_active) {
            self.scene.bridge.hud_model_update();
            if observer.map() {
                self.scene.bridge.hud_model.spectator_map();
            } else {
                self.scene.bridge.hud_model.batch.begin();
            }
            if screenshot_notice.is_some() {
                self.scene.bridge.hud_model.spectator_notice();
            }
        } else if overlay_active {
            self.sync_ports_cold(&settings.player.profile_name);
            self.update_and_build_overlays(dt);
        } else {
            self.scene.bridge.hud_model_update();
            self.scene.bridge.hud_model.build_with_names(0, &tags);
            if self.frames > 2 {
                self.steady_frames += 1;
            }
        }

        let full_sync = self.scene.spectator.is_some() || mission_drawn || self.frames == 0 || self.overlay_was_active || overlay_active;
        self.overlay_was_active = overlay_active;
        self.scene.bridge.hud_sync_batch(full_sync);
        drop(hitch_hud);

        // PageTheme is a compositor over the finished battle, just as its
        // CSS overlay is over the canvas. Defer only the pause UI until its
        // backdrop has been filtered; the renderer still draws the world.
        let page_spawn=self.page_battle.spawn&&self.spawn_page_shown()&&!self.pause_menu.is_open&&!self.any_board_open();
        self.scene.stage_backdrop=page_spawn;
        let page_score=self.page_battle.scoreboard&&self.scoreboard_ctrl.model.is_open()&&!self.pause_menu.is_open;
        let pause_groups=self.scene.bridge.r.hud.input[render_hud::IN_GROUPS];
        if self.console.hide_hud(self.authority.receiver()) && mission_drawn && !overlay_active
            && self.mission_screen.as_ref().is_some_and(|s| !s.screens.map_expanded())
        {
            self.scene.bridge.r.hud.input[render_hud::IN_GROUPS] = 0.;
        }
        if (self.authority.family() == GameFamily::Swbf2 && !mission_drawn && self.scene.spectator.is_none()) || self.pause_menu.is_open||page_spawn||page_score {self.scene.bridge.r.hud.input[render_hud::IN_GROUPS]=0.;}
        let spawn_full = page_spawn && self.spawn_page_opacity() >= 0.999;
        if spawn_full || mission_entry {self.page_battle.direct(&mut view);}
        let motion=match &self.authority{BattleAuthority::InstantAction{replay,..}=>replay.fleet.vehicle_motion(),BattleAuthority::Online{client,..}=>client.replay.fleet.vehicle_motion()};
        self.scene.vehicle_motion(motion.0,motion.1,dt)?;
        // The pause menu just opened: what the battle is at this moment goes into a bug report,
        // should the player send one, with a small picture of the frame behind the menu.
        if self.bug.opened(self.pause_menu.open_events) {
            let moment = self.bug_moment();
            self.bug.set_moment(moment);
        }
        if !self.pause_menu.is_open && self.bug.picture_due() {
            self.bug.picture_not_taken();
        }
        let pause_blur = early_blur.unwrap_or_else(|| self.pause_page.blur_factor(self.pause_menu.is_open));
        let pause_visual = self.pause_menu.is_open || pause_blur > 0.005;
        if !tracked {
            super::bench::apply_view(&mut view);
        }
        // GL needs the canvas for readback. The modern renderer retains a
        // capture of its native HUD and color targets even in direct mode.
        self.scene.set_direct(graphics.id() == "opengl" && self.direct_allowed && !screenshot
            && !overlay_active && !pause_visual && !page_spawn && !page_score);
        let behind=if spawn_full {self.page_battle.backdrop()} else {super::page_battle::Backdrop::Draw};
        // Instant Action's world stands still behind the pause menu: its
        // filtered frame is drawn once and shown again once the 0.25 s open
        // blur reaches full strength, until something changes it.
        let frozen=self.pause_menu.is_open&&matches!(self.authority,BattleAuthority::InstantAction{..});
        let key=(self.size,settings.interface.revision,self.pause_page.theme.clone());
        use crate::graphics::Page;
        let kept = frozen && pause_blur >= 0.999 && self.pause_page.kept.as_ref() == Some(&key)
            && if self.scene.modern.is_some() {
                graphics.reuse_page(&mut self.scene, Page::Pause)?
            } else {
                self.pause_page.blur.show_kept(self.scene.canvas.framebuffer)
            };
        let behind = if !kept && behind == super::page_battle::Backdrop::Reuse
            && !graphics.reuse_deployment(&mut self.scene) {
            super::page_battle::Backdrop::Draw
        } else {
            behind
        };
        if kept {
        } else if behind==super::page_battle::Backdrop::Draw {
            let _hitch=bfe_render::hitch::span("scene draw");
            // Simulation, input and HUD publication above run once. A headset
            // gets independent eye cameras during play and a panel in menus.
            let stereo = !overlay_active && !pause_visual && !page_spawn && !page_score && !mission_entry;
            use crate::graphics::Output;
            let output = if !stereo { Output::Canvas }
                else if tracked { Output::Tracked { eyes: eyes.as_ref(), direct: self.direct_allowed } }
                else if self.direct_allowed { Output::Direct }
                else { Output::StereoCanvas };
            let mut view = view;
            for thunder in self.scene.lightning(&mut view).map(|name| name.map(str::to_owned)).into_iter().flatten() {
                if let Some(replicas) = self.scene.online.as_mut() {
                    replicas.sound.thunder(&thunder);
                }
            }
            graphics.draw_world(&mut self.scene, &view, output)?;
            if screenshot {
                self.screenshots.capture(self.scene.pixels(), self.scene.size, &settings.paths.user_data);
            }
            // Before the menu's blur goes over it: the frame as the player saw it.
            if self.bug.picture_due() && self.pause_menu.is_open {
                let reading = std::time::Instant::now();
                let frame = self.scene.frame_report();
                let pixels = self.scene.pixels();
                self.bug.take_picture(pixels, self.scene.size, frame);
                eprintln!("bug report: the frame behind the menu was read in {:.1} ms", reading.elapsed().as_secs_f64() * 1000.);
            }
        } else {
            self.page_battle.show_behind(&mut self.scene,behind);
        }
        self.scene.bridge.r.core.profile.cpu("frame CPU",frame_timer);
        if page_spawn || page_score {
            if page_spawn {
                // A kept frame (a slow machine's in-between frame) already holds the stage.
                if behind!=super::page_battle::Backdrop::Reuse {
                    let class = self.page_battle.class_id;
                    let fade = self.spawn_page_opacity();
                    self.page_battle.set_fade(fade);
                    self.page_battle.draw(&mut self.scene,class,&self.pause_page.theme,self.spawn_ctrl.view.map_proj,&self.spawn_ctrl.model,&self.spawn_port)?;
                    if fade >= 0.999 {
                        self.page_battle.drawn_behind(&self.scene);
                        graphics.keep_deployment(&mut self.scene);
                    }
                }
            } else if !graphics.blur_page(&mut self.scene, Page::Pause, 4.)? {
                self.pause_page.blur.apply(self.scene.canvas.framebuffer, 4.);
            }
            self.scene.bridge.r.core.state.reset();
            self.scene.bridge.r.hud.input[render_hud::IN_GROUPS]=pause_groups;
        }
        if pause_visual {
            if !kept {
                let sigma = 6. * pause_blur;
                let filtered = sigma > 0.05 && graphics.blur_page(&mut self.scene, Page::Pause, sigma)?;
                if sigma > 0.05 && !filtered {
                    self.pause_page.blur.apply(self.scene.canvas.framebuffer, sigma);
                }
                self.pause_page.modal=None;
                self.pause_page.kept=None;
                if frozen && pause_blur >= 0.999 && filtered {
                    self.pause_page.kept=Some(key);
                } else if frozen && pause_blur >= 0.999 && self.scene.modern.is_none() {
                    match self.pause_page.blur.keep() {
                        Ok(())=>self.pause_page.kept=Some(key),
                        Err(err)=>eprintln!("pause backdrop not kept: {err}"),
                    }
                }
            }
            self.scene.bridge.r.core.state.reset();
            if self.pause_menu.is_open {
                self.scene.bridge.r.hud.input[render_hud::IN_GROUPS]=pause_groups;
            }
        } else if self.pause_page.kept.take().is_some() {
            self.pause_page.modal=None;
            self.pause_page.blur.forget();
        }
        if measure_steady && !overlay_active {
            self.steady_frames_measured += 1;
        }
        self.frames += 1;
        Ok(None)
    }

    /// Synchronizes [`LiveSpawnPort`], [`LiveScoreboardPort`], and the pause menu player list
    /// from the latest HUD state when an overlay is open or opening.
    ///
    /// Called on overlay open/update transitions (never on steady 3D gameplay frames)
    /// so string/vector cloning inside `ScoreboardPort` and `SpawnPort` never allocates
    /// during steady-state combat rendering.
    fn sync_ports_cold(&mut self, profile_name: &str) {
        self.pause_menu.show_free_camera = self.can_free_camera();
        self.pause_menu.offer_console(self.console_life());
        let previous_team = self.spawn_port.human.team;
        let fed = self.feed_launcher();
        let Some(replicas) = &self.scene.online else {
            return;
        };
        match &self.authority {
            BattleAuthority::InstantAction { receiver, .. } => {
                if !fed {
                    self.spawn_port.sync_from_hud(
                        &replicas.hud.teams,
                        &replicas.hud.post_meta,
                        &replicas.hud.own_summary,
                        receiver.own.alive,
                        receiver.own.team,
                    );
                }
                self.scoreboard_port
                    .sync_from_state(profile_name, &replicas.hud, receiver);
            }
            BattleAuthority::Online { client, .. } => {
                if !fed {
                    self.spawn_port.sync_team_permission(&client.receiver);
                    self.spawn_port.sync_from_hud(
                        &replicas.hud.teams,
                        &replicas.hud.post_meta,
                        &replicas.hud.own_summary,
                        client.receiver.own.alive,
                        client.receiver.own.team,
                    );
                }
                // follows the authoritative teamChanged
                // event even when its initial screen opened before welcome.
                if self.spawn_port.human.team != previous_team {
                    self.spawn_ctrl.notify_team_changed(&self.spawn_port, self.spawn_port.human.team, unit_random());
                }
                self.scoreboard_port
                    .sync_from_state(profile_name, &replicas.hud, &client.receiver);
            }
        }
        if let Some(screen) = &mut self.mission_screen {
            screen.fill_board(
                self.authority.receiver(),
                &replicas.hud,
                self.spawn_ctrl.view.map_proj,
                &mut self.scoreboard_port.inner,
            );
        }
        if self.pause_menu.show_player_list {
            self.pause_menu.set_players(self.scoreboard_port.players().unwrap_or_default());
        }
    }

    /// Updates and composites the active 2D/3D battle overlay (`PauseMenu`, `SpawnScreenController`,
    /// or `ScoreboardController`) into `self.scene.bridge.hud_model.batch`.
    ///
    /// ## Overlay Rendering Priority
    /// 1. **Escape `PauseMenu` (`pause_menu.hides_hud()`)**: Clears the HUD batch, draws
    ///    a translucent dark scrim over the 3D scene, and renders the pause menu modal
    ///    (buttons, options sliders, controls table, player list, or confirmation prompt).
    /// 2. **`SpawnScreenController` (`spawn_open`)**: Updates the spawn screen model,
    ///    synchronizes tactical map HUD inputs (`sync_hud_inputs`), builds the base HUD
    ///    pass (overhead map + command post icons), draws faction emblems, renders the
    ///    class/post selection panels, and draws the cursor pointer.
    /// 3. **`ScoreboardController` (`scoreboard_ctrl.model.is_open()`)**: Builds the base
    ///    combat HUD, updates the scoreboard controller, and composites `draw_under` +
    ///    `draw_over` (`Table`, `Details`, or `Awards` page) onto `hud_model.batch`.
    fn update_and_build_overlays(&mut self, dt: f64) {
        let fh = self.scene.bridge.hud_model.fonts[0].height;
        self.scene.bridge.hud_model.input[H::HEIGHT] = self.height;
        self.scene.bridge.hud_model.input[H::ASPECT] = self.aspect;
        self.scene.bridge.hud_model.input[H::FOV] = 60.0;


        let route = self.overlay_route();
        let menu_open = self.pause_menu.is_open;

        // When the Escape pause menu is open, it hides the live HUD and draws over a dark scrim.
        if self.pause_menu.hides_hud() {
            self.scene.bridge.hud_model.batch.begin();
            self.pause_menu.update(dt);
            super::slint_battle::sync_pause_hotspots(self);
            return;
        }

        // When the spawn screen is open, synchronize HUD inputs, draw the tactical map,
        // team emblems, class/post panels, and cursor pointer. A board opened over the wait for the wave is
        // updated and drawn below instead (the hidden page draws nothing).
        if route.spawn_open && !route.board_over_wait() {
            self.spawn_ctrl.update(
                dt,
                &mut self.spawn_port,
                self.height,
                fh,
                false,
                unit_random(),
            );
            self.screens.change.sync_class(self.spawn_ctrl.model.class_index);
            let refused = self.screens.change.reason();
            if self.spawn_port.change_refused.as_deref() != refused {
                self.spawn_port.change_refused = refused.map(str::to_owned);
            }
            self.spawn_ctrl.view.sync_hud_inputs(
                &self.spawn_ctrl.model,
                &self.spawn_port,
                false,
                &mut self.scene.bridge.hud_model.input,
            );
            if self.page_battle.spawn {
                let team = self.spawn_ctrl.model.team;
                if let Some(replicas) = self.scene.online.as_ref() {
                    super::page_battle::PageBattle::map_team_with(
                        &mut self.scene.bridge.hud_model,
                        team,
                        |other| replicas.hud.team_relation(team, other),
                        |other| replicas.hud.color_relation(team, other),
                    );
                } else {
                    super::page_battle::PageBattle::map_team(&mut self.scene.bridge.hud_model, team);
                }
            }
            self.scene.bridge.hud_model_update();
            // Put away for the wave: only the page's count (Slint) shows over the battle, no HUD of the page.
            if self.page_battle.spawn && !self.spawn_page_shown() {
                self.scene.bridge.hud_model.batch.begin();
                return;
            }
            if self.page_battle.spawn {
                let status = super::slint_battle::spawn_battle_status(self);
                self.page_battle.scale=self.size[0] as f64/self.page_size[0].max(1) as f64;
                self.page_battle.update(dt,&self.spawn_ctrl.model,&self.spawn_port,self.page_size,&self.pause_page.theme,status.countdown.is_some(),self.player_spawns == 0,self.spawn_ctrl.view.map_proj);
                self.page_battle.map_texture(&mut self.scene,&self.spawn_ctrl.view,self.height);
                self.scene.bridge.hud_model.batch.begin();
                super::slint_battle::sync_spawn_hotspots(self);
                return;
            }
            let saved_map_scale = self.scene.bridge.hud_model.input[H::MAP_SCALE];
            let (classic_icon, classic_hit, _) = bfe_battle_ui::spawn::classic_map_metrics(
                [self.size[0] as f64, self.size[1] as f64],
                saved_map_scale,
                fh,
            );
            self.spawn_ctrl.view.map_proj.post_icon_size = classic_icon;
            self.spawn_ctrl.view.post_hit_size = classic_hit;
            self.scene.bridge.hud_model.input[H::MAP_SCALE] = classic_icon / 6.;
            self.scene.bridge.hud_model.build(0);
            self.scene.bridge.hud_model.input[H::MAP_SCALE] = saved_map_scale;
            self.draw_spawn_team_emblems();
            if let Some(replicas) = &self.scene.online {
                let mut surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                self.spawn_ctrl
                    .view
                    .draw(&mut surface, &self.spawn_ctrl.model, &self.spawn_port);
            }
            self.spawn_ctrl.view.draw_pointer(
                &mut self.scene.bridge.hud_model.batch,
                self.height,
                self.spawn_ctrl.input.cursor,
            );
            return;
        }

        self.page_battle.closed();
        self.scene.bridge.hud_model_update();
        self.scene.bridge.hud_model.build(0);

        // Update and draw the Tab / end-of-match Scoreboard (`Table`, `Details`, `Awards`).
        if let Some(replicas) = &self.scene.online {
            {
                let surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                self.scoreboard_ctrl.update(
                    dt,
                    &mut self.scoreboard_port,
                    &surface,
                    route.spawn_visible(),
                    menu_open,
                );
            }
            if self.scoreboard_ctrl.model.is_open() {
                if self.page_battle.scoreboard {
                    self.scene.bridge.hud_model.batch.begin();
                    super::slint_battle::sync_scoreboard_hotspots(self);
                } else {
                    self.overlay_batch.begin();
                    let surface = HudBatchSurface {
                        height: self.height,
                        aspect: self.aspect,
                        batch: &mut self.scene.bridge.hud_model.batch,
                        fonts: &self.scene.bridge.hud_model.fonts,
                        assets: &self.scene.bridge.hud_model.assets,
                        textures: Some(&replicas.hud.names),
                        strings: Some(&replicas.hud.strings),
                    };
                    self.scoreboard_ctrl
                        .view
                        .draw_under(&surface, &mut self.overlay_batch);
                    self.scoreboard_ctrl.view.draw_over(
                        &surface,
                        &mut self.overlay_batch,
                        &self.scoreboard_ctrl.model,
                        &self.scoreboard_port,
                        Some(self.scoreboard_ctrl.input.cursor),
                    );
                    Self::append_batch(&mut self.scene.bridge.hud_model.batch, &self.overlay_batch);
                }
            }
            if self.pause_menu.waiting() {
                self.pause_menu.update(dt);
            }
        }
    }

    /// LEAVING BATTLEFIELD (`presentLeaving`): from what the player controls as this client
    /// shows him, alive and outside the map's boundary. The order to return is spoken as the
    /// warning starts; a 2005 battle speaks it with the warning of its own mission view.
    fn present_leaving(&mut self) {
        let (own, tick) = match &self.authority {
            BattleAuthority::InstantAction { receiver, .. } => (&receiver.own, crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest)),
            BattleAuthority::Online { client, .. } => (&client.receiver.own, crate::online::clock::rendered_tick(client.receiver.clock.shown, client.receiver.latest)),
        };
        let place = (own.alive && !own.dead && !own.removed).then_some(own.position);
        let alpha = self.leaving.alpha(tick as f64, place);
        self.scene.bridge.hud_model.input[H::LEAVING] = alpha;
        if self.leaving.started() && self.authority.family() == GameFamily::Swbf1 {
            if let Some(replicas) = &mut self.scene.online {
                replicas.sound.leaving_battlefield();
            }
        }
    }

    /// Renders the faction emblems and team labels in the top-left corner of the spawn screen.
    ///
    /// Draws the primary (`own_team`, green tint) and secondary (`other_team`, red tint)
    /// faction emblem quads (`rep_icon` / `cis_icon`) and centered UTF-16 team name
    /// labels at `layout.logos.own` and `layout.logos.other`.
    fn draw_spawn_team_emblems(&mut self) {
        let fh = self.scene.bridge.hud_model.fonts[0].height;
        let layout = self.spawn_ctrl.view.layout(self.height, fh);
        let root = root_anchor(self.height);
        let own_team = self.spawn_ctrl.model.team;
        let other_team = if own_team == 1 { 2 } else { 1 };
        let Some(replicas) = &self.scene.online else {
            return;
        };
        for (team, pos, radius, color) in [
            (
                own_team,
                layout.logos.own,
                layout.logos.big * 0.5,
                [0.125, 0.875, 0.125, 0.95] as Color,
            ),
            (
                other_team,
                layout.logos.other,
                layout.logos.small * 0.5,
                [0.875, 0.125, 0.125, 0.55] as Color,
            ),
        ] {
            let m = translate(root, pos[0], pos[1], 0.0);
            let name = if team == 1 { "rep_icon" } else { "cis_icon" };
            let tex = replicas
                .hud
                .names
                .get(name)
                .copied()
                .unwrap_or(A::HUD_FLAG_ICON);
            self.scene.bridge.hud_model.batch.quad(
                m,
                [-radius, -radius, radius, radius],
                tex,
                UV,
                color,
                0.0,
                0,
            );
            let label = if team == 1 {
                self.spawn_port.teams[0].name.as_str()
            } else {
                self.spawn_port.teams[1].name.as_str()
            };
            let utf16: Vec<u16> = label.encode_utf16().collect();
            self.scene.bridge.hud_model.fonts[1].draw(
                &mut self.scene.bridge.hud_model.batch,
                m,
                0.0,
                radius + 2.0,
                &utf16,
                alpha([1.0, 1.0, 1.0, 1.0], color[3]),
                2,
                0.85,
                1.0,
                0.0,
            );
        }
    }

    /// Appends all quads and draw groups from `src` onto `dst` (`hud_model.batch`).
    ///
    /// Copies vertex attributes (`position`, `uv`, `mask_uv`, `tint`) for `src.count` quads
    /// into `dst` starting at `dst.count`, offsetting each draw group's `first` index
    /// by `base_quad * 6`.
    fn append_batch(dst: &mut Batch, src: &Batch) {
        let base_quad = dst.count;
        let count = src.count.min(render_hud::QUADS.saturating_sub(base_quad));
        if count == 0 {
            return;
        }
        let (v0, v1, sv1) = (base_quad * 4, (base_quad + count) * 4, count * 4);
        dst.position[v0 * 3..v1 * 3].copy_from_slice(&src.position[..sv1 * 3]);
        dst.uv[v0 * 2..v1 * 2].copy_from_slice(&src.uv[..sv1 * 2]);
        dst.mask_uv[v0 * 2..v1 * 2].copy_from_slice(&src.mask_uv[..sv1 * 2]);
        dst.tint[v0 * 4..v1 * 4].copy_from_slice(&src.tint[..sv1 * 4]);
        let index_offset = base_quad * 6;
        for draw in &src.draws {
            dst.draws.push(Draw {
                first: draw.first + index_offset,
                ..*draw
            });
        }
        dst.count += count;
        dst.end = v1;
    }

    // Format into retained storage; the client overlay supplies CSS-pixel sizing.
    fn update_stats_line(&mut self, graphics: &crate::graphics::Context) {
        use std::fmt::Write;
        let mean = self.frame_seconds / self.frames.max(1) as f64;
        let fps = if mean > 0. { 1. / mean } else { 0. };
        let status = self.scene.presentation(graphics.id());
        let line = &mut self.scene.bridge.hud_model.stats_line;
        line.len = 0;
        let _ = write!(line, "{fps:.0} fps | {:.2} ms", mean * 1000.);
        if let Some(status) = status {
            let _ = write!(line, " | {status}");
        }
        let overflow = &self.scene.bridge.r.instances.overflow;
        if overflow.total_drops() > 0 {
            let _ = write!(
                line,
                " | clipped rec={} row={} blend={} bone={}",
                overflow.dropped_records,
                overflow.dropped_rows,
                overflow.dropped_blended,
                overflow.dropped_bones,
            );
            if overflow.dropped_caster_skins > 0 {
                let _ = write!(line, " skin={}", overflow.dropped_caster_skins);
            }
            if overflow.dropped_motion > 0 {
                let _ = write!(line, " motion={}", overflow.dropped_motion);
            }
        }
    }

    // Pausing is a cold diagnostic boundary: record the actual displayed view
    // and input acknowledgement without formatting on the steady render path.
    fn log_control_snapshot(&self) {
        eprintln!("battle controls input: {}", self.input.controls_line());
        self.scene.log_graphics();
        let (receiver, sender, camera, replay) = match &self.authority {
            BattleAuthority::InstantAction {
                receiver,
                sender,
                camera,
                replay,
                ..
            } => (receiver, sender, camera, replay),
            BattleAuthority::Online { client, .. } => (
                &client.receiver,
                &client.sender,
                &client.camera,
                &client.replay,
            ),
        };
        eprintln!("battle controls: frames={} meanFrameMs={:.3} authorityPosition={:?} authorityAim={:?} cameraPosition={:?} displayAim={:?} firstPerson={} inputSequence={} appliedSequence={} alive={} mount={:?} bodySchema={} pointerTotal={:?} mouseScale={} maxTurn={}",
            self.frames, 1000. * self.frame_seconds / self.frames.max(1) as f64,
            receiver.own.position, [receiver.own.yaw, receiver.own.pitch], camera.position,
            camera.aim(), camera.first_person, sender.command_sequence(), receiver.corrected_sequence,
            receiver.own.alive, receiver.own.mount, receiver.own.body_schema,
            self.input.pointer_metrics().0, self.input.pointer_metrics().1,
            self.scene.online.as_ref().and_then(|scene| scene.turns.get(receiver.own.class)).map_or(0., |turn| turn.max_turn));
        eprintln!(
            "motion view: fovY={} aspect={} size={:?} prediction={:?} displayed={:?} fault={:?}",
            (2. * (1. / camera.snapshot().values[5]).atan()).to_degrees(),
            camera.snapshot().values[5] / camera.snapshot().values[0],
            self.size,
            replay.body.as_ref().map(|body| (
                body.position,
                body.velocity,
                body.posture,
                body.air,
                body.dive,
                body.dive_time
            )),
            replay
                .displayed
                .as_ref()
                .map(|body| (body.position, body.velocity)),
            receiver.fault
        );
        if let Some(replicas) = &self.scene.online {
            replicas.log_motion(receiver);
        }
        // Optional input traces expose published facts only. They let a real
        // window-input driver aim and navigate without changing world state.
        if std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
            use bfe_presentation::network_layout::{net_kind as k, net_record as r};
            let targets: Vec<_> = receiver.active()
                .filter(|row| matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA))
                .map(|row| serde_json::json!({"id":row[r::ID], "team":row[r::TEAM],
                    "health":row[r::HEALTH], "position":&row[r::POSITION..r::POSITION + 3]}))
                .collect();
            let posts: Vec<_> = self.scene.online.as_ref().into_iter()
                .flat_map(|scene| scene.hud.post_meta.iter())
                .map(|post| serde_json::json!({"name":post.name,"team":post.team,"position":post.position}))
                .collect();
            let items: Vec<_> = receiver.active()
                .filter(|row| row[r::KIND] as u32 == k::ITEM)
                .map(|row| serde_json::json!({"id":row[r::ID], "definition":row[r::DEFINITION_ID],
                    "active":row[r::ACTIVE] != 0., "position":&row[r::POSITION..r::POSITION + 3]}))
                .collect();
            eprintln!("[battle-observation] {}", serde_json::json!({
                "position":receiver.own.position,"yaw":receiver.own.yaw,"pitch":receiver.own.pitch,
                "team":receiver.own.team,"health":receiver.own.health,"alive":receiver.own.alive,
                "remote":receiver.own.remote.map(|_| (receiver.own.remote_position, receiver.own.remote_velocity, receiver.own.remote_yaw, receiver.own.remote_pitch)),
                "spawnScreen":self.spawn_ctrl.is_open(),"spawnTeam":self.spawn_ctrl.model.team,
                "spawnPost":self.spawn_ctrl.model.post,"targets":targets,"posts":posts,
                "items":items,"itemViews":self.scene.online.as_ref().map_or(0, |scene| scene.items.visible)
            }));
        }
    }

    fn utility_context(&self) -> shortcuts::UtilityContext {
        shortcuts::UtilityContext {
            covered: self.options_open || self.is_overlay_open(),
            pause_main: self.pause_menu.is_open && self.pause_menu.stack.len() == 1
                && !self.pause_menu.audio_panel_open && !self.options_open && !self.chat.is_open(),
            replay: self.playback.is_some(),
            spectator: self.scene.spectator.is_some(),
        }
    }

    pub(super) fn screenshot_key(&mut self, code: &str, settings: &AppSettingsStore) -> bool {
        self.sync_input_settings(settings);
        self.utility_context().screenshot_key(&self.utilities, code)
    }

    /// Only physical keyboard events can invoke utility bindings. A pad's
    /// navigation keys, scripted actions and menu input keep their meanings.
    pub(super) fn keyboard_key(&mut self, code: &str, down: bool, repeat: bool, settings: &mut AppSettingsStore) {
        use shortcuts::Utility;
        let flying = self.free_camera_active();
        let console = matches!(self.pause_menu.top(), Some(bfe_battle_ui::pause::PauseScreenState::FakeConsole(_)));
        let consumed = if console {
            self.camera_keys.console_repeat(code, down, repeat)
        } else {
            self.camera_keys.consume_repeat(code, down, repeat, flying)
        };
        if consumed { return; }
        self.sync_input_settings(settings);
        match self.utility_context().route(&self.utilities, code, down, repeat) {
            Utility::Screenshot => self.screenshots.request(),
            Utility::Pause => self.handle_key("Escape", down, repeat, settings),
            Utility::Consume => {}
            Utility::Pass => {
                // Only a real key moves the soldier after the deployment: a pad's
                // menu buttons arrive as arrow keys through `handle_key`.
                if self.spawn_ctrl.is_open() && !self.pause_menu.is_open && !self.chat.is_open() && !self.any_board_open() {
                    if let Some(key) = dom_code_to_keycode(code) {
                        self.input.deployment_button(InputTrigger::Key(key), down);
                    }
                }
                self.handle_key(code, down, repeat, settings);
            }
        }
    }

    /// Routes a keyboard key press/release through PauseMenu, Chat, SpawnScreen, Scoreboard,
    /// and 3D gameplay input (`Input`).
    ///
    /// ## Keyboard Input Priority Chain
    /// 1. **`PauseMenu` / `Escape`**: Always gets first priority so the player can open,
    ///    navigate, or dismiss the pause menu from any battle state.
    /// 2. **`ChatController` (`KeyT` / `KeyY` / open chat)**: Captures text entry and
    ///    `Enter`/`Escape` when in-battle chat is active.
    /// 3. **`SpawnScreenController`**: Handles `Enter`/`Space` (`Spawn`), `ArrowUp`/`ArrowDown`
    ///    (class selection), `ArrowLeft`/`ArrowRight` (post selection), and team switch keys.
    /// 4. **`ScoreboardController` (`Tab` or post-match end screen)**: Opens or navigates
    ///    `Table`, `Details`, `Awards`, and `DONE`.
    /// 5. **3D Gameplay (`Input`)**: Handles `KeyM` (toggle tactical map) and forwards
    ///    movement/action keys (`WASD`, `Space`, `KeyE`, `KeyR`, `KeyC`, `F1..F4`) to `self.input`.
    pub fn handle_key(
        &mut self,
        code: &str,
        down: bool,
        repeat: bool,
        settings: &mut AppSettingsStore,
    ) {
        if self.free_camera_active() && (self.pause_menu.is_open || (code == "Escape" && down && !repeat)) {
            self.leave_free_camera();
        }
        if let (Some(playback), BattleAuthority::InstantAction { world, .. }) = (&mut self.playback, &mut self.authority) {
            if playback.key(code, down && !repeat, world) { return; }
        }
        if code == "F6" && self.can_spectate() && !self.spawn_waiting_hidden() {
            if down && !repeat { self.toggle_spectator(); }
            return;
        }
        if !self.pause_menu.is_open && !self.scoreboard_ctrl.model.is_open() && !self.chat.is_open() {
            if let Some(observer) = &mut self.scene.spectator {
                if code != "Escape" {
                    observer.key(code, down, repeat);
                    return;
                }
                observer.release();
            }
        }
        if self.authority.family() == GameFamily::Swbf2 {
            if let Some(trigger) = InputTrigger::from_dom_code(code) {
                if self.handle_overlay_binding(trigger, down, repeat, settings) { return; }
            }
        }
        let allow_chat = self.authority.family() == GameFamily::Swbf1 && !self.modifiers_chat;
        self.handle_device_key(code, down, repeat, allow_chat, settings);
    }

    fn handle_overlay_binding(&mut self, trigger: InputTrigger, down: bool, repeat: bool, settings: &mut AppSettingsStore) -> bool {
        if self.authority.family() != GameFamily::Swbf2 { return false; }
        self.sync_input_settings(settings);
        self.sync_swbf2_context();
        // The 2005 boards are Slint pages routed as the scoreboard (no live-screen input of their own).
        let spawn_visible = self.overlay_route().spawn_visible();
        let overlays = shortcuts::Overlays {
            chat: self.chat.is_open(), pause: self.pause_menu.is_open,
            spawn: spawn_visible, scoreboard: self.any_board_open(),
        };
        match overlays.route(&mut self.input, trigger, down, repeat, self.modifiers_chat) {
            shortcuts::Route::Physical => false,
            shortcuts::Route::Gameplay(key) => {
                // Same doorstep as normal gameplay keys: a player who moves with
                // T or Y gets the same repeat handling (hold restored, no edge).
                if !self.spawn_ctrl.is_open() { self.input.key_event(key, down, repeat, self.modifiers_shift_or_ctrl); }
                true
            }
            shortcuts::Route::MenuKey(key) => {
                self.handle_device_key(key, down, repeat, true, settings);
                true
            }
            shortcuts::Route::ReleaseRoster => {
                self.scoreboard_ctrl.input.held.remove("Tab");
                false
            }
        }
    }

    fn handle_device_key(&mut self, code: &str, down: bool, repeat: bool, allow_chat: bool, settings: &mut AppSettingsStore) {
        self.sync_input_settings(settings);

        // Always update held-key tracking on keyup for SpawnScreen (`Space`/`Tab`) and
        // Scoreboard (`TabHold`) even when another overlay is active.
        if !down {
            let _ = self.spawn_ctrl.input.key(
                &self.spawn_ctrl.model,
                code,
                false,
                false,
                false,
                |_, _| None,
            );
            let _ = self
                .scoreboard_ctrl
                .input
                .key(code, false, false, false, false, |_, _| None);
        }

        // 1. Chat overlay runs first in capture order: when open, `Escape`
        // closes chat rather than opening `PauseMenu`, and all keys are swallowed.
        if self.chat.is_open() {
            if down {
                let mut submitted = None;
                self.chat.handle_key_with_send(
                    code,
                    repeat,
                    self.modifiers_chat,
                    !self.pause_menu.is_open,
                    |channel, text| submitted = Some((channel, text.to_owned())),
                );
                if let Some((channel, text)) = submitted {
                    if let BattleAuthority::Online { client, .. } = &mut self.authority {
                        if let Err(error) =
                            client.chat(&text, channel == bfe_battle_ui::ChatChannel::Team)
                        {
                            crate::online::chat::notice(&mut self.chat.log, &error, self.elapsed_s * 1000.0);
                        }
                    } else {
                        self.chat.log.receive(
                            channel.name(),
                            &self.chat.player_name,
                            &text,
                            self.elapsed_s * 1000.0,
                        );
                    }
                }
            }
            self.input.clear();
            return;
        }
        if down
            && !repeat
            && allow_chat
            && !self.pause_menu.is_open
            && matches!(code, "KeyT" | "KeyY")
        {
            let spawn_shown = self.spawn_ctrl.is_open() && !self.spawn_waiting_hidden();
            let board_open = self.any_board_open();
            let act = route_battle_key(
                code,
                repeat,
                false,
                &mut self.chat,
                spawn_shown,
                board_open,
                self.pause_menu.is_open,
                self.elapsed_s * 1000.0,
            );
            if act == BattleKeyAction::ChatHandled {
                self.input.clear();
                return;
            }
        }

        // Scoreboard bindDom owns Escape while its table or a detail page is
        // visible. Back closes a peek table or returns from details; the same
        // press must not open the pause menu behind it.
        // An online 2004 battle's end table always has a way out, whatever the network does:
        // Escape leaves for the Multiplayer screen (BACK still turns its pages). The 2005 game's
        // back on its end screens returns from Personal Stats to Team Stats; on Team Stats the
        // player stays for the server's next battle, and only NEXT says they are ready for it.
        if code == "Escape"
            && down
            && !repeat
            && self.scoreboard_ctrl.model.state == BoardState::End
            && matches!(self.authority, BattleAuthority::Online { .. })
        {
            if self.scoreboard_ctrl.model.family != GameFamily::Swbf2 {
                self.leave_requested = true;
            } else if self.scoreboard_ctrl.model.page != BoardPage::Table {
                self.scoreboard_ctrl.back(&self.scoreboard_port, self.height);
            }
            return;
        }
        // One board gives Escape to the pause menu instead: a 2005 Instant Action
        // battle's end table, so RESTART MISSION is reachable from the results.
        let end_pause = code == "Escape"
            && down
            && !repeat
            && end_board_escape_opens_pause(
                self.scoreboard_ctrl.model.state,
                self.scoreboard_ctrl.model.family,
                self.scoreboard_ctrl.model.page,
                matches!(self.authority, BattleAuthority::InstantAction { .. }),
            );
        if !self.pause_menu.is_open && self.scoreboard_ctrl.model.is_open() && code == "Escape" && !end_pause {
            if down && !repeat {
                self.scoreboard_ctrl
                    .back(&self.scoreboard_port, self.height);
            }
            return;
        }

        // The screen of a change at a post closes on Escape and the soldier plays on unchanged (dead, Escape is
        // the death screen's as usual).
        let alive = self.authority.receiver().own.alive;
        if code == "Escape" && down && !repeat && !self.pause_menu.is_open && self.spawn_ctrl.is_open() && self.screens.change.escape(alive) {
            self.spawn_ctrl.close(&mut self.spawn_port);
            self.input.clear();
            return;
        }
        // Waiting for the wave with only the count up: Escape (the 2004 and 2005 games' Back; the pad's Back
        // arrives as Escape) or Backspace brings the spawn page back to pick another unit or post, and the wait
        // goes on underneath.
        // With a board over the wait the keys are the board's: the page is not pulled back under it.
        let route = self.overlay_route();
        if route.back_reaches_page(code) && down && !repeat && !self.pause_menu.is_open && route.spawn_hidden {
            self.spawn_page_back();
            self.input.clear();
            return;
        }
        // Back again on that page without choosing: he is ready with his earlier pick, as before.
        if route.back_reaches_page(code) && down && !repeat && !self.pause_menu.is_open && !self.chat.is_open()
            && self.keep_spawn_pick()
        {
            self.input.clear();
            return;
        }

        // 3. Escape or open PauseMenu gets priority over gameplay and `Table`/spawn overlays.
        if code == "Escape" && down && !repeat && !self.pause_menu.is_open {
            self.log_control_snapshot();
        }

        if self.pause_menu.is_open || code == "Escape" {
            self.sync_ports_cold(&settings.player.profile_name);
            if let Some(replicas) = &self.scene.online {
                let surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                if self.pause_menu.handle_key(
                    code,
                    down,
                    repeat,
                    &surface,
                    &settings.player.pause_kv,
                ) {
                    self.input.clear();
                    return;
                }
            }
            if self.pause_menu.is_open {
                self.input.clear();
                return;
            }
        }

        // 4. Spawn screen input when open (not while it is put away for the wave: then no key acts on it).
        if self.overlay_route().spawn_visible() {
            let fh = self.scene.bridge.hud_model.fonts[0].height;
            let (height, model, view, port) = (
                self.height,
                &self.spawn_ctrl.model,
                &mut self.spawn_ctrl.view,
                &self.spawn_port,
            );
            let (_, action) = self
                .spawn_ctrl
                .input
                .key(model, code, down, repeat, true, |x, y| {
                    view.hit(x, y, height, fh, model, port)
                });
            if action == SpawnInputAction::Spawn {
                self.commit_spawn();
            }
            return;
        }

        // 5. Scoreboard toggle on Tab or navigation when open, in both games (the 2005 boards are the
        // scoreboard's pages), alive or with only the wave's count up.
        if self.overlay_route().tab_opens_board(code, down, repeat) {
            self.sync_ports_cold(&settings.player.profile_name);
            if let Some(replicas) = &self.scene.online {
                let surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                if self.scoreboard_ctrl.peek(
                    &self.scoreboard_port,
                    &surface,
                    false,
                    self.pause_menu.is_open,
                ) {
                    // Record `Tab` as held so `TabHold::step` distinguishes hold (>= 0.5s) from tap (< 0.5s).
                    let _ =
                        self.scoreboard_ctrl
                            .input
                            .key("Tab", true, false, false, false, |_, _| None);
                    self.input.clear();
                    return;
                }
            }
        }

        if self.scoreboard_ctrl.model.is_open() {
            if let Some(replicas) = &self.scene.online {
                let surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                let (model, view, port) = (
                    &self.scoreboard_ctrl.model,
                    &self.scoreboard_ctrl.view,
                    &self.scoreboard_port,
                );
                self.scoreboard_ctrl
                    .input
                    .key(code, down, repeat, true, true, |x, y| {
                        view.hit(x, y, model, port, &surface)
                    });
                let pending: Vec<ScoreboardAction> =
                    std::mem::take(&mut self.scoreboard_ctrl.input.actions);
                for act in pending {
                    self.scoreboard_ctrl
                        .act(act, &mut self.scoreboard_port, self.height);
                }
            }
            return;
        }

        // Put away for the wave: chat, the scoreboard and Back were handled above. Never let any other key
        // act on the hidden spawn page (including recording Space as held) or leak into 3D gameplay input.
        if self.spawn_ctrl.is_open() && self.spawn_waiting_hidden() {
            return;
        }

        // 6. Track held `Space` while inactive so holding `Space` during the death camera
        // spawns on the first frame `SpawnScreen` opens.
        if down {
            let _ = self.spawn_ctrl.input.key(
                &self.spawn_ctrl.model,
                code,
                true,
                repeat,
                false,
                |_, _| None,
            );
        }

        // 7. Normal 3D gameplay input (`self.input`). Repeat presses go through too:
        // held state is coalesced inside, and a first press the window library flags
        // as a repeat (an earlier release it missed) must still move the soldier.
        if let Some(kc) = dom_code_to_keycode(code) {
            self.input
                .key_event(kc, down, repeat, self.modifiers_shift_or_ctrl);
        }
    }

    /// Turntable and look-picker rectangles use the same logical pixels as their painter.
    fn page_cursor(&self) -> [f64; 2] {
        std::array::from_fn(|i| self.cursor_px[i] * self.page_size[i] as f64 / self.size[i] as f64)
    }

    /// Page uses the platform pointer over its panels and turntable.
    /// Coordinates and hit regions also serve click dispatch.
    pub fn cursor_icon(&self) -> winit::window::CursorIcon {
        use winit::window::CursorIcon;
        if self.page_battle.spawn && self.spawn_page_shown() && !self.pause_menu.is_open {
            if self.page_battle.dragging() {
                return CursorIcon::Grabbing;
            }
            let p = self.page_cursor();
            let r = self.page_battle.layout.figure;
            if p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3] {
                return CursorIcon::Grab;
            }
            let p = to_interface(self.cursor_px[0], self.cursor_px[1], self.size[0] as f64, self.size[1] as f64, self.height);
            if self.spawn_ctrl.view.themed_target(p[0], p[1]).is_some() {
                return CursorIcon::Pointer;
            }
        }
        CursorIcon::Default
    }

    /// Projects window pixels into the shared interface plane for overlay input.
    /// The pause menu's rows light and sound from their own hover (battle.slint). Its hotspots
    /// serve clicks: lighting a row here too, before or after its hover, took that row's sound.
    pub fn handle_cursor_move(&mut self, x_px: f64, y_px: f64) {
        self.cursor_px = [x_px, y_px];
        let pt = to_interface(
            x_px,
            y_px,
            self.size[0] as f64,
            self.size[1] as f64,
            self.height,
        );
        if self.pause_menu.is_open {
            self.pause_menu.move_pointer(pt[0], pt[1], self.height, false);
        } else if self.overlay_route().board_takes_pointer() {
            self.scoreboard_ctrl.input.move_cursor(pt[0], pt[1]);
        } else if self.spawn_page_shown() {
            if self.page_battle.spawn {self.page_battle.pointer(self.page_cursor());}
            self.spawn_ctrl.input.move_cursor(pt[0], pt[1], self.height);
        }
    }

    /// Routes mouse button events to the active 2D overlay or 3D weapon trigger.
    ///
    /// ## Mouse Button Routing
    /// - Converts `self.cursor_px` from window pixels into 1024-wide logical interface
    ///   coordinates via `to_interface`.
    /// - Routes primary clicks (`button == 0`) to `PauseMenu::click`, `SpawnScreenController`,
    ///   or `ScoreboardController` when any of those overlays is open.
    /// - Otherwise forwards `MouseButton::Left` (primary fire), `Right` (secondary/zoom),
    ///   and `Middle` to `self.input.mouse`.
    pub fn handle_mouse_button(
        &mut self,
        button: u8,
        down: bool,
        settings: &mut AppSettingsStore,
    ) {
        if self.scene.spectator.is_some() && !self.is_overlay_open() { return; }
        if self.handle_overlay_binding(InputTrigger::Mouse(button), down, false, settings) { return; }
        let pt = to_interface(
            self.cursor_px[0],
            self.cursor_px[1],
            self.size[0] as f64,
            self.size[1] as f64,
            self.height,
        );
        if self.pause_menu.is_open {
            if button == 0 && down {
                if let Some(replicas) = &self.scene.online {
                    let surface = HudBatchSurface {
                        height: self.height,
                        aspect: self.aspect,
                        batch: &mut self.scene.bridge.hud_model.batch,
                        fonts: &self.scene.bridge.hud_model.fonts,
                        assets: &self.scene.bridge.hud_model.assets,
                        textures: Some(&replicas.hud.names),
                        strings: Some(&replicas.hud.strings),
                    };
                    self.pause_menu
                        .click(pt[0], pt[1], &surface, &settings.player.pause_kv);
                }
            }
            return;
        }
        // An open board takes the click before the spawn page (a board over the wave's wait).
        if self.spawn_ctrl.is_open() && !self.overlay_route().board_takes_pointer() {
            self.input.deployment_button(InputTrigger::Mouse(button), down);
            // Put away for the wave: no click acts on the hidden page (and none fires).
            if self.spawn_waiting_hidden() {return;}
            if self.page_battle.spawn && self.page_battle.button(self.page_cursor(),button,down) {return;}
            if (button == 0 || button == 2) && down {
                let fh = self.scene.bridge.hud_model.fonts[0].height;
                let (height, model, view, port) = (
                    self.height,
                    &self.spawn_ctrl.model,
                    &mut self.spawn_ctrl.view,
                    &self.spawn_port,
                );
                self.spawn_ctrl.input.move_cursor(pt[0], pt[1], height);
                let (_, action) = self.spawn_ctrl.input.button(
                    model,
                    button,
                    true,
                    true,
                    |x, y| view.hit(x, y, height, fh, model, port),
                );
                if action == SpawnInputAction::Spawn {
                    self.commit_spawn();
                }
            }
            return;
        }
        if self.scoreboard_ctrl.model.is_open() {
            if button == 0 && down {
                if let Some(replicas) = &self.scene.online {
                    let surface = HudBatchSurface {
                        height: self.height,
                        aspect: self.aspect,
                        batch: &mut self.scene.bridge.hud_model.batch,
                        fonts: &self.scene.bridge.hud_model.fonts,
                        assets: &self.scene.bridge.hud_model.assets,
                        textures: Some(&replicas.hud.names),
                        strings: Some(&replicas.hud.strings),
                    };
                    let (model, view, port) = (
                        &self.scoreboard_ctrl.model,
                        &self.scoreboard_ctrl.view,
                        &self.scoreboard_port,
                    );
                    self.scoreboard_ctrl.input.click(pt[0], pt[1], |x, y| {
                        view.hit(x, y, model, port, &surface)
                    });
                    let pending: Vec<ScoreboardAction> =
                        std::mem::take(&mut self.scoreboard_ctrl.input.actions);
                    for act in pending {
                        self.scoreboard_ctrl
                            .act(act, &mut self.scoreboard_port, self.height);
                    }
                }
            }
            return;
        }

        self.sync_input_settings(settings);
        self.sync_swbf2_context();
        let mb = match button {
            0 => MouseButton::Left,
            1 => MouseButton::Middle,
            2 => MouseButton::Right,
            3 => MouseButton::Back,
            4 => MouseButton::Forward,
            _ => return,
        };
        self.input.mouse(mb, down);
    }

    /// Routes mouse wheel scroll to the active 2D overlay or 3D weapon cycle.
    ///
    /// Scrolls the spawn class/post list when `SpawnScreenController` is open,
    /// scrolls the scoreboard table when `ScoreboardController` is open, or cycles
    /// the player's active weapon slot in `self.input` during 3D combat.
    pub fn handle_wheel(&mut self, delta_y: f64, settings: &mut AppSettingsStore) {
        if self.scene.spectator.is_some() && !self.is_overlay_open() { return; }
        let route = self.overlay_route();
        if !route.spawn_visible() && !route.board_open && delta_y != 0. {
            let trigger = if delta_y < 0. { InputTrigger::WheelUp } else { InputTrigger::WheelDown };
            if self.handle_overlay_binding(trigger, true, false, settings) {
                self.handle_overlay_binding(trigger, false, false, settings);
                return;
            }
        }
        if route.board_takes_pointer() {
            self.scoreboard_ctrl
                .model
                .scroll(if delta_y > 0.0 { 1 } else { -1 });
        } else if route.spawn_hidden {
            // Put away for the wave: the wheel turns nothing on the hidden page.
        } else if route.spawn_open {
            self.spawn_ctrl
                .input
                .wheel(&self.spawn_ctrl.model, delta_y, true);
        } else if !self.pause_menu.is_open {
            // `delta_y` follows DOM `WheelEvent.deltaY` (`< 0` up, `> 0` down), whereas
            // `Input::wheel(y)` expects `> 0` for `WheelUp` (`NextPrimary`) and `< 0` for `WheelDown`.
            self.sync_swbf2_context();
            self.input.wheel(-delta_y);
        }
    }

    /// The 2004 end table as what the player is looking at: `Some(true)` on the table itself,
    /// `Some(false)` on its DETAILS or AWARDS.
    /// The 2005 end screens keep their own keys (Return and a pad's confirm take the page's
    /// next step), so this is None there.
    pub fn end_board(&self) -> Option<bool> {
        let covered = self.pause_menu.is_open || self.chat.is_open() || self.options_open;
        let model = &self.scoreboard_ctrl.model;
        (!covered && model.state == BoardState::End && model.family == GameFamily::Swbf1)
            .then(|| self.scoreboard_ctrl.model.page == BoardPage::Table)
    }

    /// Whether NEXT can be pressed on an online battle's results; none where they have none.
    pub(super) fn end_board_next(&self) -> Option<bool> {
        self.scoreboard_port.next().map(|next| next.press)
    }

    /// A controller's face button over that table ([`ScoreboardController::pad`]); false when it
    /// is not what the player is looking at.
    pub fn end_board_pad(&mut self, button: ScoreboardPad) -> bool {
        self.end_board().is_some() && self.scoreboard_ctrl.pad(button, &mut self.scoreboard_port, self.height)
    }

    /// Opens the pause menu on `Escape` or focus loss, or switches scoreboard pages for the gate.
    ///
    /// Used by `--script gate` to deterministically open the scoreboard and cycle through
    /// [`BoardPage::Table`] (`11-ia-nab2-scoreboard.png`), [`BoardPage::Details`]
    /// (`12-ia-nab2-scoreboard-details.png`), and [`BoardPage::Awards`]
    /// (`13-ia-nab2-scoreboard-awards.png`).
    pub fn set_scoreboard_page(&mut self, page: BoardPage) {
        self.sync_ports_cold("Player 1");
        if !self.scoreboard_ctrl.model.is_open() {
            if let Some(replicas) = &self.scene.online {
                let surface = HudBatchSurface {
                    height: self.height,
                    aspect: self.aspect,
                    batch: &mut self.scene.bridge.hud_model.batch,
                    fonts: &self.scene.bridge.hud_model.fonts,
                    assets: &self.scene.bridge.hud_model.assets,
                    textures: Some(&replicas.hud.names),
                    strings: Some(&replicas.hud.strings),
                };
                self.scoreboard_ctrl.peek(
                    &self.scoreboard_port,
                    &surface,
                    false,
                    false,
                );
            }
        }
        match page {
            BoardPage::Table => {
                if self.scoreboard_ctrl.model.page != BoardPage::Table {
                    self.scoreboard_ctrl
                        .act(ScoreboardAction::Back, &mut self.scoreboard_port, self.height);
                }
            }
            BoardPage::Details => {
                self.scoreboard_ctrl.act(
                    ScoreboardAction::Details,
                    &mut self.scoreboard_port,
                    self.height,
                );
            }
            BoardPage::Players => {
                self.scoreboard_ctrl.act(
                    ScoreboardAction::Players,
                    &mut self.scoreboard_port,
                    self.height,
                );
            }
            BoardPage::Awards => {
                if self.scoreboard_ctrl.model.state != BoardState::End {
                    self.scoreboard_port.inner.state = MatchStateFlags {
                        over: true,
                        game_over: true,
                        finished: true,
                    };
                    self.scoreboard_ctrl.ended = true;
                    self.scoreboard_ctrl
                        .model
                        .open(BoardState::End, &self.scoreboard_port);
                }
                self.scoreboard_ctrl.act(
                    ScoreboardAction::Awards,
                    &mut self.scoreboard_port,
                    self.height,
                );
            }
        }
    }

    /// Opens the pause confirmation popup (`ConfirmKind`) for automated testing/screenshots.
    ///
    /// Ensures `self.pause_menu` is open and invokes `PauseMenu::ask(kind, &surface)`
    /// to display the `YES` / `NO` confirmation modal (e.g. `ConfirmKind::Quit` for
    /// `17-ia-bes1-pause-quit.png`).
    pub fn open_pause_confirm(&mut self, kind: ConfirmKind) {
        if !self.pause_menu.is_open {
            self.pause_menu.open("key", self.height);
        }
        if let Some(replicas) = &self.scene.online {
            let surface = HudBatchSurface {
                height: self.height,
                aspect: self.aspect,
                batch: &mut self.scene.bridge.hud_model.batch,
                fonts: &self.scene.bridge.hud_model.fonts,
                assets: &self.scene.bridge.hud_model.assets,
                textures: Some(&replicas.hud.names),
                strings: Some(&replicas.hud.strings),
            };
            self.pause_menu.ask(kind, &surface);
        }
    }
}

/// Maps a DOM `KeyboardEvent.code` string (e.g. `"KeyW"`, `"Space"`, `"F1"`) to a
/// `winit::keyboard::KeyCode` for 3D movement, vehicle controls, and camera view toggles.
///
/// Translates DOM `KeyboardEvent.code` strings back into `winit::keyboard::KeyCode`
/// values consumed by `crate::input::Input::key` for 3D soldier/vehicle controls.
fn dom_code_to_keycode(code: &str) -> Option<KeyCode> {
    crate::input::dom_code_to_keycode(code)
}

/// The flight command's `invert`. Both games raise the nose when the mouse moves up, as their view does on foot. The
/// flag, which every server and recording reads, means the other direction when it is off: so it is on unless the
/// player inverts.
fn flight_invert(settings: &bfe_interface::Settings) -> bool {
    !settings.get_bool("invertFlightY")
}

// HudInput.facts in src/hud-input.js rewrites layer facts every frame. A
// closed spawn screen releases its battlefield map so HudModel draws the
// bottom-left minimap. Online and Instant Action share this boundary.
fn reset_hud_layer(input: &mut [f64]) {
    for at in [
        H::LAYER,
        H::SPAWN_MAP,
        H::VIEW_TEAMS,
        H::HIDE_TEAMS,
        H::FLIP,
        H::COVERED,
    ] {
        input[at] = 0.;
    }
}

/// Records a post-change refusal reason and uncommits the spawn screen only while the change
/// screen is still open, so a late refusal never cancels a spawn click made on the death screen.
fn apply_change_refusal(
    change: &mut change_screen::ChangeScreen,
    spawn_ctrl: &mut SpawnScreenController,
    reason: String,
) {
    if change.refused(reason, spawn_ctrl.model.class_index) {
        spawn_ctrl.uncommit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // A join waiting on a server that loads its next battle (every reply in the loading state)
    // ends at once when the player leaves the loading screen (the flag Escape or the controller's
    // back sets), not at the wait's 90 s bound.
    #[test]
    fn a_join_waiting_on_a_server_loading_its_next_battle_ends_at_once_when_left() {
        use bfe_transport::layout::network_contract as contract;
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let body = serde_json::json!({"id": "ab".repeat(32), "protocol": contract::PROTOCOL, "profile": contract::PROFILE,
            "simulation": contract::SIMULATION, "content": "c", "query": "?map=nab2", "state": "loading",
            "next": {"query": "?map=kas2&match=ab", "delayMs": 0}, "loadingMap": "kas2"}).to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let (mut request, mut n) = ([0u8; 1024], 0);
                while !request[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut request[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(got) => n += got,
                    }
                }
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let leave = std::sync::Arc::clone(&cancelled);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(600));
            leave.store(true, Ordering::Release);
        });
        // No library and no identity here: a join that went past the loading reply would fail on them.
        let root = std::env::temp_dir().join("bfe-join-cancel-absent");
        let started = std::time::Instant::now();
        let result = join_targets(
            &[address],
            true,
            &cancelled,
            |target| crate::online::info::prepare_for_role(target, &root, &root.join("identity"), "Pilot", None, None, false, bfe_family::Gate::BUILT),
            |ready| ready.0.next.as_ref().map(|next| next.query.clone()),
            |_| {},
        );
        assert_eq!(result.err().as_deref(), Some(JOIN_CANCELLED));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "left after {:?}", started.elapsed());
    }

    // A closed port ends the direct attempt after one round, for the caller's other way; a
    // server that answers anything keeps it.
    #[test]
    fn a_closed_port_leaves_the_join_to_its_other_way() {
        use crate::online::info::PrepareError;
        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let mut asked = 0;
        let targets = ["192.0.2.1:1".to_string(), "192.0.2.2:1".to_string()];
        let closed = join_targets(&targets, true, &cancelled, |_| {
            asked += 1;
            Err::<(), _>(PrepareError::Failed("cannot reach server information endpoint".into()))
        }, |_| None, |_| {});
        assert_eq!((closed.err().as_deref(), asked), (Some(NOT_REACHED), 2));
        let answered = join_targets(&targets, true, &cancelled, |target| {
            Err::<(), _>(PrepareError::Failed(if target == "192.0.2.1:1" { "cannot reach server information endpoint" } else { "server information request failed" }.into()))
        }, |_| None, |_| {});
        assert_eq!(answered.err().as_deref(), Some("server information request failed"));
        let left = join_targets(&targets[..1], true, &cancelled, |_| {
            cancelled.store(true, std::sync::atomic::Ordering::Release);
            Err::<(), _>(PrepareError::Failed("cannot reach server information endpoint".into()))
        }, |_| None, |_| {});
        assert_eq!(left.err().as_deref(), Some(JOIN_CANCELLED));
    }

    // The whole join of a direct-only server whose listed port is closed: the online service
    // carries one offer, and the game connects on the address the server's answer names.
    #[test]
    fn a_direct_only_server_behind_a_closed_port_is_joined_through_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        // The directory's address and the profile are read from the environment.
        for tcp in [false, true] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            let directory = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
            if tcp { command.env("BFE_TEST_TCP_ONLY", "1"); }
            let out = command.args(["--ignored", "--exact", "--nocapture", "app::battle::tests::closed_port_join"])
                .env("BFE_MASTER_URL", format!("http://{directory}"))
                .env("XDG_DATA_HOME", dir.path()).env("XDG_CONFIG_HOME", dir.path()).env("APPDATA", dir.path())
                .output().unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
        }
    }

    #[test]
    #[ignore = "run in its own process by a_direct_only_server_behind_a_closed_port_is_joined_through_the_directory"]
    fn closed_port_join() {
        use bfe_transport::layout::network_contract as contract;
        use std::io::{Read, Write};
        let identity = bfe_transport::crypto::Identity::generate().unwrap();
        let id = identity.id_hex();
        let mut game = bfe_server::udp_server::UdpGameServer::bind(0, Some("127.0.0.1"), identity, 8, 8, 100_000,
            "content".into(), "fingerprint".into()).unwrap();
        let port = game.port();
        // The router takes TCP connections only in the second case.
        // Windows reserves some TCP ports, so look for a port that is free for both.
        let (shut, tcp) = (0..50).find_map(|_| {
            let udp = std::net::UdpSocket::bind("127.0.0.1:0").ok()?;
            let tcp = std::net::TcpListener::bind(udp.local_addr().ok()?).ok()?;
            Some((udp, tcp))
        }).unwrap();
        let row = serde_json::json!({"id": id, "name": "Behind a router", "relayPolicy": "never",
            "endpoints": [{"address": "127.0.0.1", "port": shut.local_addr().unwrap().port(), "transport": "udp"}],
            "protocol": contract::PROTOCOL, "simulation": contract::SIMULATION, "content": "content",
            "query": "?map=nab2&side=rep&match=ab", "rotation": ["swbf1/nab2:rep:conquest"],
            "battle": {"map": "nab2", "side": "rep", "era": "cw", "mode": "conquest"}, "players": 1, "maxPlayers": 64});
        let entry: bfe_online::ServerEntry = serde_json::from_value(row.clone()).unwrap();
        if std::env::var_os("BFE_TEST_TCP_ONLY").is_some() {
            let mut info = row.clone();
            info["profile"] = contract::PROFILE.into();
            info["fingerprint"] = "fingerprint".into();
            std::thread::spawn(move || {
                let (mut stream, _) = tcp.accept().unwrap();
                let mut request = [0; 4096];
                let _ = stream.read(&mut request).unwrap();
                let body = info.to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
        } else {
            drop(tcp);
        }
        let address = std::env::var("BFE_MASTER_URL").unwrap();
        let http = std::net::TcpListener::bind(address.strip_prefix("http://").unwrap()).unwrap();
        let server_id = id.clone();
        std::thread::spawn(move || {
            for stream in http.incoming() {
                let (mut stream, row, id) = (stream.unwrap(), row.to_string(), server_id.clone());
                std::thread::spawn(move || {
                    let mut buf = [0; 4096];
                    let n = stream.peek(&mut buf).unwrap();
                    if buf[..n].starts_with(b"GET /v1/signal?") {
                        let mut link = tungstenite::accept(stream).unwrap();
                        while let Ok(message) = link.read() {
                            let Ok(offer) = serde_json::from_str::<serde_json::Value>(message.to_text().unwrap_or("")) else { continue };
                            let offered: serde_json::Value = serde_json::from_str(offer["payload"].as_str().unwrap()).unwrap();
                            assert_eq!((offer["to"].as_str(), offered["udp"].as_i64()), (Some(id.as_str()), Some(1)));
                            let payload = serde_json::json!({"type": "answer", "udp": 1, "nonce": offered["nonce"],
                                "battle": "?map=nab2&side=rep&match=ab",
                                "candidates": [{"address": "127.0.0.1", "port": port, "kind": "srflx"}]}).to_string();
                            let answer = serde_json::json!({"from": id, "type": "answer", "payload": payload}).to_string();
                            link.send(tungstenite::Message::Text(answer.into())).unwrap();
                        }
                        return;
                    }
                    // Closing with part of a request unread makes Windows drop the answer.
                    let mut n = stream.read(&mut buf).unwrap();
                    let head = loop {
                        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                        let length = |lines: &str| lines.lines().filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
                        if head.split_once("\r\n\r\n").is_some_and(|(lines, body)| body.len() >= length(lines)) { break head; }
                        n += stream.read(&mut buf[n..]).unwrap();
                    };
                    let body = if head.starts_with("GET /v1/servers/") { row }
                        else { assert!(head.starts_with("POST /v1/signal-ticket"), "{head}"); r#"{"ticket":"t","expires":0}"#.into() };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                });
            }
        });
        let launch = bfe_shell::screens::resolve_server_join(&entry, bfe_shell::screens::MultiplayerKind::Online, "Pilot");
        assert_eq!(launch.direct_targets().len(), 1);
        // The player has prepared no map, so this battle is sat out and nothing is loaded.
        let content = std::path::PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap()).join("no-content");
        let settings = AppSettingsStore::load(crate::app::settings::current_desktop_paths());
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 256, capabilities: 0 };
        let started = std::time::Instant::now();
        let mut joined = BattleController::prepare_online(&content, launch, None, &settings, textures, Default::default(), |_, _| {}).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(8), "{:?}", started.elapsed());
        assert_eq!(joined.target, format!("{}{id}", crate::online::info::LISTED));
        while !joined.endpoint.ready() {
            assert!(started.elapsed() < std::time::Duration::from_secs(15), "{:?}", joined.endpoint.waiting_reason());
            joined.endpoint.pump(&mut |_, _, _, _| {}).unwrap();
            game.poll(|_| false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(joined.endpoint.path().map(|p| p.port()), Some(port));
    }

    #[test]
    fn the_spawn_screen_waits_for_permission_to_switch_teams() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let mut port = LiveSpawnPort::from_hud_meta(&[], &[], &std::collections::HashMap::new(), "");
        assert!(port.human.can_switch_teams, "local battle");
        for (welcomed, allowed) in [(false, true), (true, false), (true, true)] {
            receiver.welcomed = welcomed;
            receiver.team_select = allowed;
            port.sync_team_permission(&receiver);
            assert_eq!(port.human.can_switch_teams, welcomed && allowed);
        }
    }

    #[test]
    fn a_space_gunner_can_boost_a_steered_round() {
        use crate::input::BattleInput;
        use crate::local::space::{self, Frame, History};
        use winit::keyboard::KeyCode;

        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.space = Some(History::new(Default::default()));
        let mut frame = Frame { tick: 1, mount: Some(3), mount_seat: 1,
            own_rocket: Some([[0.; 3]; 3]), ..Frame::default() };
        receiver.space.as_mut().unwrap().publish(&mut frame);
        let seat = swbf2_context(&receiver, &[]);
        assert_eq!(seat, ControlContext::Turret, "steering keeps the gun's controls");
        let mut input = BattleInput::default();
        input.set_profile(bfe_family::GameFamily::Swbf2, &bfe_interface::Settings::new());
        input.set_context(seat);
        input.controller.occupy(GameFamily::Swbf2, seat);
        input.controller.axes = [0., 0., 0.8, 0.];
        for pad in [false, true] {
            for down in [true, false] {
                if pad {
                    input.controller.gunner_boost = down;
                } else {
                    input.key(KeyCode::ShiftLeft, down);
                }
                let ((cmd, look, mut flight, _), _) = input.sample_battle(3, 1, true, 1., 1., false);
                input.gunner_boost(&mut flight);
                let controls = space::controls(&cmd, &look, &flight, Default::default());
                assert_eq!(controls.flight.boost, down);
                assert!(controls.mouse[0] != 0., "the look stick still steers");
                assert_eq!(flight.actions, 0);
            }
        }
        // Another seat, a menu or a lost window lets go of it.
        input.controller.gunner_boost = true;
        input.release_controller();
        assert!(!input.controller.gunner_boost);
    }

    #[test]
    fn controls_follow_the_owned_class_and_occupied_seat() {
        use bfe_presentation::network_layout::net_kind;
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let class = HudClassMeta { jedi_controls: true, registry_id: 7, team: 1, roster_order: 0,
            side: String::new(), class_name: String::new(), display_name: String::new(), weapons: vec![], weapon_ids: vec![] };
        let classes = [class];
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Infantry);
        receiver.own.class = 7;
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Jedi);
        receiver.own.mount_kind = net_kind::VEHICLE;
        receiver.own.mount = Some((4, 2, 0));
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Vehicle);
        receiver.own.flight = Some(1);
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Starfighter);
        receiver.own.mount = Some((4, 2, 1));
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Turret);
        receiver.own.mount_kind = net_kind::TURRET;
        receiver.own.mount = Some((4, 2, 0));
        assert_eq!(swbf2_context(&receiver, &classes), ControlContext::Turret);
        // A space craft's seats agree with the battle screen's: only the pilot flies.
        assert_eq!(space_seat_context(Some(3), 0), Some(ControlContext::Starfighter));
        assert_eq!(space_seat_context(Some(3), 2), Some(ControlContext::Turret));
        assert_eq!(space_seat_context(None, 2), None);
    }

    #[test]
    fn mission_team_order_drives_spawn_classes() {
        let class = |team, side: &str, name: &str, id, order| HudClassMeta {
            jedi_controls: false,
            team,
            side: side.into(),
            class_name: name.into(),
            registry_id: id,
            roster_order: order,
            display_name: name.into(),
            weapons: vec![],
            weapon_ids: vec![],
        };
        let classes = [
            class(2, "rep", "rep_soldier", 4, 0),
            class(1, "cis", "cis_assault", 8, 1),
            class(1, "cis", "cis_soldier", 7, 0),
        ];
        let port =
            LiveSpawnPort::from_hud_meta(&classes, &[], &std::collections::HashMap::new(), "cw");
        // A fresh human has no remembered post. Seeding the first entry here
        // bypasses the model's front-line choice on every map.
        assert_eq!(port.human.post, None);
        assert_eq!(port.teams[0].side, "cis");
        assert_eq!(port.teams[1].side, "rep");
        assert_eq!(port.class_registry_ids[0], vec![7, 8]);
        assert_eq!(port.rosters[1][0].class_name, "rep_soldier");
    }

    #[test]
    fn respawn_keeps_the_authoritative_side() {
        let mut port =
            LiveSpawnPort::from_hud_meta(&[], &[], &std::collections::HashMap::new(), "cw");
        port.sync_from_hud(&[[0.; 4]; 8], &[], &HudOwnSummary::default(), false, 2);
        assert_eq!(port.human_state().team, 2);
        assert_eq!(port.human_state().phase, "awaiting");
        for (phase, ended, expected) in [
            (0, false, "unspawned"),
            (1, false, "alive"),
            (2, false, "dying"),
            (3, false, "awaiting"),
            (2, true, "ended"),
        ] {
            let summary = HudOwnSummary {
                valid: true,
                phase,
                ended,
                ..Default::default()
            };
            port.sync_from_hud(&[[0.; 4]; 8], &[], &summary, false, 1);
            assert_eq!(port.human_state().phase, expected);
        }
    }

    // A battle whose mission hides its posts (Capture the Flag) opens the
    // screen with none selected: SPAWN then deploys at a post the authority
    // lists for the player's team, else one his team holds, never at the
    // list's first post when that is the enemy's.
    #[test]
    fn a_spawn_naming_no_post_deploys_at_a_post_of_the_players_team() {
        let meta = |id, name: &str, team| HudPostMeta { map_number: None, mapped: true, id, name: name.into(), display_name: String::new(), position: [0.; 3], team, active: true, switch_radius: 0., spawnable: true };
        let metas = [meta(1, "east_yard", 2), meta(2, "west_yard", 1), meta(3, "dock", 2), meta(4, "mill", 1)];
        let mut port = LiveSpawnPort::from_hud_meta(&[], &metas, &std::collections::HashMap::new(), "cw");
        let request = |port: &mut LiveSpawnPort, post: &str| {
            port.request(&SpawnRequest { team: 1, class_name: "yard_guard".into(), post: post.into() });
            port.pending_spawn.take().unwrap().post_reg_id
        };
        assert_eq!(request(&mut port, ""), 2, "a post his team holds, not the enemy's first one");
        let mut summary = HudOwnSummary { valid: true, team: 1, post_count: 1, ..Default::default() };
        summary.posts[0] = 4;
        port.sync_from_hud(&[[0.; 4]; 8], &metas, &summary, false, 1);
        assert_eq!(request(&mut port, ""), 4, "the authority's eligible post first");
        assert_eq!(request(&mut port, "west_yard"), 2, "a named post stays");
    }

    #[test]
    fn a_late_change_refusal_never_uncommits_a_death_screen_spawn() {
        use bfe_battle_ui::spawn::SpawnState;
        let classes = [HudClassMeta {
            jedi_controls: false,
            team: 1,
            side: "rep".into(),
            class_name: "rep_inf_rifleman".into(),
            registry_id: 1,
            roster_order: 0,
            display_name: "Clone Trooper".into(),
            weapons: vec![],
            weapon_ids: vec![],
        }];
        let metas = [HudPostMeta {
            map_number: None, mapped: true,
            id: 2,
            name: "west_yard".into(),
            display_name: "West Yard".into(),
            position: [0.; 3],
            team: 1,
            active: true,
            switch_radius: 5.0,
            spawnable: true,
        }];
        let mut port = LiveSpawnPort::from_hud_meta(
            &classes,
            &metas,
            &std::collections::HashMap::new(),
            "cw",
        );
        let mut summary = HudOwnSummary {
            valid: true,
            team: 1,
            phase: 1,
            post_count: 1,
            ..Default::default()
        };
        summary.posts[0] = 2;
        port.sync_from_hud(&[[0.; 4]; 8], &metas, &summary, false, 1);

        let mut spawn_ctrl = SpawnScreenController::for_mission(768.0);
        let mut screens = change_screen::Screens {
            was_alive: true,
            ..Default::default()
        };

        // Open the change-unit screen while alive and commit a class pick.
        screens.change.open("west_yard".into());
        spawn_ctrl.open(&mut port, OpenReason::Start, 768.0);
        assert!(spawn_ctrl.spawn(&mut port).is_some());
        assert_eq!(spawn_ctrl.model.state, SpawnState::Committed);
        screens.change.asked(4.0);

        // A refusal while the change screen is open uncommits and records the reason.
        apply_change_refusal(
            &mut screens.change,
            &mut spawn_ctrl,
            "already that class".into(),
        );
        assert!(screens.change.is_open());
        assert_eq!(screens.change.reason(), Some("already that class"));
        assert_eq!(spawn_ctrl.model.state, SpawnState::Choosing);

        // Player retries on the change screen, then falls before the answer arrives.
        assert!(spawn_ctrl.spawn(&mut port).is_some());
        assert_eq!(spawn_ctrl.model.state, SpawnState::Committed);
        screens.change.asked(4.0);
        let dying = change_screen::Facts {
            alive: false,
            generation: 4.0,
            dying: true,
            first_life_spawned: true,
            death_screen: true,
            dt: 1.0 / 60.0,
        };
        for _ in 0..180 {
            let acts = screens.frame(&dying, spawn_ctrl.is_open());
            if acts.close {
                spawn_ctrl.close(&mut port);
            }
        }
        assert!(!screens.change.is_open());
        assert!(!spawn_ctrl.is_open());

        // Dying hold ends, death screen opens, and the player clicks SPAWN.
        summary.phase = 3;
        port.sync_from_hud(&[[0.; 4]; 8], &metas, &summary, false, 1);
        let awaiting = change_screen::Facts { dying: false, ..dying };
        let acts = screens.frame(&awaiting, spawn_ctrl.is_open());
        assert!(acts.open_death);
        spawn_ctrl.open(&mut port, OpenReason::Death, 768.0);
        assert!(spawn_ctrl.spawn(&mut port).is_some());
        assert_eq!(spawn_ctrl.model.state, SpawnState::Committed);

        // A late refusal from the earlier post-change request must leave the death-screen spawn committed.
        apply_change_refusal(
            &mut screens.change,
            &mut spawn_ctrl,
            "not enough room to unfold here".into(),
        );
        assert!(!screens.change.is_open());
        assert_eq!(screens.change.reason(), None);
        assert_eq!(spawn_ctrl.model.state, SpawnState::Committed);
    }

    #[test]
    fn mobile_spawn_choice_follows_live_position_and_authority_eligibility() {
        let mut meta = HudPostMeta {
            map_number: None, mapped: true,
            id: 22, name: "transport-14".into(), display_name: "AT-AT".into(),
            position: [158., -6., 119.], team: 1, active: false, switch_radius: 0., spawnable: true,
        };
        let mut port = LiveSpawnPort::from_hud_meta(&[], &[meta.clone()], &std::collections::HashMap::new(), "gcw");
        assert!(!port.posts(1)[0].eligible);
        let mut summary = HudOwnSummary { valid: true, team: 1, post_count: 1, ..Default::default() };
        summary.posts[0] = 22;
        meta.active = true;
        port.sync_from_hud(&[[0.; 4]; 8], &[meta.clone()], &summary, false, 1);
        assert!(port.posts(1)[0].eligible);
        meta.position[0] += 20.;
        port.sync_from_hud(&[[0.; 4]; 8], &[meta.clone()], &summary, false, 1);
        assert_eq!(port.posts(1)[0].position, meta.position);
        summary.post_count = 0;
        port.sync_from_hud(&[[0.; 4]; 8], &[meta.clone()], &summary, false, 1);
        assert!(!port.posts(1)[0].eligible);
        summary.post_count = 1;
        // Server eligibility also covers allied or captured posts. The
        // pointer should accept exactly the posts available to the keyboard.
        summary.team = 2;
        port.sync_from_hud(&[[0.; 4]; 8], &[meta.clone()], &summary, false, 2);
        assert!(port.posts(2)[0].eligible);
        assert_eq!(port.post_target(2, 0), Some(SpawnHitTarget::PostIndex(0)));
        meta.active = false;
        port.sync_from_hud(&[[0.; 4]; 8], &[meta], &summary, false, 2);
        assert!(!port.posts(2)[0].eligible);
        assert!(port.post_target(2, 0).is_none());
    }

    #[test]
    fn scoreboard_uses_published_characters_instead_of_visible_units() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        let bytes = [
            2, 0, 0, 0, 2, 1, 1, 7, 0, 1, 0, 3, 0, 4, 0, 1, 0, 1, 6, b'P', b'l', b'a', b'y', b'e',
            b'r', 2, 0, 2, 0, 0, 0, 5, 0, 1, 0, 255, 255, 0, 3, b'B', b'o', b't',
        ];
        receiver.roster.receive(4, 70000, &bytes).unwrap();
        receiver.roster.local = Some(0);
        let mut board = LiveScoreboardPort::new(true, "cw");
        board.sync_published_roster(&receiver, false, &Default::default(), "Player");
        let rows = board.roster();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "Player");
        assert_eq!((rows[0].kills, rows[0].deaths, rows[0].points), (5, 3, 4));
        assert!(rows[0].human && rows[0].local);
        assert_eq!(rows[0].ping, Some(1));
        assert_eq!(board.players().unwrap().len(), 1);
        assert!(!rows[1].human);
    }

    #[test]
    fn end_table_keeps_the_local_character_after_the_first_64_rows() {
        let mut receiver = Receiver::new(serde_json::Value::Null);
        // Character 70 follows the prepared AI stock. Its local transport has
        // no link, while slot zero is an unrelated unassigned human.
        for start in (0..72usize).step_by(12) {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&72u16.to_le_bytes());
            bytes.extend_from_slice(&(start as u16).to_le_bytes());
            bytes.push(12);
            for slot in start..start + 12 {
                bytes.extend_from_slice(&[if slot == 0 || slot == 70 { 0 } else { 1 }, 0]);
                for n in if slot == 70 { [7u16, 1, 3, 4] } else { [0; 4] } {
                    bytes.extend_from_slice(&n.to_le_bytes());
                }
                bytes.extend_from_slice(&u16::MAX.to_le_bytes());
                bytes.extend_from_slice(&[0, 3, b'B', b'o', b't']);
            }
            receiver
                .roster
                .receive(4, 70000 + (start / 12) as u32, &bytes)
                .unwrap();
        }
        receiver.roster.local = Some(70);
        receiver.own.team = 2;
        let mut board = LiveScoreboardPort::new(false, "cw");
        board.sync_published_roster(&receiver, false, &Default::default(), "Pilot");
        let rows = board.roster();
        assert_eq!(rows.len(), 71);
        let human = rows.iter().find(|r| r.local).unwrap();
        assert_eq!(
            (human.slot, human.team, human.name.as_str()),
            (70, 2, "Pilot")
        );
        assert!(human.human);
        assert_eq!((human.kills, human.deaths, human.points), (5, 3, 4));
        assert!(!rows.iter().any(|r| r.slot == 0));
        receiver.roster.local = None;
        board.sync_published_roster(&receiver, false, &Default::default(), "Spectator");
        assert!(!board.roster().iter().any(|r| r.local));
    }

    #[test]
    fn spawn_close_restores_javascript_minimap_at_both_resolutions() {
        use bfe_render::hud_model::HudModel;
        for (width, height) in [(1280., 720.), (1920., 1080.)] {
            let mut hud = HudModel::new();
            let h = interface_height(width, height);
            hud.input[H::HEIGHT] = h;
            hud.input[H::MAP] = 1.;
            hud.input[H::PLAYER] = 1.;
            hud.input[H::MAP_IMAGE] = A::MAP_MASK as f64;
            hud.input[H::MAP_HALF] = 500.;
            for asset in &mut hud.assets {
                asset.ready = true;
            }
            // A frame after spawn used to retain these, drawing the 419.84
            // unit spawn map on the right instead of the 143.36 unit minimap.
            hud.input[H::LAYER] = 1.;
            hud.input[H::SPAWN_MAP] = 1.;
            reset_hud_layer(&mut hud.input);
            hud.build(0);
            let draw = hud
                .batch
                .draws
                .iter()
                .find(|d| d.texture == A::MAP_MASK)
                .unwrap();
            let first = draw.first / 6 * 12;
            let positions = &hud.batch.position[first..first + 12];
            // Frozen interface/space.js anchorMatrix and HudModel.map math:
            // left = 5%, width = 143.36 / 1024, bottom = 95% of the canvas.
            let xs: Vec<f64> = positions
                .as_chunks::<3>().0.iter()
                .map(|p| (p[0] as f64 / 1024. + 0.5) * width)
                .collect();
            let ys: Vec<f64> = positions
                .as_chunks::<3>().0.iter()
                .map(|p| (0.5 - p[1] as f64 / 768.) * height)
                .collect();
            let left = xs.iter().copied().fold(f64::INFINITY, f64::min);
            let right = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let bottom = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            assert!((left - width * 0.05).abs() < 0.001);
            assert!((right - left - width * 143.36 / 1024.).abs() < 0.001);
            assert!((bottom - height * 0.95).abs() < 0.001);
        }
    }
}

impl Drop for BattleController {
    fn drop(&mut self){
        if self.scene.bridge.r.core.profile.enabled {
            if let Some(stats)=self.world_tick_stats() {eprintln!("graphics world tick: {:?}",stats);}
        }
        self.scene.finish_profile();
        self.page_battle.dispose(&self.scene);
    }
}

#[cfg(test)]
mod hero_key_tests {
    use super::{hero_offer_key, HeroKey};

    // The hero offer's keys act only on an open offer: Decline closes it (first, when both come together);
    // Accept leaves a living soldier for the deployment screen, or picks the hero's row there.
    #[test]
    fn the_offer_keys_follow_the_game() {
        assert_eq!(hero_offer_key(false, true, false, true, true), HeroKey::Nothing);
        assert_eq!(hero_offer_key(true, true, false, false, true), HeroKey::Decline);
        assert_eq!(hero_offer_key(true, true, false, true, true), HeroKey::Decline);
        assert_eq!(hero_offer_key(true, true, false, true, false), HeroKey::LeaveSoldier);
        assert_eq!(hero_offer_key(true, false, true, true, false), HeroKey::PickRow);
        assert_eq!(hero_offer_key(true, false, false, true, false), HeroKey::Nothing, "dying: the screen comes by itself");
        assert_eq!(hero_offer_key(true, true, false, false, false), HeroKey::Nothing);
    }

    // The offer names the keys the player has: by default F1 and F2 (the keys the game's text names, though Page
    // Up and Page Down are bound ahead of them); rebound, the new binding's leading key.
    #[test]
    fn the_offer_names_the_players_bindings() {
        let mut settings = bfe_interface::Settings::default();
        assert_eq!(crate::app::battle::screens::hero_key_captions(&settings, |_| None), ["F1".to_string(), "F2".to_string()]);
        let mut accept = std::collections::BTreeMap::new();
        accept.insert("presses.accept".to_string(), vec!["KeyK".to_string()]);
        settings.swbf2_bindings.insert(bfe_interface::hotkeys::ControlContext::Infantry, accept);
        assert_eq!(crate::app::battle::screens::hero_key_captions(&settings, |_| None), ["K".to_string(), "F2".to_string()]);
    }
}

#[cfg(test)]
mod startup_policy_tests {
    use super::initial_policy;
    #[test]
    #[ignore = "requires the prepared mission_setup_fixture.py test copy"]
    fn a_setup_draw_reaches_the_menu_loading_error_before_opening_a_scene() {
        use super::*;
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SETUP_TEST_CONTENT").unwrap());
        // The menu hands Instant Action the content folder, which holds the 2005 copy at
        // swbf2/.content, so the test copy must be made there.
        let folder = root.parent().and_then(std::path::Path::parent).unwrap();
        assert_eq!(bfe_content::layout::family_dir(folder, GameFamily::Swbf2), root,
            "BFE_SETUP_TEST_CONTENT must name <folder>/swbf2/.content");
        let mut request = BattleRequest::single("swbf2/tat2", Some("gcw")).unwrap();
        request.mode = "eli".into();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 512, capabilities: 0 };
        let played = crate::app::instant::battle_root(folder, request.battle_at(0));
        let error = BattleController::prepare_instant_action(played, request, 0, &BotSettings::default(),
            IaPlayer { audio_language: "", name: "Player", career: None }, textures, |_| panic!("setup draw sent a scene")).err().unwrap();
        let common: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("common/common.json")).unwrap()).unwrap();
        let label = |key| common["strings"][bfe_content::zero_hash::fnv1a_hex(key)].as_str().unwrap();
        let expected = format!("{} ({}) could not start. The battle ended in a draw.",
            label("mapname.name.tat2"), label("modename.name.elimination"));
        assert!(error.contains(&expected), "{error}");
        assert!(!error.contains("tat2g_eli"));
    }

    #[test]
    fn menu_launch_uses_the_selected_missions_roster_for_both_eras() {
        let source = serde_json::json!({"missions": {
            "battle_cw": {"mission": {"era": "cw", "sides": ["cis", "rep"], "teams": {
                "1": {"classes": [["cis_soldier", 1]]},
                "2": {"classes": [["rep_soldier", 1], [bfe_content::mission::DEFAULT_UNIT, 1]]}
            }}},
            "battle_gcw": {"mission": {"era": "gcw", "sides": ["imp", "all"], "teams": {
                "1": {"classes": [["imp_soldier", 1]]},
                "2": {"classes": [["all_soldier", 1]]}
            }}}
        }});
        let source = bfe_content::json::parse(&source.to_string()).unwrap();
        let cw = initial_policy(&source, "cw");
        assert_eq!(
            (cw.side.as_str(), cw.class_name.as_str(), cw.team),
            ("rep", "rep_soldier", 2.)
        );
        let gcw = initial_policy(&source, "gcw");
        assert_eq!(
            (gcw.side.as_str(), gcw.class_name.as_str(), gcw.team),
            ("imp", "imp_soldier", 1.)
        );
        assert!(cw.screen && gcw.screen);
    }
}

/// The player's bot settings as the options screen keeps them (reads
/// the same four: aiMode, aiDifficulty, aiHeroes, battleSize).
#[derive(Clone, Debug, Default)]
pub struct BotSettings {
    pub mode: String,
    pub difficulty: String,
    pub heroes: bool,
    pub size: String,
    pub friendly_fire: bool,
}
impl BotSettings {
    pub fn read(settings: &bfe_interface::Settings) -> Self {
        Self {
            mode: settings.get_string("aiMode"),
            difficulty: settings.get_string("aiDifficulty"),
            heroes: settings.get_bool("aiHeroes"),
            size: settings.get_string("battleSize"),
            friendly_fire: settings.get_bool("friendlyFire"),
        }
    }
}

/// The AI a battle fields, in a bug report's words: its type and difficulty as the battle reads
/// them ([`bfe_sim::world::admit::Bots::read`]: easy, hard, else medium), or off.
fn ai_words(bots: &BotSettings) -> String {
    if bots.mode == "off" {
        return "AI off".to_string();
    }
    let kind = if bots.mode == "enhanced" { "Enhanced" } else { "Classic" };
    let level = match bots.difficulty.to_ascii_lowercase().as_str() {
        "easy" => "easy",
        "hard" => "hard",
        _ => "medium",
    };
    format!("{kind} AI, {level}")
}

/// [`ai_words`] for a battle known by its world options (a replay of an Instant Action battle).
pub(super) fn ai_words_of(options: &bfe_sim::world::admit::Options) -> String {
    if !options.bots.fielded {
        return "AI off".to_string();
    }
    let kind = if options.enhanced { "Enhanced" } else { "Classic" };
    let level = match options.bots.tier { 1 => "easy", 3 => "hard", _ => "medium" };
    format!("{kind} AI, {level}")
}

/// A 2004 battle's bots with Instant Action's AI units per team: a share of the
/// map's own count (the game's 16 is all of it; a 2004 map fields no more than
/// its own), else the Options screen's battle size. Zero fields no bots.
fn swbf1_population(bots: bfe_sim::world::admit::Bots, units_per_team: Option<u32>) -> bfe_sim::world::admit::Bots {
    match units_per_team {
        Some(0) => bfe_sim::world::admit::Bots { fielded: false, ..bots },
        Some(units) => bfe_sim::world::admit::Bots { scale_percent: (units.min(16) * 100 / 16).max(1) as u8, ..bots },
        None => bots,
    }
}

/// Builds the 2004 Instant Action `Bots` settings from the player's options,
/// Global AI settings, and Conquest mode rules (`conAiUnits`, `conReinforcements`).
fn swbf1_instant_action_bots(
    bots: &BotSettings,
    chosen: Option<&bfe_shell::launch::BattleAi>,
    mode: &str,
    bench_reinforcements: Option<u32>,
) -> bfe_sim::world::admit::Bots {
    let rules = chosen
        .map(|ai| bfe_shell::screens::ia_setup::mode_rules(&ai.rules, mode))
        .unwrap_or_default();
    let units = rules.units_per_team.or_else(|| chosen.and_then(|ai| ai.units_per_team));
    let mut population = swbf1_population(
        bfe_sim::world::admit::Bots {
            friendly_fire: bots.friendly_fire,
            ..bfe_sim::world::admit::Bots::read(&bots.mode, &bots.difficulty, &bots.size)
        },
        units,
    );
    population.reinforcement_percent =
        bfe_sim::world::admit::normalize_reinforcement_percent(bench_reinforcements.or(rules.reinforcement_percent));
    population
}

/// The bot settings of a battle: the Options screen's, with the AI type and
/// difficulty Instant Action's Global page chose when the battle came from it.
fn battle_bots(options: &BotSettings, chosen: Option<&bfe_shell::launch::BattleAi>) -> BotSettings {
    match chosen {
        Some(ai) => BotSettings { mode: ai.mode.clone(), difficulty: ai.difficulty.clone(), ..options.clone() },
        None => options.clone(),
    }
}

/// The AI units per team a 2005 mission fields: none when the player turned the
/// AI off, else the count chosen for the battle, else the mission's own.
fn swbf2_ai_units_per_team(population: &bfe_sim::world::admit::Bots, chosen: Option<u32>) -> Option<u32> {
    if population.fielded { chosen } else { Some(0) }
}

#[cfg(test)]
mod ai_units_tests {
    use bfe_sim::world::admit::Bots;

    // AI off fields no 2005 bots at all, whatever count was chosen; with the AI
    // on, the chosen count, else the mission's own.
    // Instant Action's AI units per team on a 2004 battle: a share of the map's
    // own count, never more; the game's 16 (no count sent) keeps the battle size.
    #[test]
    fn a_2004_battle_fields_its_share_of_the_maps_own_ai_units() {
        let full = bfe_sim::world::admit::Bots::read("enhanced", "medium", "full");
        assert_eq!(super::swbf1_population(full, None).scale_percent, 100);
        assert_eq!(super::swbf1_population(full, Some(8)).scale_percent, 50);
        assert_eq!(super::swbf1_population(full, Some(32)).scale_percent, 100, "no more than the map's own");
        assert_eq!(super::swbf1_population(full, Some(1)).scale_percent, 6);
    }

    // A battle launched from Instant Action fields the AI its Global page chose
    // (type and difficulty); any other keeps the Options screen's.
    #[test]
    fn an_instant_action_battle_takes_the_ai_its_global_page_chose() {
        let options = super::BotSettings { mode: "enhanced".into(), difficulty: "medium".into(), heroes: true, size: "full".into(), friendly_fire: true };
        let chosen = bfe_shell::launch::BattleAi { mode: "off".into(), difficulty: "hard".into(), units_per_team: None, rules: Default::default() };
        let bots = super::battle_bots(&options, Some(&chosen));
        assert_eq!((bots.mode.as_str(), bots.difficulty.as_str(), bots.heroes, bots.size.as_str()), ("off", "hard", true, "full"));
        assert_eq!(super::battle_bots(&options, None).mode, "enhanced");
    }

    // A bug report names the AI the battle fields: the Global page's choice over the Options
    // screen's aiMode (a report of an Enhanced battle said aiMode=classic).
    #[test]
    fn a_bug_report_names_the_ai_the_battle_fields() {
        let options = super::BotSettings { mode: "classic".into(), difficulty: "medium".into(), heroes: false, size: "full".into(), friendly_fire: true };
        let chosen = bfe_shell::launch::BattleAi { mode: "enhanced".into(), difficulty: "hard".into(), units_per_team: None, rules: Default::default() };
        assert_eq!(super::ai_words(&super::battle_bots(&options, Some(&chosen))), "Enhanced AI, hard");
        assert_eq!(super::ai_words(&super::battle_bots(&options, None)), "Classic AI, medium");
        let off = super::BotSettings { mode: "off".into(), ..options };
        assert_eq!(super::ai_words(&off), "AI off");
    }

    #[test]
    fn a_2005_battle_with_the_ai_off_fields_no_bots() {
        let off = Bots::read("off", "medium", "full");
        let on = Bots::read("enhanced", "hard", "full");
        assert_eq!(super::swbf2_ai_units_per_team(&off, Some(12)), Some(0));
        assert_eq!(super::swbf2_ai_units_per_team(&off, None), Some(0));
        assert_eq!(super::swbf2_ai_units_per_team(&on, Some(12)), Some(12));
        assert_eq!(super::swbf2_ai_units_per_team(&on, None), None);
    }

    #[test]
    fn a_2004_instant_action_battle_applies_conquest_reinforcements_and_keeps_them_across_playlists() {
        let options = super::BotSettings {
            mode: "enhanced".into(),
            difficulty: "hard".into(),
            heroes: false,
            size: "full".into(),
            friendly_fire: true,
        };
        for (pct, expected) in [(50, Some(50)), (100, None), (200, Some(200))] {
            let mut rules = bfe_shell::screens::match_pages::Values::new();
            bfe_shell::screens::match_pages::set(&mut rules, "conReinforcements", pct);
            bfe_shell::screens::match_pages::set(&mut rules, "conAiUnits", 8);
            let ai = bfe_shell::launch::BattleAi {
                mode: "enhanced".into(),
                difficulty: "hard".into(),
                units_per_team: None,
                rules,
            };
            let entries = bfe_shell::launch::parse_rotation(Some("end1:gcw,nab2:cw"));
            let mut req = bfe_shell::launch::BattleRequest::launch(&entries, false, || 0.5).unwrap();
            req.ai = Some(ai);
            for round in 0..3 {
                let planned = req.battle_at(req.playlist.as_ref().unwrap().round);
                let bots = super::swbf1_instant_action_bots(&options, req.ai.as_ref(), planned.mode, None);
                assert_eq!(bots.reinforcement_percent, expected, "pct={pct} round={round}");
                assert_eq!(bots.scale_percent, 50, "conAiUnits applied round={round}");
                req = super::advance_instant_action_request(&req, || 0.5, || round as u32 + 10);
            }
        }
    }
}

#[cfg(test)]
mod family_tests {
    use super::{BattleController, BotSettings};
    use bfe_shell::launch::{parse_rotation, BattleRequest, GameFamily};

    // What a 2005 battle meets with no prepared 2005 game data: its content.
    const UNPREPARED: &str = "Content: missing mission world";

    fn prepare(request: BattleRequest, index: usize) -> String {
        prepare_from(std::path::Path::new("/nonexistent/content"), request, index)
    }

    fn prepare_from(root: &std::path::Path, request: BattleRequest, index: usize) -> String {
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 0, capabilities: 0 };
        let planned = request.battle_at(index);
        let played = crate::app::instant::battle_root(root, planned);
        BattleController::prepare_instant_action(played, request, index, &BotSettings::default(), super::IaPlayer { audio_language: "", name: "Pilot", career: None }, textures, |_| {})
            .err()
            .unwrap_or_default()
    }

    // A player's log names the damaged file.
    #[test]
    fn a_damaged_2004_map_record_is_named() {
        let library = tempfile::tempdir().unwrap();
        let map = library.path().join("maps/nab2");
        std::fs::create_dir_all(&map).unwrap();
        std::fs::write(map.join("map.json"), b"!{}").unwrap();
        let request = BattleRequest::from_rotation(None, None, parse_rotation(Some("nab2:rep")), 0, false).unwrap();
        let error = prepare_from(library.path(), request, 0);
        assert!(error.starts_with("maps/nab2/map.json: "), "{error}");
    }

    // The planned battle is what preparation plays and what the loading screen shows.
    #[test]
    fn a_2004_playlist_slot_keeps_the_released_precedence() {
        // The current entry wins over a top-level override of the same game, as released.
        let request = BattleRequest::from_rotation(Some("hot1"), Some("gcw"), parse_rotation(Some("swbf1/nab2:rep:conquest")), 0, false).unwrap();
        let planned = request.battle_at(0);
        assert_eq!((planned.family, planned.map, planned.era), (GameFamily::Swbf1, "nab2", Some("rep")));
        let request = BattleRequest::from_rotation(Some("tat2"), Some("gcw"), parse_rotation(Some("swbf1/tat2:cw:duel")), 0, false).unwrap();
        assert_eq!(request.battle_at(0).era, Some("cw"));
        // A 2004 battle reaches its content (missing here) whatever its mode.
        let long = format!("swbf1/nab2:cw:{}", "m".repeat(65));
        for list in [long.as_str(), "swbf1/nab2:cw:duel", "nab2:rep"] {
            let request = BattleRequest::from_rotation(None, None, parse_rotation(Some(list)), 0, false).unwrap();
            assert_eq!(prepare(request, 0), "missing map mission metadata", "{list}");
        }
    }

    // Each slot of a mixed playlist reaches its own game's content, however it
    // is reached: here neither game is prepared, so each meets its missing data.
    #[test]
    fn each_slot_of_a_mixed_playlist_reaches_its_own_games_content() {
        let mixed = parse_rotation(Some("swbf1/tat2:gcw:conquest,swbf2/tat2:gcw:eli"));
        let first = BattleRequest::from_rotation(None, None, mixed.clone(), 0, false).unwrap();
        assert_eq!(prepare(first.clone(), 0), "missing map mission metadata");
        assert_eq!(prepare(first.next(|| 0.5), 1), UNPREPARED);
        assert_eq!(prepare(first, 1), UNPREPARED, "a direct index plays that slot");
        // An override naming the other game plays the override (with the 2004
        // entry's mode): it reaches the 2005 game's content, missing here.
        let over = BattleRequest::from_rotation(Some("swbf2/tat2"), None, parse_rotation(Some("swbf1/tat2:gcw:conquest")), 0, false).unwrap();
        assert_eq!(over.battle_at(0).family, GameFamily::Swbf2);
        assert!(["Content: invalid scripted mission selection", UNPREPARED].contains(&prepare(over, 0).as_str()));
        let back = BattleRequest::from_rotation(Some("swbf1/tat2"), None, parse_rotation(Some("swbf2/tat2:gcw:eli")), 0, false).unwrap();
        let planned = back.battle_at(0);
        assert_eq!((planned.family, planned.mode), (GameFamily::Swbf1, "conquest"));
        assert_eq!(prepare(back, 0), "missing map mission metadata");
        let bare = BattleRequest::from_rotation(Some("tat2"), None, parse_rotation(Some("swbf2/tat2:gcw:eli")), 0, false).unwrap();
        assert_eq!(prepare(bare, 0), UNPREPARED);
    }

    // Serves one body to every connection and counts the connections.
    fn info_server(body: String) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(8) {
                let Ok(mut stream) = stream else { continue };
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut request = [0u8; 1024];
                let _ = stream.read(&mut request);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (address, asked)
    }

    // A reply naming a battle this build will not join ends the join: the same server's
    // other addresses name the same battle, and are not asked. A 2005 battle, which this
    // build does not play, is joined to sit it out at the address that answered.
    #[test]
    fn a_refused_battle_is_not_asked_of_another_address() {
        use bfe_transport::layout::network_contract as contract;
        let dir = std::env::temp_dir().join(format!("bfe-family-addresses-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = bfe_desktop::paths::DesktopPaths {
            user_data_dir: dir.clone(),
            user_data: dir.clone(),
            managed_content_dir: dir.join("game-data"),
            content_root: dir.clone(),
            settings_file: dir.join("desktop-settings.json"),
            player_settings_file: dir.join("player-settings.json"),
            timings_file: dir.join("prepare-timings.json"),
            prepare_log_file: dir.join("prepare.log"),
            update_root: None,
            project_root: dir.clone(),
        };
        let settings = crate::app::settings::AppSettingsStore::load(paths);
        let identity = bfe_transport::crypto::Identity::generate().unwrap();
        let id = identity.id_hex();
        let reply = |extra: &str| {
            format!(
                r#"{{"id":"{id}","protocol":{},"profile":"{}","simulation":"{}","content":"c","query":"?map=tat2&side=all&match={}"{extra}}}"#,
                contract::PROTOCOL,
                contract::PROFILE,
                contract::SIMULATION,
                "4".repeat(32)
            )
        };
        for (refusing, sits_out) in [(r#","battle":{"family":"swbf2"}"#, true), (r#","battle":{"family":"swbf9"}"#, false),
            (r#","rotation":[{"family":"swbf1","map":"swbf2/tat2"}]"#, false)] {
            let (first, _) = info_server(reply(refusing));
            let (second, asked) = info_server(reply(""));
            let (host, port) = first.rsplit_once(':').unwrap();
            // The accepted reply has a working game port too. A TCP-only
            // fixture would correctly fall through to the next address.
            let responder = sits_out.then(|| {
                let mut game = bfe_server::udp_server::UdpGameServer::bind(port.parse().unwrap(), Some(host),
                    identity.clone(), 8, 8, 100_000, "c".into(), String::new()).unwrap();
                std::thread::spawn(move || {
                    let start = std::time::Instant::now();
                    while start.elapsed() < std::time::Duration::from_secs(5) {
                        game.poll(|_| false);
                        if game.endpoint.counters.initiations > 0 { return; }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    panic!("missing game port check");
                })
            });
            let launch = super::MultiplayerLaunch {
                kind: bfe_shell::screens::MultiplayerKind::Online,
                server_id: id.clone(),
                family: GameFamily::Swbf1,
                map: "tat2".into(),
                side: "all".into(),
                era: "gcw".into(),
                mode: "conquest".into(),
                address: Some(host.into()),
                port: Some(port.parse().unwrap()),
                relay_always: false,
                fallbacks: vec![second],
                player_name: "Pilot".into(),
                refused: None,
                password: None, spectate: false,
            };
            let textures = crate::scene::TextureOptions { compressed: false, max_size: 0, capabilities: 0 };
            let root = std::path::Path::new("/nonexistent/content");
            let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let prepared = BattleController::prepare_online(root, launch, None, &settings, textures, cancelled, |_, _| {});
            if let Some(responder) = responder {
                responder.join().unwrap();
                let admission = prepared.unwrap_or_else(|refused| panic!("{refusing}: {refused}"));
                assert!(admission.sit_out(None).is_ok(), "{refusing}: sat out, with no scene");
            } else {
                let refused = prepared.err().unwrap_or_default();
                assert!(refused.contains("does not know") || refused.contains("two games"), "{refusing}: {refused}");
            }
            assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0, "{refusing}: the second address is not asked");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mission_screen_deployment_keeps_auto_spawn_off() {
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        receiver.welcomed = true;
        receiver.complete = true;
        receiver.corrections = 1;
        receiver.own.team = 1;
        let mut sender = crate::online::input::Sender::default();
        sender.auto_spawn = false;
        super::dispatch_online_spawn(&mut sender, &receiver, true, 1, 5, 3);
        assert!(!sender.auto_spawn, "mission screen deployments must keep automatic spawn off");
        let mut classic = crate::online::input::Sender::default();
        classic.auto_spawn = false;
        super::dispatch_online_spawn(&mut classic, &receiver, false, 1, 5, 3);
        assert!(classic.auto_spawn, "released spawn screen keeps its existing auto_spawn transition");
    }
}

fn dispatch_online_spawn(
    sender: &mut crate::online::input::Sender,
    receiver: &crate::online::receiver::Receiver,
    mission_screen: bool,
    team: u8,
    class_reg_id: usize,
    post_reg_id: usize,
) {
    // A mission's screens own every deployment; flipping automatic spawning
    // on once a soldier has deployed would let a dead press bypass them.
    if !mission_screen {
        sender.auto_spawn = true;
    }
    sender.spawned = false;
    if receiver.own.team != 0 && receiver.own.team != team {
        sender.request_team(receiver, team);
    }
    // SpawnModel.commit names the selected authored class and
    // post. Index zero is a real first class, not an instruction
    // to discard its post and ask the server to pick another.
    sender.request_spawn(receiver, team, class_reg_id, post_reg_id);
}

#[cfg(test)]
#[path = "../../../bfe-server/tests/common/mod.rs"]
mod invented;

#[cfg(test)]
mod local_own_shot_tests {
    use bfe_family::GameFamily;

    #[test]
    fn a_broken_mission_chain_cannot_join_as_an_empty_field() {
        let dir = std::env::temp_dir().join(format!("bfe-client-field-setup-{}", std::process::id()));
        let folder = GameFamily::Swbf2.content_dir(&dir);
        super::invented::invented_mission(&folder, &["cw"]);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let load = || crate::scene::Scene::online_content_swbf2(
            &folder, "yard", "?map=yard&mode=eli&era=cw", textures, None,
        );
        load().unwrap();
        std::fs::write(folder.join("maps/yard/scripts/cw-eli.json"), b"{}").unwrap();
        let err = load().err().expect("invalid mission must reject the join");
        assert!(err.contains("mission setup for yard/cw-eli failed"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stopped_battle_holds_the_drawn_fraction_and_goes_on_from_it() {
        use super::{drawn_alpha, STEP};
        let (mut held, mut accumulator) = (None, 0.);
        assert_eq!(drawn_alpha(&mut held, false, 0.75, &mut accumulator), 0.75);
        for alpha in [0.25, 0.75, 0.1] {
            assert_eq!(drawn_alpha(&mut held, true, alpha, &mut accumulator), 0.25);
        }
        assert_eq!(accumulator, 0.);
        assert_eq!(drawn_alpha(&mut held, false, 0.9, &mut accumulator), 0.25);
        assert_eq!(accumulator, 0.25 * STEP);
        assert_eq!(drawn_alpha(&mut held, false, 0.5, &mut accumulator), 0.5);
    }

    #[test]
    fn unfinished_stick_turn_stays_with_the_same_soldier() {
        use crate::generated_input::ClientLook;
        use crate::input::controller::StickTurn;
        use crate::online::receiver::{Own, Receiver};

        let mut r = Receiver::new(serde_json::Value::Null);
        r.control_family = GameFamily::Swbf2;
        r.enable_local_infantry_view();
        r.own = Own { id: 3., generation: 1., alive: true, ..Default::default() };
        let mut stick = StickTurn::default();
        let mut look = ClientLook { x: 24., y: 0. };
        let life = [r.epoch, r.own.id, r.own.generation];
        super::take_local_stick(&mut stick, &r, life, std::iter::once((&mut look, Some([0.; 2]))), 0.25);
        assert_eq!(look.x, 6.);
        assert_eq!(stick.loose(0.5), [6., 0.]);

        // A single poll can deliver both death and respawn between two draws.
        r.own.generation += 1.;
        let mut mouse = ClientLook { x: 2., y: 0. };
        super::take_local_stick(&mut stick, &r, life, std::iter::once((&mut mouse, None)), 0.5);
        assert_eq!(mouse.x, 2.);
        assert_eq!(stick.loose(1.), [0.; 2]);

        let life = [r.epoch, r.own.id, r.own.generation];
        super::take_local_stick(&mut stick, &r, life, std::iter::once((&mut look, Some([0.; 2]))), 0.5);
        assert_eq!(stick.loose(1.), [3., 0.]);
        r.own.mount = Some((4, 1, 0));
        super::take_local_stick(&mut stick, &r, life, std::iter::empty(), 0.75);
        assert_eq!(stick.loose(1.), [0.; 2]);
    }

    #[test]
    fn local_stick_look_follows_a_moving_body_across_wrap_pause_and_respawn() {
        use crate::generated_input::ClientLook;
        use crate::input::{controller::StickTurn, BattleInput};
        use crate::online::{input::{local_on_foot, ClassTurn, Sender}, receiver::{Own, Receiver}, replay::Replay};
        use bfe_interface::hotkeys::ControlContext::Infantry;
        use std::f64::consts::{PI, TAU};

        let dir = std::env::temp_dir().join(format!("bfe-client-stick-view-{}", std::process::id()));
        let folder = GameFamily::Swbf2.content_dir(&dir);
        super::invented::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        let mut r = Receiver::new(serde_json::Value::Null);
        r.control_family = GameFamily::Swbf2;
        r.enable_local_infantry_view();
        r.welcomed = true;
        r.complete = true;
        r.corrections = 1;
        r.latest = 14.;
        let turn = -2. / 2048.;
        let start = -PI - turn / 2.;
        r.own = Own { id: 3., generation: 1., alive: true, tick: 14., yaw: start, zoom: 1., ..Default::default() };
        for tick in 10..=14 {
            r.own.position[0] = f64::from(tick - 10);
            r.infantry_view.as_mut().unwrap().publish(&Own { tick: f64::from(tick), ..r.own });
        }
        let mut sender = Sender::new(&[ClassTurn::classic(2., [-0.5, 0.5])]);
        sender.local_lateness(0);
        sender.feedback(&mut r);
        let mut stick = StickTurn::default();
        let mut input = BattleInput::default();
        input.controller.occupy(GameFamily::Swbf2, Infantry);
        input.controller.axes[0] = 0.6;
        input.controller.assist.follow = [1., 0.];
        let mut draw = |r: &Receiver, sender: &mut Sender, stick: &StickTurn, alpha: f64, dt: f64| {
            let [x, y] = stick.loose(alpha);
            sender.set_loose(&ClientLook { x, y }, 1., false, alpha);
            super::present_local_view(r, sender, &mut replay, dt);
            let mut own = r.own;
            replay.follow(r, sender, &mut own, dt);
            (replay.view[0], own.position[0])
        };
        let apart = |a: f64, b: f64| (a - b).sin().atan2((a - b).cos()).abs();

        // A centred look stick follows a target while strafing. The third
        // draw spans two commands. Only the newest one should be fractional.
        let mut previous = 0.;
        for time in [0.25_f64, 0.625, 2.125, 2.75] {
            let mut sent = Vec::new();
            while sender.command_sequence() + sent.len() as f64 <= time {
                let tick = sender.command_sequence() as u32 + sent.len() as u32 + 1;
                let ((cmd, look, flight, _), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                assert_eq!(look.x, 1.);
                sent.push((cmd, look, flight, input.controller.mouse_before_stick));
            }
            stick.take(sent.iter_mut().map(|(_, look, _, mouse)| (look, *mouse)), time.fract());
            for (cmd, look, flight, _) in &sent {
                sender.local_next_tick(r.latest + 1.);
                sender.tick(cmd, look, flight, &r, 0., 0.);
            }
            r.clock.shown = 10. + time;
            let aim = sender.fire_aim.unwrap()[0];
            let (yaw, x) = draw(&r, &mut sender, &stick, time.fract(), (time - previous) * super::STEP);
            assert!((x - time).abs() < 1e-12);
            assert!(apart(yaw, start + turn * time) < 1e-12, "{time}: {yaw}");
            assert!(sent.is_empty() || apart(yaw, aim) < 1e-12, "{time}: the command aims at the picture");
            if previous == 0. {
                // The correction represents the same facing on the other side of the seam.
                r.own.yaw = aim + TAU;
                r.corrected_sequence = sender.command_sequence();
                sender.feedback(&mut r);
                // A terrain-less interior also has space records while on foot.
                use crate::local::space::{Counts, Frame, History};
                let mut history = History::new(Counts { props: 1, ..Default::default() });
                history.publish(&mut Frame::default());
                r.space = Some(history);
            }
            previous = time;
        }
        assert!(local_on_foot(&r));
        input.release_controller();
        let mut held = None;
        let mut accumulator = 0.;
        for alpha in [0.75, 0.1, 0.9] {
            let fraction = super::drawn_alpha(&mut held, true, alpha, &mut accumulator);
            let (yaw, _) = draw(&r, &mut sender, &stick, fraction, 1. / 120.);
            assert!((yaw - (start + turn * 2.75 + TAU)).abs() < 1e-12);
        }
        // The empty command that lets go of the keys ends the turn already begun.
        let ((cmd, mut look, flight, _), _) = input.sample_battle(4, 1, false, 1., 1., false);
        stick.take(std::iter::once((&mut look, None)), 0.);
        sender.tick(&cmd, &look, &flight, &r, 0., 0.);
        let (yaw, _) = draw(&r, &mut sender, &stick, 0., 0.);
        assert!((yaw - (start + turn * 3. + TAU)).abs() < 1e-12);
        assert_eq!(stick.loose(1.), [0.; 2]);

        // Only the soldier's own turn is spread, never a seat's or the next life's.
        r.space.as_mut().unwrap().latest_mut().unwrap().mount = Some(0);
        assert!(!local_on_foot(&r));
        r.space.as_mut().unwrap().latest_mut().unwrap().mount = None;
        r.own.alive = false;
        assert!(!local_on_foot(&r));
        r.own = Own { generation: 2., alive: true, tick: 20., yaw: 0.4, ..r.own };
        r.infantry_view.as_mut().unwrap().publish(&r.own);
        sender.feedback(&mut r);
        assert!(local_on_foot(&r));
        assert_eq!(draw(&r, &mut sender, &StickTurn::default(), 0.5, 0.).0, 0.4);
        let _ = std::fs::remove_dir_all(dir);
    }

    // A full push of the stick turns the view more than two degrees a tick. Wherever in a tick a frame
    // sends its commands, a pressed shot, the aim the world gives a held trigger's rounds and the line the
    // reticle searches along are all the crosshair that frame draws, and the picture still turns evenly.
    #[test]
    fn stick_shots_and_hover_follow_the_drawn_crosshair_in_first_and_third_person() {
        use crate::generated_input::ClientLook;
        use crate::input::{controller::{PadKey, StickTurn}, BattleInput};
        use crate::online::{input::{ClassTurn, Sender}, receiver::{Own, Receiver}, replay::Replay, replicas::crosshair_ray, shot_aim::{Class, Scene}};
        use bfe_interface::hotkeys::ControlContext::Infantry;
        use bfe_presentation::cameras::soldier::Section;

        let dir = std::env::temp_dir().join(format!("bfe-client-stick-shots-{}", std::process::id()));
        let folder = GameFamily::Swbf2.content_dir(&dir);
        super::invented::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let sections = [Section::default(); 6];
        let rate = 3.5 / 2048.;
        for first in [true, false] {
            let mut replay = Replay::new(&content).unwrap();
            let mut r = Receiver::new(serde_json::Value::Null);
            r.control_family = GameFamily::Swbf2;
            r.enable_local_infantry_view();
            r.welcomed = true;
            r.complete = true;
            r.corrections = 1;
            r.latest = 14.;
            r.own = Own { id: 3., generation: 1., alive: true, tick: 14., yaw: 0.3, zoom: 1., ..Default::default() };
            for tick in [13., 14.] {
                r.infantry_view.as_mut().unwrap().publish(&Own { tick, ..r.own });
            }
            r.clock.shown = 13.5;
            let mut sender = Sender::new(&[ClassTurn::classic(3.5, [-0.8, 1.1])]);
            sender.local_lateness(0);
            sender.feedback(&mut r);
            let scene = Scene::new(replay.collision.clone(), replay.world,
                vec![Class { track: [3.5; 3], scale: 1., walker: None, sections: Some(sections) }]);
            scene.borrow_mut().position = r.own.position;
            sender.aim_scene = Some(scene.clone());
            let mut input = BattleInput::default();
            input.controller.occupy(GameFamily::Swbf2, Infantry);
            input.controller.axes = [0., 0., 1., -0.3];
            input.pad_button(PadKey::Rt, true);
            let mut stick = StickTurn::default();
            let (mut before, mut newest) = ([0.; 2], [0.; 2]);
            let mut tick = 0;
            for (steps, alpha) in [(1, 0.), (0, 0.25), (0, 0.75), (1, 0.125), (0, 0.5), (1, 0.5), (1, 0.875), (2, 0.25), (3, 0.625), (0, 1.), (1, 0.)] {
                let mut sent = Vec::new();
                for _ in 0..steps {
                    tick += 1;
                    let ((mut cmd, look, flight, _), _) = input.sample_battle(tick, 1, true, 1., 1., false);
                    cmd.first_person = Some(first);
                    before = [before[0] + newest[0], before[1] + newest[1]];
                    newest = [look.x, look.y];
                    assert!((newest[0] * rate).to_degrees() > 2.);
                    sent.push((cmd, look, flight, input.controller.mouse_before_stick));
                }
                stick.take(sent.iter_mut().map(|(_, look, _, mouse)| (look, *mouse)), alpha);
                let mut shots = Vec::new();
                for (cmd, look, flight, _) in &sent {
                    sender.local_next_tick(r.latest + 1.);
                    sender.tick(cmd, look, flight, &r, 0., 0.);
                    let shot = sender.fire_aim.unwrap();
                    assert_eq!(sender.fire_aim_for(sender.command_tick(), 0), Some(shot));
                    shots.push(([sender.yaw, sender.pitch], shot));
                }
                let [x, y] = stick.loose(alpha);
                sender.set_loose(&ClientLook { x, y }, 1., false, alpha);
                super::present_local_view(&r, &mut sender, &mut replay, super::STEP / 4.);
                let mut own = r.own;
                replay.follow(&r, &mut sender, &mut own, super::STEP / 4.);

                let [yaw, pitch] = replay.view;
                let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9;
                let turned = [0.3 - (before[0] + newest[0] * alpha) * rate, -(before[1] + newest[1] * alpha) * rate];
                assert!(near([yaw, pitch], turned), "first {first} tick {tick} alpha {alpha}: {yaw} {pitch} {turned:?}");
                let crosshair = scene.borrow().sample(&r.own, yaw, pitch, first, 1.).0;
                for (body, shot) in shots {
                    assert!(near(body, [yaw, pitch]), "held fire: first {first} tick {tick} alpha {alpha}");
                    assert!(near(shot, [crosshair.yaw, crosshair.pitch]), "pressed fire: first {first} tick {tick} alpha {alpha}");
                }
                let body = replay.displayed.as_ref().unwrap();
                let pose = (body.position, body.aim_yaw, body.aim_pitch, body.posture as usize, body.air.is_some());
                let (_, [dx, dy, dz]) = crosshair_ray(pose, first, 1., (!first).then_some(&sections));
                assert!(near([dx.atan2(dz), dy.asin()], [yaw, pitch]), "hover: first {first} tick {tick} alpha {alpha}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn local_space_aim_follows_the_field_even_without_infantry_prediction_or_group_clocks() {
        use crate::local::space::{Counts, History};
        use crate::online::{input::Sender, receiver::Receiver, replay::Replay};
        use bfe_content::{collision::BodyTriangles, content::PropBodies};
        let dir = std::env::temp_dir().join(format!("bfe-client-local-field-{}", std::process::id()));
        let folder = GameFamily::Swbf2.content_dir(&dir);
        super::invented::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(
            &folder, "yard", "?map=yard&mode=duel&era=cw", textures, None,
        ).unwrap();
        content.content.battle.props = Some(bfe_content::json::parse(r#"{
            "models":{"rock":{}},"instances":[{
              "class":"rock","base":"asteroid","name":"__asteroid_0_0","model":"rock",
              "matrix":[1,0,0,0,0,1,0,0,0,0,1,0,10,0,0,1],
              "collision":[0,1],"asteroidMotion":[2,0,0,0,0,0]
            }]
        }"#).unwrap());
        content.content.prop_bodies = vec![PropBodies {
            instance: 0, world_animated: true, destroyed: None, unbuilt: None,
            built: Some(BodyTriangles {
                positions: vec![0.,0.,0., 0.,1.,0., 0.,0.,1.].into(),
                indices: vec![0,1,2], polygons: vec![0], masks: vec![0],
            }),
        }];
        let mut replay = Replay::new(&content).unwrap();
        let mut receiver = Receiver::new(serde_json::Value::Null);
        receiver.enable_local_infantry_view();
        receiver.space = Some(History::new(Counts { props: 1, buildings: 1, ..Default::default() }));
        let sender = Sender::new(&[]);
        for (tick, x) in [(60., 12.), (120., 14.)] {
            receiver.clock.arrive(tick, tick / 60., 3.).unwrap();
            replay.present_local(&receiver, &sender, 1. / 60.);
            let collision = replay.collision.borrow();
            let rock = collision.state.bodies.iter().find(|body| body.prop).unwrap();
            assert_eq!(rock.matrix[12], x);
            assert_eq!(rock.inverse[12], -x);
            assert_eq!(rock.bounds[0], x);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recon_aim_survives_the_parked_soldier_and_applied_corrections_on_both_inputs() {
        use crate::generated_input::{ClientCommand, ClientLook};
        use crate::input_family::WireInputs;
        use crate::online::{input::Sender, receiver::{Own, Receiver}, replay::{ReconTurn, Replay}};
        let dir = std::env::temp_dir().join(format!("bfe-client-recon-{}", std::process::id()));
        let folder = GameFamily::Swbf2.content_dir(&dir);
        super::invented::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let def = bfe_content::json::parse(r#"{"MaxTurnSpeed":4,"PitchLimits":[-25,30],"weapons":[{"ZoomMax":4}]}"#).unwrap();
        for local in [true, false] {
            let mut replay = Replay::new(&content).unwrap();
            let mut r = Receiver::new(serde_json::Value::Null);
            r.control_family = GameFamily::Swbf2;
            r.welcomed = true;
            r.complete = true;
            r.corrections = 1;
            r.latest = 11.;
            r.own = Own {
                id: 3., generation: 1., alive: true, tick: 11., yaw: -1., pitch: -0.25, zoom: 8.,
                remote: Some((7, 2, 5)), remote_position: [4., 1., 8.], remote_yaw: 1., remote_pitch: 0.125,
                remote_zoom_step: 1, ..Default::default()
            };
            // Instant Action carries the second game's commands over the released input format.
            let mut sender = if local {
                r.enable_local_infantry_view();
                for tick in [10., 11.] {
                    r.infantry_view.as_mut().unwrap().publish(&Own { tick, ..r.own });
                }
                r.clock.shown = 10.5;
                let mut s = Sender::default();
                s.local_lateness(0);
                s.local_next_tick(12.);
                s
            } else {
                Sender::for_inputs(WireInputs::new(GameFamily::Swbf2))
            };
            sender.recon_turns.push((5, ReconTurn::read(&def, 4.)));
            sender.feedback(&mut r);
            let look = ClientLook { x: 128., y: 64. };
            let command = ClientCommand { has_mouse_scale: true, mouse_scale: 0.5, invert: Some(true), ..Default::default() };
            sender.set_loose(&look, 0.5, true, 0.5);
            let draw = |replay: &mut Replay, sender: &mut Sender, r: &Receiver| {
                sender.preview(r);
                sender.ease_walker_turn(r, 1. / 120.);
                if local {
                    replay.present_local(r, sender, 1. / 120.);
                    let body = replay.displayed.as_ref().unwrap();
                    assert_eq!([body.aim_yaw, body.aim_pitch], [r.own.yaw, r.own.pitch]);
                } else {
                    replay.frame(r, sender);
                    replay.present(0.5, 1. / 120., &sender.history.loose, &r.own);
                }
                let mut own = r.own;
                replay.follow(r, sender, &mut own, 1. / 120.);
                assert_eq!(replay.view, [sender.yaw, sender.pitch]);
                replay.recon
            };
            let expected = [0.875, 0.140625];
            assert_eq!(draw(&mut replay, &mut sender, &r).unwrap().aim, expected);
            sender.tick(&command, &look, &Default::default(), &r, 10., 0.);
            r.ack = sender.command_sequence();
            sender.feedback(&mut r);
            assert_eq!(draw(&mut replay, &mut sender, &r).unwrap().aim, expected, "receipt keeps pending look");
            r.corrected_sequence = r.ack;
            r.own.tick = sender.command_tick();
            [r.own.remote_yaw, r.own.remote_pitch] = expected;
            r.own.remote_position[0] += 1.;
            sender.feedback(&mut r);
            let corrected = draw(&mut replay, &mut sender, &r).unwrap();
            assert_eq!(corrected.aim, expected, "applied look must not turn the camera twice");
            assert!(corrected.position[0] > 4. && corrected.position[0] < 5.);
            r.own.remote = None;
            assert!(draw(&mut replay, &mut sender, &r).is_none());
            assert_eq!(replay.view, [r.own.yaw, r.own.pitch]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // When local prediction is unavailable, the world's own ticks supply the body:
    // no arsenal of his is replayed in this client, so no shot of his is shown
    // at the trigger press, and the world's record of each must not be taken
    // as already heard (nor its first-person shoot as already played). An
    // online body that this client replays still shows its own shots.
    #[test]
    fn a_local_battles_drawn_body_leaves_the_players_shots_to_the_world() {
        let dir = std::env::temp_dir().join(format!("bfe-client-local-shots-{}", std::process::id()));
        let root = dir.join("content");
        let folder = GameFamily::Swbf2.content_dir(&root);
        super::invented::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = crate::online::replay::Replay::new(&content).unwrap();
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        receiver.enable_local_infantry_view();
        let mut own = crate::online::receiver::Own { id: 3., generation: 1., alive: true, tick: 10., ..Default::default() };
        for tick in [10., 11.] {
            own.tick = tick;
            own.position[0] = tick;
            receiver.infantry_view.as_mut().unwrap().publish(&own);
        }
        receiver.own = own;
        receiver.clock.shown = 10.5;
        let sender = crate::online::input::Sender::new(&[]);
        replay.present_local_infantry(&receiver, &sender);
        assert!(replay.body.is_some(), "the local body is drawn");
        assert!(replay.shots.is_empty(), "no shot is replayed here");
        assert!(!replay.ahead(), "the world's records are the player's shots in a local battle");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod offered_content_tests {
    use bfe_family::GameFamily;

    // A 2005 join's offered digest and its prediction come from one reading of
    // the prepared files: a class file replaced after the digest was computed
    // is not what the battle's content, and so the predictor, is made from.
    // The invented classes carry energy 50; the replacement says 83.
    #[test]
    fn the_offer_and_the_prediction_read_one_generation_of_the_files() {
        let dir = std::env::temp_dir().join(format!("bfe-client-offered-{}", std::process::id()));
        let root = dir.join("content");
        let folder = GameFamily::Swbf2.content_dir(&root);
        super::invented::invented_battle(&folder);
        let token = "f".repeat(32);
        let reply = format!(r#"{{"id":"{}","protocol":0,"profile":"","simulation":"","content":"","query":"?map=swbf2/yard&mode=duel&era=cw&match={token}"}}"#,
            "ab".repeat(32));
        let server = crate::online::info::Server::parse(reply.as_bytes()).unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let energies = |content: &bfe_content_native::BattleContent| {
            let replay = crate::online::replay::Replay::new(content).unwrap();
            replay.swbf2_classes.iter().flatten().map(|tuning| tuning.energy_capacity).collect::<Vec<_>>()
        };
        let offer = || {
            let mut selection = server.selection().unwrap();
            crate::online::info::join_hello(&root, &server, &mut selection, "Pilot", bfe_test_gate::OPEN).unwrap();
            selection
        };
        let digests = bfe_content_native::fingerprint::family_digests();
        let mut selection = offer();
        assert_eq!(bfe_content_native::fingerprint::family_digests(), digests + 1, "one digest per offer");
        let offered = selection.join.as_ref().and_then(|join| join.content.clone()).expect("a client with the map offers its content");
        // One class file replaced whole, as a preparation would, between the
        // offer and the scene.
        let units = folder.join("sides/rep/units.json");
        let replaced = std::fs::read_to_string(&units).unwrap().replace(r#"["EnergyBar","50"]"#, r#"["EnergyBar","83"]"#);
        std::fs::write(dir.join("units.json"), replaced).unwrap();
        std::fs::rename(dir.join("units.json"), &units).unwrap();
        let played = super::online_content_swbf2(&root, &server, &mut selection, textures).unwrap();
        assert!(selection.pinned.is_none(), "the pinned files are released once read");
        let energy = energies(&played);
        assert!(!energy.is_empty() && energy.iter().all(|&e| e == 50.), "{energy:?}");
        // The folder now holds another generation: a fresh offer names another
        // digest, and its content another energy.
        let mut fresh = offer();
        assert_ne!(fresh.join.as_ref().and_then(|join| join.content.clone()), Some(offered));
        let energy = energies(&super::online_content_swbf2(&root, &server, &mut fresh, textures).unwrap());
        assert!(energy.iter().all(|&e| e == 83.), "{energy:?}");
        println!("offered generation: energy 50 after the replacement; fresh offer: energy 83");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The team a 2005 battle's music plays for until the player first stands
/// (`Sound::choosing_team`, `None`: the world's record of the player's team): 0 (no music) until
/// the spawn screen has offered its team, as the game publishes nothing for a player without a
/// team; then the team the screen shows (a switch there changes the music at once); after the
/// deploy, that pick until the player stands, as the world's record of the team only follows then.
fn music_team(kept: Option<u8>, screen: Option<u8>, deployed: bool, alive: bool) -> Option<u8> {
    if alive || deployed {
        return None;
    }
    screen.or(kept).or(Some(0))
}

#[cfg(test)]
mod music_team_tests {
    #[test]
    fn the_music_waits_for_the_spawn_screens_team_and_follows_it_until_the_player_stands() {
        // The battle has begun, the spawn screen not yet open: no music.
        assert_eq!(super::music_team(None, None, false, false), Some(0));
        // Instant Action starts the player on team 2; the screen offers it, then the player picks team 1.
        assert_eq!(super::music_team(Some(0), Some(2), false, false), Some(2));
        assert_eq!(super::music_team(Some(2), Some(1), false, false), Some(1));
        // Deploying (the screen put away, the world still has team 2): the pick holds.
        assert_eq!(super::music_team(Some(1), None, false, false), Some(1));
        // Standing, and every later life: the world's own team.
        assert_eq!(super::music_team(Some(1), None, false, true), None);
        assert_eq!(super::music_team(None, Some(2), true, false), None);
    }
}

fn swbf2_mission_side(era: &str, team: Option<&str>) -> Result<&'static str, String> {
    let (team1, team2) = if era == "cw" {
        ("rep", "cis")
    } else {
        ("all", "imp")
    };
    match team {
        Some("2") => Ok(team2),
        Some("1") | None => Ok(team1),
        Some(_) => Err("invalid mission team".into()),
    }
}

#[cfg(test)]
mod boundary_tests {
    use bfe_family::GameFamily;

    fn square(path: &std::path::Path, low: f64, high: f64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let points = [[low, 0., low], [low, 0., high], [high, 0., high], [high, 0., low]];
        let nav = serde_json::json!({"boundary": {"references": [{"path": 0}]}, "paths": [{"points": points}]});
        std::fs::write(path, nav.to_string()).unwrap();
    }

    // A client holding both games reads the leaving-battlefield boundary of the
    // battle's own game for a map the games share an id for.
    #[test]
    fn a_battle_reads_its_own_games_boundary_for_a_shared_map_id() {
        let dir = std::env::temp_dir().join(format!("bfe-boundary-{}", std::process::id()));
        square(&dir.join("maps/shared/ai-nav.json"), 0., 100.);
        square(&dir.join("swbf2/.content/maps/shared/ai-nav.json"), 1000., 1100.);
        let feed = |family, map| super::super::leaving::LeavingFeed::load(&super::super::instant::content_root(&dir, family), map);
        let warning = |family| {
            let mut feed = feed(family, "shared");
            (1..=3).map(|tick| feed.alpha(f64::from(tick), Some([50., 0., 50.]))).fold(0., f64::max)
        };
        // The point is inside the 2004 square and outside the 2005 one.
        assert_eq!(warning(GameFamily::Swbf1), 0.);
        assert!(warning(GameFamily::Swbf2) > 0.);
        // A 2005 map without a boundary file has no outside, whatever the 2004 map holds.
        let mut feed = feed(GameFamily::Swbf2, "other");
        assert_eq!((1..=3).map(|tick| feed.alpha(f64::from(tick), Some([5000., 0., 5000.]))).fold(0., f64::max), 0.);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swbf2_instant_action_side_matches_selected_era() {
        assert_eq!(super::swbf2_mission_side("cw", None).unwrap(), "rep");
        assert_eq!(super::swbf2_mission_side("cw", Some("1")).unwrap(), "rep");
        assert_eq!(super::swbf2_mission_side("cw", Some("2")).unwrap(), "cis");
        assert_eq!(super::swbf2_mission_side("gcw", None).unwrap(), "all");
        assert_eq!(super::swbf2_mission_side("gcw", Some("1")).unwrap(), "all");
        assert_eq!(super::swbf2_mission_side("gcw", Some("2")).unwrap(), "imp");
        assert!(super::swbf2_mission_side("cw", Some("3")).is_err());
    }
}

#[cfg(test)]
mod flight_direction {
    /// The mouse moved up (a negative count) as a craft's stick takes it: positive raises the nose.
    fn stick_for_mouse_up(settings: &bfe_interface::Settings) -> f64 {
        let mut craft = bfe_sim::gen::Vehicle { flying: true, stick_x: Some(0.), stick_y: Some(0.), ..Default::default() };
        craft.seats.push(Default::default());
        let scales = bfe_sim::seats::boarding::LookScales { scale: 1., invert: false, flight_scale: 1., flight_invert: super::flight_invert(settings) };
        bfe_sim::seats::boarding::seat_look(&mut craft, 0, 0., -10., &scales);
        craft.stick_y.unwrap()
    }

    #[test]
    fn the_mouse_moved_up_raises_the_nose_until_the_player_inverts_it() {
        let mut settings = bfe_interface::Settings::default();
        assert!(stick_for_mouse_up(&settings) > 0.);
        // The setting's old name, whose direction was the other one, is no longer read.
        settings.set("flightInvertY", true);
        assert!(stick_for_mouse_up(&settings) > 0.);
        settings.set("invertFlightY", true);
        assert!(stick_for_mouse_up(&settings) < 0.);
    }
}

#[cfg(test)]
mod instant_action_seed_tests {
    use super::{
        advance_instant_action_request, fresh_instant_action_seed, instant_action_seed,
        seed_instant_action_launch,
    };
    use bfe_family::GameFamily;
    use bfe_script::ScriptRng as _;
    use bfe_shell::launch::{parse_rotation, BattleRequest};
    use bfe_sim::{
        battle::script::rng::SimScriptRng,
        world::admit::{
            mission::{MissionPreferences, MissionSelection},
            Options,
        },
    };
    use std::collections::BTreeSet;

    #[test]
    fn seed_precedence_honors_bench_override_then_request_seed_then_playlist_fallback() {
        // Explicit BFE_BENCH seed override wins over both request.seed and playlist_index.
        assert_eq!(instant_action_seed(Some(4), Some(999), 0), 4);
        assert_eq!(instant_action_seed(Some(4), Some(999), 2), 4);
        assert_eq!(instant_action_seed(Some(4), None, 0), 4);

        // App-boundary request seed wins when no bench override is present.
        assert_eq!(instant_action_seed(None, Some(12_345), 0), 12_345);
        assert_eq!(instant_action_seed(None, Some(12_345), 3), 12_345);

        // Unseeded requests (script, bench without seed, test fixtures) keep playlist_index + 1.
        assert_eq!(instant_action_seed(None, None, 0), 1);
        assert_eq!(instant_action_seed(None, None, 1), 2);
        assert_eq!(instant_action_seed(None, None, 4), 5);
    }

    #[test]
    fn fresh_seed_never_returns_zero_or_repeats_previous() {
        for prev in [None, Some(1), Some(u32::MAX), Some(0x61c8_8647)] {
            let seed = fresh_instant_action_seed(prev);
            assert_ne!(seed, 0);
            assert_ne!(Some(seed), prev);
        }

        let mut prev = None;
        let mut seen = BTreeSet::new();
        for _ in 0..16 {
            let seed = fresh_instant_action_seed(prev);
            assert_ne!(seed, 0);
            assert_ne!(Some(seed), prev);
            seen.insert(seed);
            prev = Some(seed);
        }
        assert!(seen.len() > 1);
    }

    #[test]
    fn ordinary_launches_vary_across_sessions_and_preserve_explicit_seeds() {
        let entries = parse_rotation(Some("swbf2/tat2:cw:con,swbf2/nab2:cw:con"));
        let mut session_seeds = BTreeSet::new();
        for _ in 0..16 {
            let launched = BattleRequest::launch(&entries, false, || 0.5).unwrap();
            assert_eq!(launched.seed, None);
            let seeded = seed_instant_action_launch(launched);
            let seed = seeded.seed.expect("ordinary launch assigns a fresh seed");
            assert_ne!(seed, 0);
            session_seeds.insert(seed);
        }
        assert!(session_seeds.len() > 1);

        let mut explicit = BattleRequest::launch(&entries, false, || 0.5).unwrap();
        explicit.seed = Some(77);
        assert_eq!(seed_instant_action_launch(explicit).seed, Some(77));
    }

    #[test]
    fn playlist_handoff_re_seeds_ordinary_sessions_and_preserves_unseeded_determinism() {
        let entries = parse_rotation(Some("swbf2/tat2:cw:con,swbf2/nab2:cw:con"));
        let mut req = seed_instant_action_launch(
            BattleRequest::launch(&entries, false, || 0.5).unwrap(),
        );
        let first_seed = req.seed.unwrap();
        assert_eq!(req.restart().seed, Some(first_seed));

        // Walk map 1 -> map 2 -> wrap back to map 1 -> map 2: every handoff gets a fresh seed.
        let mut prev_seed = first_seed;
        for expected_round in [1usize, 0, 1] {
            let prev = req.seed;
            req = advance_instant_action_request(
                &req,
                || 0.5,
                || fresh_instant_action_seed(prev),
            );
            let round = req.playlist.as_ref().unwrap().round;
            assert_eq!(round, expected_round);
            let next_seed = req.seed.expect("ordinary playlist handoff keeps seeding enabled");
            assert_ne!(next_seed, 0);
            assert_ne!(next_seed, prev_seed);
            assert_eq!(instant_action_seed(None, req.seed, round), next_seed);
            // BFE_BENCH seed override still wins on every map in the playlist.
            assert_eq!(instant_action_seed(Some(4), req.seed, round), 4);
            prev_seed = next_seed;
        }

        // Single-map playlist wraps 0 -> 0 and still rolls a fresh seed.
        let one = parse_rotation(Some("swbf2/tat2:cw:con"));
        let single = seed_instant_action_launch(
            BattleRequest::launch(&one, false, || 0.5).unwrap(),
        );
        let single_seed = single.seed.unwrap();
        let wrapped = advance_instant_action_request(
            &single,
            || 0.5,
            || fresh_instant_action_seed(single.seed),
        );
        assert_eq!(wrapped.playlist.as_ref().unwrap().round, 0);
        assert_ne!(wrapped.seed, Some(single_seed));
        assert_ne!(wrapped.seed, Some(0));

        // Deterministic script/bench/fixture requests (seed == None) stay unseeded across handoffs.
        let mut scripted = super::super::script::script_request("swbf2/tat2:cw:con").unwrap();
        assert_eq!(scripted.seed, None);
        assert_eq!(instant_action_seed(None, scripted.seed, 0), 1);
        scripted = advance_instant_action_request(&scripted, || 0.5, || 999);
        assert_eq!(scripted.seed, None);
        assert_eq!(instant_action_seed(None, scripted.seed, 0), 1);

        let mut unseeded = BattleRequest::launch(&entries, false, || 0.5).unwrap();
        assert_eq!(unseeded.seed, None);
        unseeded = advance_instant_action_request(&unseeded, || 0.5, || 999);
        assert_eq!(unseeded.seed, None);
        assert_eq!(
            instant_action_seed(None, unseeded.seed, unseeded.playlist.as_ref().unwrap().round),
            2
        );
    }

    #[test]
    fn ordinary_seeds_drive_distinct_script_rng_and_replay_setup_roundtrips() {
        let sample = |seed: u32| -> [u32; 4] {
            let mut rng = SimScriptRng::from_battle_seed(seed);
            [
                rng.next_unit().to_bits(),
                rng.next_unit().to_bits(),
                rng.next_unit().to_bits(),
                rng.next_unit().to_bits(),
            ]
        };

        // Fixed override seed reproduces bit-identical mission script RNG draws.
        let s4 = instant_action_seed(Some(4), Some(111), 0);
        let s4_again = instant_action_seed(Some(4), Some(222), 1);
        assert_eq!(sample(s4), sample(s4_again));

        // Fresh ordinary seeds produce distinct script RNG streams across sessions/maps.
        let first = fresh_instant_action_seed(None);
        let second = fresh_instant_action_seed(Some(first));
        assert_ne!(sample(first), sample(second));

        // Replay LocalSetup preserves the recorded battle seed and still reads legacy JSON without `request.seed`.
        let mut request = BattleRequest::single("swbf2/tat2", Some("cw")).unwrap();
        request.mode = "con".into();
        request.seed = Some(first);
        let selection = MissionSelection {
            family: GameFamily::Swbf2,
            map: "tat2".into(),
            era: "cw".into(),
            mode: "con".into(),
            seed: first,
        };
        let setup = super::super::replays::LocalSetup {
            options: Options {
                family: GameFamily::Swbf2,
                map: "tat2".into(),
                side: "rep".into(),
                mode: "con".into(),
                seed: first,
                ..Default::default()
            },
            mission: Some((selection, MissionPreferences::default())),
            request,
            index: 0,
            era: "cw".into(),
            craft_rigs: None,
        };
        let mut value = serde_json::to_value(&setup).unwrap();
        let restored: super::super::replays::LocalSetup =
            serde_json::from_value(value.clone()).unwrap();
        assert_eq!(restored.options.seed, first);
        assert_eq!(restored.mission.as_ref().unwrap().0.seed, first);
        assert_eq!(restored.request.seed, Some(first));

        // Simulate a legacy recording whose `request` JSON omitted `"seed"`.
        value["request"].as_object_mut().unwrap().remove("seed");
        let legacy: super::super::replays::LocalSetup = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.request.seed, None);
        assert_eq!(legacy.craft_rigs, None);
        assert_eq!(legacy.options.seed, first);
        assert_eq!(legacy.mission.as_ref().unwrap().0.seed, first);
    }
}
