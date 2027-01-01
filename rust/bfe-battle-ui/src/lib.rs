#![forbid(unsafe_code)]

//! Battlefront Eternal in-battle UI crate (`bfe-battle-ui`).

/// Battle presentation selected at map admission.
pub mod battle2;
/// In-battle text chat log, channel state (`ALL` / `TEAM`), and key routing.
pub mod chat;
/// Shared-memory HUD Float64Array state/event publisher.
pub mod hud_input;
/// In-battle `ifs_pausemenu` state stack, layout, and confirmation popups (`src/pause/`).
pub mod pause;
/// Classic `ifs_teamstats` / `ifs_personalstats` / `ifs_awardstats` scoreboard (`src/scoreboard/`).
pub mod scoreboard;
/// Classic `1024xH` interface plane geometry, 9-slice cutting, and `TitleIntro` (`src/interface/`).
pub mod shapes;
/// Classic `ifs_spawndisplay` spawn screen model, policy, input, layout, and view (`src/spawn-screen/`).
pub mod spawn;
/// The system the game exits to, as the menus name it ("EXIT TO WINDOWS", the Linux distribution).
pub mod system_name;
/// `BattleUiSurface` trait, `HudBatchSurface` adapter, and `OwnedUiSurface` test surface.
pub mod surface;

// Re-export HUD input shared-memory publisher, asset/ring limits, and chat types.
pub use hud_input::{
    relation_code, route_battle_key, BattleKeyAction, ChatChannel, ChatController, ChatLog,
    ChatMessage, CHAT_LIMIT, WORDS,
};
// Re-export pause menu controller, layout config, confirmation dialogs, and URL helper.
pub use pause::{
    pause_layout_for_family, row_bars, rows_shift, still_command, with_settings, ConfirmKind,
    LeavingRecord, PauseHitTarget, PauseHotspot, PauseLayoutConfig, PauseMenu, PauseRespawnConfig,
    PauseRestartMode, PauseRowId, PauseScreenState, PauseSettingsLookup, RowBarSpec, StillCommand,
    LAYOUT as PAUSE_LAYOUT, LIST_COUNT, LOCK_GRACE, PROMPT_DELAY,
};
// Re-export Classic scoreboard model, view, input, battle stats, and award calculators.
pub use scoreboard::{
    awards, clock, compare_rows, link_label, personal_stats, row_at, slot_of, stats_page_layout,
    stats_page_layout_for_family, team_stats_layout, team_stats_layout_for_family, AwardRow,
    BoardPage, BoardState, CharacterRecord, CharacterStatsEntry, ClassicScoreboardView,
    DetailsSubject, Flight, FlightPoint, LogoPlacement, MatchStateFlags, NetworkEntitySummary,
    NetworkPlayerRow, PersonalStatRow, PlayerListRow, RowCursor, ScoreButtonBox, ScoreRect,
    ScoreRow, ScoreboardAction, ScoreboardController, ScoreboardEvent, ScoreboardHitTarget,
    ScoreboardInput, ScoreboardPad, ScoreboardModel, ScoreboardPort, SlotRecord, SortMode, StatsPage,
    StatsPageLayout, StatsPageRow, StatsPageRowsConfig, TabHold, TeamHeader, TeamSideLayout,
    TeamStatsLayout, TimedEntry, WorldScoreboardPort, ABOVE_PLAYER, AWARDS, AWARDS_ROWS, COLUMN,
    DETAILS_ROWS, DISPLAY_PAD, DOUBLE_CLICK, HEADER, HOLD, ICON, IDLE_QUIT, IDLE_STEP, PERSONAL,
    PITCH, RING_SIZE, STRING_PAD,
};
// Re-export `1024xH` interface plane geometry, 9-slice helpers, `TitleIntro`, and surface types.
pub use shapes::{
    draw_nine_slice, draw_nine_slice_window, encode_utf16_into, font_index_by_name,
    format_i64_utf16_into, glyph_height, identity_matrix, inside_quad, interface_height,
    make_rotation_yxz, nine_slice, nine_slice_pieces, place_interface_model, plane_point,
    projected_corners, rgba, root_anchor, rotate_x, scale_xyz, scaled, selected_color, tint,
    to_interface, to_plane_point, wrap_lines, wrap_lines_ranges, BattleUiAssets, BattleUiSurface,
    FlashyBlock, FlashyFrame, GameFamily, GameFamilyError, HudBatchSurface, IntroFrame,
    OwnedUiSurface, TitleIntro, BLACK, BODY_UNITS, CUBE_UNITS, DIMMED, DROIDEKA_UNITS, FONT_LARGE,
    FONT_MEDIUM, FONT_NAME_LARGE, FONT_NAME_MEDIUM, FONT_NAME_SMALL, FONT_NAME_TINY, FONT_SMALL,
    FONT_TINY, FOV_DEG, GREY, H_4_3, IW, LOGO_UNITS, PLANE, PREVIEW_UNITS, ROOM_SCALE, SAFE,
    SAFE_SCALE, W, WHITE,
};
// Re-export Classic spawn screen controller, model, policy, input, layout, and view types.
pub use spawn::{
    choose_frontline_post, classic_layout, fallback_logo_for_side, human_entry, playable_classes,
    queue_human_command, side_of_class, spawn_layout_for_family, spawn_map_place, spawn_policy,
    spawn_policy_from_query, team_of_class, AutoSpawnPick, CameraShot, ClassSlotLayout,
    ClassicSpawnLayout, ClassicSpawnView, HumanCommand, HumanSpawnFacts, MapProjection,
    MissionSpec, MissionTeamSpec, OpenReason, PostChangeReason, Spawn3dPlacement, SpawnClassEntry,
    SpawnEvent, SpawnHitTarget, SpawnInput, SpawnInputAction, SpawnLogoPlacement,
    SpawnMapPlacement, SpawnModel, SpawnParams, SpawnPolicy, SpawnPort, SpawnPostEntry,
    SpawnRequest, SpawnScreenController, SpawnSound, SpawnState, SpawnTeamFacts, TeamSwitchSource,
    COMMIT_WAIT, DEFAULT_UNIT, HUMAN_COMMAND_LIMIT, NAME_LIMIT, SLOTS, TAB_REPEAT,
};

// ============================================================================
// Unit tests for `bfe-battle-ui`
//
// Covers:
// - `GameFamily` selector validation (`Swbf1` vs. `Swbf2` error rejection)
// - `spawn_policy` URL query resolution and `queue_human_command` deduplication
// - `SpawnModel` frontline post selection, team switching, and request commit
// - `SpawnInput` pre-held `Space` spawn and `Tab` 0.2s command-post cycling
// - `ClassicSpawnView` perspective-projected 3D quad hit-testing
// - `WorldScoreboardPort` personal stats, end-of-match awards, and sorting
// - `TabHold` tap-vs-hold state machine and double-click row inspection
// - `PauseMenu` Escape handling, 250ms pointer-unlock grace, and confirm popups
// - `HudInputPublisher` retained state, 3-frame unit hysteresis, and chat routing
// ============================================================================
#[cfg(test)]
mod tests {
    use super::*;
    
    
    use std::collections::BTreeMap;

    // ------------------------------------------------------------------------
    // Fake SpawnPort for unit tests
    //
    // Simulates a two-team battle (Republic vs. CIS) with 5 playable classes
    // per faction and 4 command posts (`cp_1`..`cp_4`) arranged along the
    // diagonal from `(-100, -100)` to `(100, 100)` so front-line post selection
    // (`choose_frontline_post`) deterministically picks `cp_2` for Team 1 and
    // `cp_3` for Team 2.
    // ------------------------------------------------------------------------
    struct TestSpawnPort {
        /// Current human spawn state returned by `human_state()`.
        human: HumanSpawnFacts,
        /// Per-team metadata (`[team1, team2]`) returned by `team_facts(team)`.
        teams: [SpawnTeamFacts; 2],
        /// Per-team 5-class rosters (`[team1, team2]`) returned by `roster(team)`.
        rosters: [Vec<SpawnClassEntry>; 2],
        /// Per-team command post lists (`[team1, team2]`) returned by `posts(team)`.
        posts: [Vec<SpawnPostEntry>; 2],
        /// Log of `SpawnRequest`s submitted via `request(&choice)`.
        requested: Vec<SpawnRequest>,
        /// Count of `suicide()` calls from pause menu respawn.
        suicides: usize,
        /// Count of `cancel()` calls when a committed spawn is withdrawn.
        cancels: usize,
        /// Mission overview camera shots returned by `camera_shots()`.
        shots: Vec<CameraShot>,
        /// Currently active overview camera shot set via `set_view_shot(shot)`.
        active_shot: Option<CameraShot>,
    }

    impl TestSpawnPort {
        /// Constructs a default 2-team test port with 5 classes per side and 4 diagonal posts.
        fn new() -> Self {
            let make_classes = |prefix: &str, label_prefix: &str| -> Vec<SpawnClassEntry> {
                (0..5)
                    .map(|i| SpawnClassEntry {
                        class_name: format!("{prefix}_class_{i}"),
                        display_name: format!("{label_prefix} Class {i}"),
                        weapons: vec!["Blaster Rifle".to_string(), "Thermal Detonator".to_string()],
                        eligible: true,
                    })
                    .collect()
            };
            let posts_t1 = vec![
                SpawnPostEntry {
                    name: "cp_1".to_string(),
                    display_name: "Command Post 1".to_string(),
                    position: [-100.0, 0.0, -100.0],
                    owner: 1,
                    eligible: true,
                    vehicles: vec!["AT-TE".to_string()],
                },
                SpawnPostEntry {
                    name: "cp_2".to_string(),
                    display_name: "Command Post 2".to_string(),
                    position: [-20.0, 0.0, -20.0],
                    owner: 1,
                    eligible: true,
                    vehicles: Vec::new(),
                },
                SpawnPostEntry {
                    name: "cp_3".to_string(),
                    display_name: "Command Post 3".to_string(),
                    position: [20.0, 0.0, 20.0],
                    owner: 2,
                    eligible: false,
                    vehicles: Vec::new(),
                },
                SpawnPostEntry {
                    name: "cp_4".to_string(),
                    display_name: "Command Post 4".to_string(),
                    position: [100.0, 0.0, 100.0],
                    owner: 2,
                    eligible: false,
                    vehicles: Vec::new(),
                },
            ];
            // Team 2 sees the same 4 command posts, but only posts owned by team 2 (`cp_3`, `cp_4`)
            // are marked `eligible` for spawning.
            let posts_t2: Vec<SpawnPostEntry> = posts_t1
                .iter()
                .map(|p| {
                    let mut c = p.clone();
                    c.eligible = c.owner == 2;
                    c
                })
                .collect();

            Self {
                human: HumanSpawnFacts::default(),
                teams: [
                    SpawnTeamFacts {
                        side: "rep".to_string(),
                        name: "Republic".to_string(),
                        logo: "com_icon_republic".to_string(),
                        translate_objectives: true,
                        objectives: vec!["Eliminate enemy forces".to_string()],
                        reinforcements: 150,
                    },
                    SpawnTeamFacts {
                        side: "cis".to_string(),
                        name: "CIS".to_string(),
                        logo: "com_icon_cis".to_string(),
                        translate_objectives: true,
                        objectives: vec!["Capture the palace".to_string()],
                        reinforcements: 150,
                    },
                ],
                rosters: [make_classes("rep", "Clone"), make_classes("cis", "Droid")],
                posts: [posts_t1, posts_t2],
                requested: Vec::new(),
                suicides: 0,
                cancels: 0,
                shots: vec![CameraShot {
                    position: [0.0, 50.0, 100.0],
                    quaternion: [0.0, 0.0, 0.0, 1.0],
                }],
                active_shot: None,
            }
        }
    }

    // Implements the `SpawnPort` trait over `TestSpawnPort`'s in-memory fixtures.
    impl SpawnPort for TestSpawnPort {
        /// Returns a snapshot of the simulated local human player's spawn state.
        fn human_state(&self) -> HumanSpawnFacts {
            self.human.clone()
        }
        /// Returns team metadata for Team 1 (Republic) or Team 2 (CIS).
        fn team_facts(&self, team: u8) -> Option<SpawnTeamFacts> {
            match team {
                1 => Some(self.teams[0].clone()),
                2 => Some(self.teams[1].clone()),
                _ => None,
            }
        }
        /// Returns the 5-class playable roster for `team`.
        fn roster(&self, team: u8) -> Vec<SpawnClassEntry> {
            match team {
                2 => self.rosters[1].clone(),
                _ => self.rosters[0].clone(),
            }
        }
        /// Returns the 4 command posts with `eligible` flags for `team`.
        fn posts(&self, team: u8) -> Vec<SpawnPostEntry> {
            match team {
                2 => self.posts[1].clone(),
                _ => self.posts[0].clone(),
            }
        }
        /// Appends a committed `SpawnRequest` to `self.requested`.
        fn request(&mut self, choice: &SpawnRequest) {
            self.requested.push(choice.clone());
        }
        /// Increments the pause-menu `RESPAWN` suicide counter.
        fn suicide(&mut self) {
            self.suicides += 1;
        }
        /// Increments the withdrawn-commit cancel counter.
        fn cancel(&mut self) {
            self.cancels += 1;
        }
        /// Returns the simulated mission overview camera shots.
        fn camera_shots(&self) -> Vec<CameraShot> {
            self.shots.clone()
        }
        /// Records the active overview camera shot (or `None` when released).
        fn set_view_shot(&mut self, shot: Option<CameraShot>) {
            self.active_shot = shot;
        }
    }

    /// Builds a sample Theed (`Swbf1`) mission fixture where Team 1 is CIS (with
    /// Darth Maul as non-playable hero) and Team 2 is Republic (with Mace Windu
    /// as non-playable hero and `rep_inf_clone_trooper` as `DEFAULT_UNIT`).
    fn sample_mission() -> MissionSpec {
        MissionSpec {
            family: GameFamily::Swbf1,
            sides: vec!["cis".to_string(), "rep".to_string()],
            team1: Some(MissionTeamSpec {
                name: "CIS".to_string(),
                hero: Some("cis_inf_darthmaul".to_string()),
                classes: vec![
                    "cis_inf_battledroid".to_string(),
                    "cis_inf_assault".to_string(),
                    "cis_inf_darthmaul".to_string(),
                ],
            }),
            team2: Some(MissionTeamSpec {
                name: "Republic".to_string(),
                hero: Some("rep_inf_macewindu".to_string()),
                classes: vec![
                    "rep_inf_clone_trooper".to_string(),
                    "rep_inf_arc_trooper".to_string(),
                    "rep_inf_macewindu".to_string(),
                ],
            }),
        }
    }


    // ------------------------------------------------------------------------
    // Spawn policy tests
    //
    // Checks URL query resolution for default map load (opens screen on
    // `DEFAULT_UNIT`), `?spawnscreen=1` forced screen, `?network=1` online
    // mode (ignoring stale `unit=` and `spawn=`), and offline `?side=cis&spawn=cp_3`
    // auto-spawn bypass.
    // ------------------------------------------------------------------------
    #[test]
    fn test_spawn_policy_defaults_and_query_overrides() {
        let mission = sample_mission();
        // Default empty query opens the spawn screen on `DEFAULT_UNIT` (Republic, team 2).
        let p = spawn_policy_from_query("", Some(&mission));
        assert!(p.screen);
        assert_eq!(p.class_name, DEFAULT_UNIT);
        assert_eq!(p.team, 2); // Republic is team 2 on Theed
        assert_eq!(p.side, "rep");
        assert!(p.auto.is_none());

        // `spawnscreen=1` forces the interactive spawn screen even when `unit=` is set.
        let p_forced =
            spawn_policy_from_query("?unit=cis_inf_battledroid&spawnscreen=1", Some(&mission));
        assert!(p_forced.screen, "spawnscreen=1 forces the screen open");
        assert!(p_forced.auto.is_none());

        // `network=1` ignores stale `unit=` and `spawn=` parameters from offline URLs.
        let p_net = spawn_policy_from_query(
            "?network=1&unit=cis_inf_battledroid&spawn=cp_3",
            Some(&mission),
        );
        assert!(p_net.screen, "network=1 ignores stale unit= and spawn=");
        assert_eq!(p_net.class_name, DEFAULT_UNIT);
        assert_eq!(p_net.post, None);

        // Offline `side=cis&spawn=cp_3` bypasses the screen and populates `AutoSpawnPick`.
        let p_auto = spawn_policy_from_query("?side=cis&spawn=cp_3", Some(&mission));
        assert!(!p_auto.screen);
        assert_eq!(p_auto.team, 1);
        assert_eq!(p_auto.class_name, "cis_inf_battledroid");
        assert_eq!(
            p_auto.auto,
            Some(AutoSpawnPick {
                team: 1,
                class_name: "cis_inf_battledroid".to_string(),
                post: Some("cp_3".to_string()),
            })
        );
    }

    // Verifies that `playable_classes` filters out each team's hero unit while
    // `team_of_class` still recognizes heroes, and tests `queue_human_command`
    // deduplication semantics.
    #[test]
    fn test_playable_classes_and_human_commands() {
        let mission = sample_mission();
        let t1_classes = playable_classes(mission.team(1));
        assert_eq!(
            t1_classes,
            vec![
                "cis_inf_battledroid".to_string(),
                "cis_inf_assault".to_string()
            ]
        );
        assert_eq!(side_of_class(Some(&mission), "cis_inf_battledroid"), "cis");
        assert_eq!(team_of_class(Some(&mission), "rep_inf_macewindu"), 2);

        assert_eq!(
            human_entry(&HumanCommand::Team(2)),
            Some(HumanCommand::Team(2))
        );
        assert_eq!(human_entry(&HumanCommand::Team(0)), None);

        let mut queue = Vec::new();
        assert!(queue_human_command(&mut queue, &HumanCommand::Team(1)));
        assert!(queue_human_command(
            &mut queue,
            &HumanCommand::Spawn {
                class_name: "rep_inf_clone_trooper".to_string(),
                post: Some("cp_2".to_string()),
            }
        ));
        // Repeated Team command deduplicates and moves to the back of the queue.
        assert!(queue_human_command(&mut queue, &HumanCommand::Team(2)));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[1], HumanCommand::Team(2));
    }

    // ------------------------------------------------------------------------
    // Spawn model, input, layout, view, and hit tests
    // ------------------------------------------------------------------------
    // Verifies `SpawnModel` opening on the frontline command post (`cp_2`),
    // stepping classes, switching teams (`cp_3`), and committing a `SpawnRequest`.
    #[test]
    fn spawn_hud_displays_tickets_instead_of_team_ids() {
        use bfe_render::hud_model::{HudModel, layout::HudFrame as H};
        let mut port = TestSpawnPort::new();
        port.teams[0].reinforcements = 173;
        port.teams[1].reinforcements = 142;
        let mut model = SpawnModel::new();
        model.open(&port, OpenReason::Start);
        let view = ClassicSpawnView::default();
        let mut hud = HudModel::new();
        view.sync_hud_inputs(&model, &port, false, &mut hud.input);
        assert_eq!(hud.input[H::OWN], 173.0);
        assert_eq!(hud.input[H::FOE], 142.0);
    }

    #[test]
    fn test_spawn_model_team_class_post_and_commit() {
        let port = TestSpawnPort::new();
        let mut model = SpawnModel::new();
        model.open(&port, OpenReason::Start);
        assert!(model.is_open());
        assert_eq!(model.team, 1);
        assert_eq!(model.class_index, 0);
        // Frontline post for team 1 is cp_2 (closest to enemy cp_3/cp_4).
        assert_eq!(model.post.as_deref(), Some("cp_2"));

        // Stepping to the next class updates `class_index` to slot 1.
        assert!(model.next_class(&port));
        assert_eq!(model.class_index, 1);

        // Switching to team 2 resets `class_index` to 0 and picks team 2's first eligible post (`cp_3`).
        assert!(model.switch_team(&port, TeamSwitchSource::Key, 0.0));
        assert_eq!(model.team, 2);
        assert_eq!(model.post.as_deref(), Some("cp_3"));

        // Committing transitions `model.state` to `Committed` and returns the `SpawnRequest`.
        let Some(req) = model.commit(&port) else {
            panic!("commit on valid spawn selection must return Some(SpawnRequest)");
        };
        assert_eq!(model.state, SpawnState::Committed);
        assert_eq!(req.team, 2);
        assert_eq!(req.class_name, "cis_class_0");
        assert_eq!(req.post, "cp_3");
    }

    include!("page_tests.rs");

    // Verifies two subtle 2004 `ifs_spawndisplay` input rules:
    // 1. Holding `Space` before `open()` survives `input.reset()` and triggers
    //    an immediate spawn on the first `update()` frame.
    // 2. Holding `Tab` repeats command post cycling every `TAB_REPEAT` (0.2s).
    #[test]
    fn test_spawn_input_space_held_before_open_and_tab_repeat() {
        let port = TestSpawnPort::new();
        let mut model = SpawnModel::new();
        let mut input = SpawnInput::new(768.0);

        // Space held before the screen opens persists across reset() and spawns on the first frame!
        input.key(&model, "Space", true, false, false, |_, _| None);
        model.open(&port, OpenReason::Death);
        input.reset(768.0);
        assert!(input.held.has_code("Space"));
        let act = input.update(0.016, &mut model, &port, 0.0, |_, _, _| None);
        assert_eq!(act, SpawnInputAction::Spawn);

        // Tab repeat every 0.2s cycles command posts.
        input.key(&model, "Space", false, false, true, |_, _| None);
        // First Tab press lands on post_cycle[1] == cp_2, advancing counter to cp_1; second step advances to cp_1.
        input.key(&model, "Tab", true, false, true, |_, _| None);
        input.update(0.016, &mut model, &port, 0.0, |_, _, _| None);
        input.update(0.25, &mut model, &port, 0.0, |_, _, _| None);
        assert_eq!(model.post.as_deref(), Some("cp_1"));
    }

    // Verifies perspective-projected quad hit-testing (`ClassicSpawnView::hit`)
    // against both the 45-degree X-tipped `SPAWN` button and the 35-degree
    // Y-tilted soldier class slots.
    #[test]
    fn test_spawn_classic_layout_and_hit_testing() {
        let mut port = TestSpawnPort::new();
        let mut surface = OwnedUiSurface::new(1024, 768);
        // Open the controller at 4:3 (`768.0`) and run a full draw pass into `OwnedUiSurface`
        // so `ClassicSpawnView` caches the layout and resolves surface assets.
        let mut ctrl = SpawnScreenController::new(768.0);
        ctrl.open(&mut port, OpenReason::Start, 768.0);
        ctrl.view.draw(&mut surface, &ctrl.model, &port);

        let fh = surface.font_height(FONT_TINY);
        let layout = classic_layout(768.0, fh);
        assert_eq!(layout.slots.len(), SLOTS);

        // Hit-test the SPAWN button center.
        let spawn_hit = ctrl.view.hit(
            layout.spawn.x,
            layout.spawn.y,
            768.0,
            fh,
            &ctrl.model,
            &port,
        );
        assert_eq!(spawn_hit, Some(SpawnHitTarget::Spawn));

        // Hit-test the second class slot (index 1).
        let slot1 = layout.slots[1];
        let slot_hit = ctrl
            .view
            .hit(slot1.x, slot1.y, 768.0, fh, &ctrl.model, &port);
        assert_eq!(slot_hit, Some(SpawnHitTarget::Class(1)));
    }

    // ------------------------------------------------------------------------
    // Scoreboard and battle stats tests
    // ------------------------------------------------------------------------
    /// Builds a 3-character scoreboard fixture (`Alpha` local human on Team 1,
    /// `Droid-1` AI bot on Team 2, `Bravo` remote human on Team 1) with headshots,
    /// vehicles destroyed, living streak, nemesis/bait counts, and network link kinds.
    fn sample_scoreboard_port() -> WorldScoreboardPort {
        let mut port = WorldScoreboardPort::new();
        port.network = true;
        // Slot 0 (`Alpha`): local human player on Team 1 with direct IPv4 connection.
        let mut c0 = CharacterStatsEntry {
            slot: 0,
            team: 1,
            name: "Alpha".to_string(),
            kills: 12,
            team_kills: 1,
            deaths: 3,
            points: 8,
            human: true,
            local: true,
            ping: Some(24),
            link_kind: "direct4".to_string(),
            record: CharacterRecord::default(),
            tally: Default::default(),
        };
        c0.record.slots[0].headshots = 5;
        c0.record.slots[0].vehicles_destroyed = 2;
        c0.record.slots[0].spree = 4;
        c0.record.slots[0].life_best = 95.8;
        c0.record.slots[0].escapes = 1;
        c0.record.slots[0].victims.insert(1, 6);
        SlotRecord::add_time(
            &mut c0.record.slots[0].classes,
            5,
            "rep_inf_trooper",
            Some("Clone Trooper"),
            65.0,
        );

        // Slot 1 (`Droid-1`): AI unit on Team 2 with 9 deaths (`BANTHA FODDER`) and 3 kills on Alpha (`NEMESIS`).
        let mut c1 = CharacterStatsEntry {
            slot: 1,
            team: 2,
            name: "Droid-1".to_string(),
            kills: 7,
            team_kills: 0,
            deaths: 9,
            points: 4,
            human: false,
            local: false,
            ping: None,
            link_kind: String::new(),
            record: CharacterRecord::default(),
            tally: Default::default(),
        };
        c1.record.slots[1].deaths = 9;
        c1.record.slots[1].victims.insert(0, 3);

        // Slot 2 (`Bravo`): remote human player on Team 1 with 15 points and relay IPv6 link.
        let c2 = CharacterStatsEntry {
            slot: 2,
            team: 1,
            name: "Bravo".to_string(),
            kills: 10,
            team_kills: 0,
            deaths: 2,
            points: 15,
            human: true,
            local: false,
            ping: Some(42),
            link_kind: "relay6".to_string(),
            record: CharacterRecord::default(),
            tally: Default::default(),
        };

        port.characters = vec![c0, c1, c2];
        port
    }

    // Verifies `clock()` formatting, the 10-row personal stats list (including
    // the network `CONNECTION` row and leading space on `LONGEST LIVING STREAK`),
    // and the 8 end-of-battle award rows (`TANK BUSTER`, `KILLING SPREE`, etc.).
    #[test]
    fn test_battle_stats_personal_and_awards() {
        let port = sample_scoreboard_port();
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(65.9), "1:05");
        assert_eq!(clock(754.0), "12:34");

        let personal = port.personal(0);
        // 9 standard personal stats + 1 network CONNECTION row for human player.
        assert_eq!(personal.len(), 10);
        assert_eq!(personal[0].value, "5"); // HEAD SHOTS
        assert_eq!(personal[1].value, "Clone Trooper 1:05"); // FAVORITE CLASS
        assert_eq!(personal[4].value, " 1:35"); // LONGEST LIVING STREAK (leading space)
        assert_eq!(personal[5].value, "1"); // NARROW ESCAPES
        assert_eq!(personal[6].value, "2"); // VEHICLES DESTROYED
        assert_eq!(personal[7].value, "Droid-1 (3)"); // NEMESIS
        assert_eq!(personal[8].value, "Droid-1 (6)"); // BAIT
        assert_eq!(personal[9].label, "CONNECTION");
        assert_eq!(personal[9].value, "DIRECT IPV4");

        // Verify all 8 end-of-match awards resolve to the expected winners and counts.
        let aw = port.awards();
        assert_eq!(aw.len(), 8);
        assert_eq!(aw[0].label, "TANK BUSTER");
        assert_eq!(aw[0].text, "Alpha (2)");
        assert_eq!(aw[1].label, "KILLING SPREE");
        assert_eq!(aw[1].text, "Alpha (4)");
        assert_eq!(aw[6].label, "BANTHA FODDER");
        assert_eq!(aw[6].text, "Droid-1 (9)");
        assert_eq!(aw[7].label, "DEAD EYE");
        assert_eq!(aw[7].text, "Alpha (5)");
    }

    // Verifies `ScoreboardModel` row sorting (accounting for `-2 * team_kills`),
    // initial focus on the local human player, sorting by `Points`, flipping sides,
    // navigating between `Table` / `Details` / `Awards`, and the 30s idle auto-close.
    #[test]
    fn test_scoreboard_model_sort_flip_pages_and_idle_quit() {
        let port = sample_scoreboard_port();
        let mut model = ScoreboardModel::new();
        assert!(model.open(BoardState::End, &port));
        assert!(model.is_open());
        // Alpha has shown_kills = 12 - 2*1 = 10; Bravo has 10 kills and fewer deaths (2 < 3), so Bravo sorts first!
        assert_eq!(model.lists[0][0].name, "Bravo");
        assert_eq!(model.lists[0][1].name, "Alpha");
        // Selection opens on the local human player (Alpha, index 1 on side 1).
        assert_eq!(model.side, 1);
        assert_eq!(model.selected, 1);

        // Sort by POINTS: Bravo (15) before Alpha (8).
        assert!(model.sort_by(SortMode::Points, &port));
        assert_eq!(model.mode, SortMode::Points);
        assert!(!model.reverse);

        // Flip to side 2 (Droid-1).
        assert!(model.flip());
        assert_eq!(model.side, 2);
        assert_eq!(model.selected, 0);

        // Show DETAILS then back.
        assert!(model.show_details());
        assert_eq!(model.page, BoardPage::Details);
        assert_eq!(model.subject.as_ref().map(|s| s.name.as_str()), Some("Droid-1"));
        assert!(model.back(&port));
        assert_eq!(model.page, BoardPage::Table);

        // Show AWARDS on END scoreboard.
        assert!(model.show_awards());
        assert_eq!(model.page, BoardPage::Awards);
        assert!(model.back(&port));

        // 30s idle timer (clamped to 0.5s per update call; 60 steps reach 0.0, 61st crosses below 0.0).
        for _ in 0..60 {
            assert!(!model.update(0.5));
        }
        assert!(model.update(0.5));
    }

    // Verifies `TabHold` tap-to-latch (`< 0.5s` stays open until the next `Tab`
    // release) and double-clicking a player row within `0.4s` to open `Details`.
    #[test]
    fn test_scoreboard_tab_hold_and_double_click() {
        let mut tab = TabHold::default();
        tab.start(0.0);
        // Released at 0.2s (< 0.5s HOLD): becomes tapped, stays open.
        assert!(!tab.step(false, 0.2));
        assert!(tab.tapped());
        assert!(!tab.step(false, 0.8));
        // Pressed again at 1.0s, then released at 1.1s: closes!
        assert!(!tab.step(true, 1.0));
        assert!(!tab.tapped());
        assert!(tab.step(false, 1.1));

        let port = sample_scoreboard_port();
        let surface = OwnedUiSurface::new(1024, 768);
        let mut ctrl = ScoreboardController::new(768.0);
        assert!(ctrl.peek(&port, &surface, false, false));
        let layout = team_stats_layout(768.0);
        let row0_x = layout.sides[0].left + 20.0;
        let row0_y = layout.top;
        // Double-click row 0 within 0.4s opens DETAILS.
        ctrl.input.click(row0_x, row0_y, |x, y| {
            ctrl.view.hit(x, y, &ctrl.model, &port, &surface)
        });
        let mut port_mut = port.clone();
        ctrl.update(0.1, &mut port_mut, &surface, false, false);
        ctrl.input.click(row0_x, row0_y, |x, y| {
            ctrl.view.hit(x, y, &ctrl.model, &port_mut, &surface)
        });
        ctrl.update(0.1, &mut port_mut, &surface, false, false);
        assert_eq!(ctrl.model.page, BoardPage::Details);
    }

    // The end table's DONE: Return (nothing pointed at, or the pointer on nothing), a click
    // on it, the pad's back button and the 30 s idle clock; Return on a pointed control
    // presses that control, and the pad's confirm and third button open AWARDS and DETAILS.
    #[test]
    fn test_scoreboard_end_table_done_by_key_pointer_and_pad() {
        let surface = OwnedUiSurface::new(1024, 768);
        let finished = || {
            let mut port = sample_scoreboard_port();
            port.can_restart = true;
            port.state = MatchStateFlags { over: true, game_over: true, finished: true };
            port
        };
        let open = |port: &mut WorldScoreboardPort| {
            let mut ctrl = ScoreboardController::new(768.0);
            ctrl.update(0.016, port, &surface, false, false);
            assert_eq!(ctrl.model.state, BoardState::End);
            ctrl
        };
        let enter = |ctrl: &mut ScoreboardController, port: &mut WorldScoreboardPort| {
            let (model, view) = (&ctrl.model, &ctrl.view);
            ctrl.input.key("Enter", true, false, true, true, |x, y| view.hit(x, y, model, port, &surface));
            ctrl.input.key("Enter", false, false, true, true, |_, _| None);
            ctrl.update(0.016, port, &surface, false, false);
        };

        // Return as the board opens: DONE, wherever the resting pointer is.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        enter(&mut ctrl, &mut port);
        assert_eq!(port.restarted_count, 1);

        // A held key's repeat presses nothing.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        ctrl.input.key("Enter", true, true, true, true, |_, _| None);
        ctrl.update(0.016, &mut port, &surface, false, false);
        assert_eq!(port.restarted_count, 0);

        // The pointer moved onto DETAILS: Return presses it. On that page Return does not
        // leave, and the pad's back returns to the table, then leaves.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        let details = (0..768)
            .step_by(4)
            .flat_map(|y| (0..1024).step_by(4).map(move |x| [f64::from(x), f64::from(y)]))
            .find(|p| ctrl.view.hit(p[0], p[1], &ctrl.model, &port, &surface) == Some(ScoreboardHitTarget::Details))
            .expect("the end table has DETAILS");
        ctrl.input.move_cursor(details[0], details[1]);
        enter(&mut ctrl, &mut port);
        assert_eq!((ctrl.model.page, port.restarted_count), (BoardPage::Details, 0));
        ctrl.input.move_cursor(1.0, 1.0);
        enter(&mut ctrl, &mut port);
        assert_eq!((ctrl.model.page, port.restarted_count), (BoardPage::Details, 0));
        assert!(ctrl.pad(ScoreboardPad::Back, &mut port, 768.0));
        assert_eq!((ctrl.model.page, port.restarted_count), (BoardPage::Table, 0));
        // The pointer on nothing: Return is DONE.
        ctrl.input.move_cursor(2.0, 2.0);
        enter(&mut ctrl, &mut port);
        assert_eq!(port.restarted_count, 1);

        // A click on DONE.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        let done = (0..768)
            .step_by(4)
            .flat_map(|y| (0..1024).step_by(4).map(move |x| [f64::from(x), f64::from(y)]))
            .find(|p| ctrl.view.hit(p[0], p[1], &ctrl.model, &port, &surface) == Some(ScoreboardHitTarget::Done))
            .expect("the end table has DONE");
        ctrl.input.move_cursor(done[0], done[1]);
        let (model, view) = (&ctrl.model, &ctrl.view);
        ctrl.input.button(0, true, true, |x, y| view.hit(x, y, model, &port, &surface));
        ctrl.update(0.016, &mut port, &surface, false, false);
        assert_eq!(port.restarted_count, 1);

        // The pad: confirm is AWARDS, back leaves it and then is DONE, the third DETAILS.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        assert!(ctrl.pad(ScoreboardPad::Confirm, &mut port, 768.0));
        assert_eq!(ctrl.model.page, BoardPage::Awards);
        assert!(ctrl.pad(ScoreboardPad::Back, &mut port, 768.0));
        assert!(ctrl.pad(ScoreboardPad::Details, &mut port, 768.0));
        assert_eq!(ctrl.model.page, BoardPage::Details);
        assert!(ctrl.pad(ScoreboardPad::Back, &mut port, 768.0));
        assert!(ctrl.pad(ScoreboardPad::Back, &mut port, 768.0));
        assert_eq!(port.restarted_count, 1);

        // The table during play keeps the pad's buttons.
        let mut port = sample_scoreboard_port();
        let mut ctrl = ScoreboardController::new(768.0);
        assert!(ctrl.peek(&port, &surface, false, false));
        assert!(!ctrl.pad(ScoreboardPad::Back, &mut port, 768.0));

        // Left alone, it leaves after 30 s.
        let mut port = finished();
        let mut ctrl = open(&mut port);
        for _ in 0..59 {
            ctrl.update(0.5, &mut port, &surface, false, false);
        }
        assert_eq!(port.restarted_count, 0);
        for _ in 0..3 {
            ctrl.update(0.5, &mut port, &surface, false, false);
        }
        assert_eq!(port.restarted_count, 1);
    }

    // ------------------------------------------------------------------------
    // Pause menu tests
    // ------------------------------------------------------------------------
    // Verifies `with_settings` URL query rewriting (`tier=`, `heroes=`, `size=`),
    // `Escape` keydown/keyup open and resume-on-release, the 250ms pointer-unlock
    // grace window (`LOCK_GRACE`), and `confirm-suicide` `YES`/`NO` dialog navigation.
    #[test]
    fn test_pause_menu_escape_confirm_popups_and_with_settings() {
        let surface = OwnedUiSurface::new(1024, 768);
        let mut settings = BTreeMap::new();
        settings.insert("aiDifficulty".to_string(), "hard".to_string());
        settings.insert("aiHeroes".to_string(), "true".to_string());
        settings.insert("battleSize".to_string(), "250".to_string());

        let rewritten = with_settings(
            "http://localhost/?map=nab2&tier=easy&heroes=0&size=150&noreload#top",
            &settings,
        );
        assert_eq!(
            rewritten,
            "http://localhost/?map=nab2&tier=hard&heroes=1&size=250&noreload#top"
        );

        let mut menu = PauseMenu::new();
        menu.enable_respawn(Some(PauseRespawnConfig {
            label: None,
            prompt: None,
            available: true,
        }));

        // Escape opens the menu on keydown.
        assert!(menu.handle_key("Escape", true, false, &surface, &settings));
        assert!(menu.is_open);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));

        // Second Escape keydown arms resume_on_release, and keyup closes with resume = true.
        assert!(menu.handle_key("Escape", true, false, &surface, &settings));
        assert!(menu.is_open);
        assert!(menu.handle_key("Escape", false, false, &surface, &settings));
        assert!(!menu.is_open);
        assert_eq!(menu.close_events, vec![true]);

        // Pointer unlock grace: Escape within 250ms of open("pointer") does not close.
        menu.open("pointer", 768.0);
        menu.update(0.1);
        menu.handle_key("Escape", true, false, &surface, &settings);
        menu.handle_key("Escape", false, false, &surface, &settings);
        assert!(
            menu.is_open,
            "Escape within 250ms of pointer unlock is ignored"
        );

        // Navigate down from RESUME GAME to RESPAWN (index 3, under the bug report row, RESUME GAME
        // and OPTIONS) and press Enter -> opens confirm-suicide with NO (1) focused.
        menu.handle_key("ArrowDown", true, false, &surface, &settings);
        menu.handle_key("ArrowDown", true, false, &surface, &settings);
        assert_eq!(menu.focused_row, 3);
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.top().map(|s| s.id()), Some("confirm-suicide"));
        // Pressing Enter immediately chooses NO (focused_button == 1), returning to Main without respawning.
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
        assert_eq!(menu.respawn_triggered, 0);

        // Open confirm-suicide again, flip to YES with ArrowLeft, and press Enter -> respawns and closes.
        menu.handle_key("Enter", true, false, &surface, &settings);
        menu.handle_key("ArrowLeft", true, false, &surface, &settings);
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.respawn_triggered, 1);
        assert!(!menu.is_open);
    }

    // The bug report row stands above the game's rows; the menu still opens on RESUME GAME, so
    // Escape then Enter resumes as it always did. Its sheet takes Tab, the arrows and Enter,
    // swallows every other key and is left by CANCEL or Escape, never by Backspace.
    #[test]
    fn friend_marks_follow_roster_slots_and_never_pass_to_a_replacement() {
        use crate::scoreboard::PlayerListRow;
        let surface = OwnedUiSurface::new(1024, 768);
        let settings: BTreeMap<String, String> = BTreeMap::new();
        let player = |slot, name: &str| PlayerListRow {
            slot, team: 1, name: name.into(), ping: None, link: String::new(),
            human: true, local: slot == 3,
        };
        let mut menu = PauseMenu::new();
        menu.show_player_list = true;
        menu.set_players(vec![player(3, "Me"), player(8, "Ace"), player(14, "Ace")]);
        menu.open("key", 768.);
        menu.focused_row = menu.visible_rows(&surface).iter().position(|r| r.0 == PauseRowId::PlayerList).unwrap();
        let key = |menu: &mut PauseMenu, code: &str| menu.handle_key(code, true, false, &surface, &settings);
        assert!(key(&mut menu, "Enter"));
        assert!(menu.friend_target().is_none());
        menu.toggle_friend(3, "Me");
        assert!(!menu.is_friend(3, "Me"));
        assert!(key(&mut menu, "ArrowDown"));
        assert!(!menu.is_friend(8, "Ace"));
        assert!(key(&mut menu, "Enter"));
        menu.handle_key("Enter", true, true, &surface, &settings);
        assert!(menu.is_friend(8, "Ace"));
        assert!(!menu.is_friend(14, "Ace"));
        menu.set_players(vec![player(8, "Ace"), player(14, "Ace")]);
        assert_eq!(menu.friend_target().unwrap().slot, 8);
        menu.toggle_friend(8, "Ace");
        assert!(!menu.is_friend(8, "Ace"));
        assert!(key(&mut menu, "Space"));
        assert!(menu.is_friend(8, "Ace"));
        menu.set_players(vec![player(8, "Scout")]);
        menu.toggle_friend(8, "Ace");
        assert!(!menu.is_friend(8, "Scout"));
        assert!(!menu.is_friend(8, "Ace"));
        menu.toggle_friend(8, "Scout");
        assert!(menu.is_friend(8, "Scout"));
        menu.set_players(Vec::new());
        assert!(!menu.is_friend(8, "Scout"));
        assert!(menu.friend_target().is_none());
    }

    #[test]
    fn the_bug_report_row_is_first_and_its_sheet_keeps_the_keys() {
        use crate::pause::menu::{BUG_CANCEL, BUG_CREDIT, BUG_MESSAGE, BUG_NICKNAME, BUG_SEND, RESUME_ROW};
        let surface = OwnedUiSurface::new(1024, 768);
        let settings: BTreeMap<String, String> = BTreeMap::new();
        let focus = |menu: &PauseMenu| match menu.top() {
            Some(PauseScreenState::BugReport { focus, .. }) => Some(*focus),
            _ => None,
        };
        let mut menu = PauseMenu::new();
        menu.handle_key("Escape", true, false, &surface, &settings);
        menu.handle_key("Escape", false, false, &surface, &settings);
        let rows = menu.visible_rows(&surface);
        assert_eq!(rows[0], (PauseRowId::BugReport, "SUBMIT BUG REPORT".to_string()));
        assert_eq!(rows[RESUME_ROW].0, PauseRowId::Resume);
        assert_eq!(menu.focused_row, RESUME_ROW, "the menu opens on RESUME GAME");
        // Enter straight after opening resumes.
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert!(!menu.is_open);

        // Up from RESUME GAME is the bug report row; Enter opens its sheet on the message.
        menu.bug_credit_suggestion = "Blue Squadron".to_string();
        menu.open("key", 768.0);
        menu.handle_key("ArrowUp", true, false, &surface, &settings);
        assert_eq!(menu.focused_row, 0);
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.top().map(|s| s.id()), Some("bugreport"));
        assert_eq!(focus(&menu), Some(BUG_MESSAGE));
        assert!(menu.is_open, "the battle stays paused under the sheet");

        // Keys that are not the sheet's go nowhere: Backspace and W do not leave or move it.
        for key in ["Backspace", "KeyW", "KeyS", "ArrowUp", "ArrowLeft"] {
            assert!(menu.handle_key(key, true, false, &surface, &settings), "{key} is swallowed");
            assert_eq!(focus(&menu), Some(BUG_MESSAGE), "{key}");
        }
        // The profile suggests a name but each new report starts without consent.
        assert_eq!(menu.bug_credit(), None);
        menu.handle_key("Tab", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CREDIT));
        menu.focus_bug_report(BUG_NICKNAME);
        assert_eq!(focus(&menu), Some(BUG_CREDIT), "the nickname is disabled");
        menu.handle_key("Tab", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_SEND));
        menu.handle_key("Tab", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CANCEL));
        menu.handle_key("Tab", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_MESSAGE));
        menu.handle_key("ArrowDown", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CREDIT));
        menu.handle_key("ArrowDown", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_SEND));
        menu.handle_key("ArrowRight", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CANCEL));
        menu.handle_key("ArrowLeft", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_SEND));
        menu.handle_key("ArrowUp", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CREDIT));
        menu.handle_key("ArrowUp", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_MESSAGE));

        // With the message lit Enter and Space are the box's (a new line, a word's space): they
        // never press SEND. On SEND, Enter asks the client to send, once per press (a held key
        // does not repeat it) and the sheet stays for the answer.
        menu.handle_key("Enter", true, false, &surface, &settings);
        menu.handle_key("Space", true, false, &surface, &settings);
        assert_eq!((focus(&menu), menu.bug_send_triggered), (Some(BUG_MESSAGE), 0));
        menu.handle_key("Tab", true, false, &surface, &settings);
        menu.handle_key("Space", true, false, &surface, &settings);
        menu.handle_key("Space", true, true, &surface, &settings);
        assert_eq!(menu.bug_credit(), Some("Blue Squadron"));
        menu.handle_key("Tab", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_NICKNAME));
        menu.edit_bug_nickname("Green Squadron".into());
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.bug_send_triggered, 0);
        menu.handle_key("Tab", true, false, &surface, &settings);
        menu.handle_key("Enter", true, false, &surface, &settings);
        menu.handle_key("Enter", true, true, &surface, &settings);
        assert_eq!((focus(&menu), menu.bug_send_triggered), (Some(BUG_SEND), 1));
        assert_eq!(menu.bug_credit(), Some("Green Squadron"));

        // CANCEL and Escape both return to the pause menu, which stays open on the row it left.
        menu.handle_key("ArrowRight", true, false, &surface, &settings);
        menu.handle_key("Space", true, false, &surface, &settings);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
        assert_eq!(menu.focused_row, 0);
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_MESSAGE));
        assert_eq!(menu.bug_credit(), None);
        menu.set_bug_credit(true);
        assert_eq!(menu.bug_credit(), Some("Blue Squadron"));
        menu.handle_key("Escape", true, false, &surface, &settings);
        menu.handle_key("Escape", false, false, &surface, &settings);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
        assert!(menu.is_open, "Escape on the sheet leaves the sheet, not the menu");

        // A click: the parts light, SEND asks the client, CANCEL leaves; outside the sheet
        // these do nothing.
        menu.press_bug_report(true);
        assert_eq!(menu.bug_send_triggered, 1, "no sheet, no send");
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.bug_credit(), None, "Escape forgets the credit");
        menu.set_bug_credit(true);
        menu.edit_bug_nickname("Test Pilot".into());
        menu.set_bug_credit(false);
        assert_eq!(menu.bug_credit(), None, "credit can be withdrawn before sending");
        // While a report goes, no key, click or typing changes what it was sent with.
        menu.set_bug_credit(true);
        menu.focus_bug_report(BUG_SEND);
        menu.bug_busy = true;
        menu.handle_key("ArrowUp", true, false, &surface, &settings);
        assert_eq!(focus(&menu), Some(BUG_CREDIT));
        menu.sounds.clear();
        for key in ["Enter", "NumpadEnter", "Space"] {
            assert!(menu.handle_key(key, true, false, &surface, &settings));
        }
        menu.set_bug_credit(false);
        menu.edit_bug_nickname("Someone Else".into());
        assert_eq!(menu.bug_credit(), Some("Test Pilot"));
        assert!(menu.sounds.is_empty(), "a resting switch makes no sound");
        menu.bug_busy = false;
        menu.handle_key("Enter", true, false, &surface, &settings);
        assert_eq!(menu.bug_credit(), None, "the switch is back once the answer is in");
        menu.focus_bug_report(BUG_CANCEL);
        assert_eq!(focus(&menu), Some(BUG_CANCEL));
        menu.press_bug_report(true);
        assert_eq!((focus(&menu), menu.bug_send_triggered), (Some(BUG_SEND), 2));
        menu.press_bug_report(false);
        assert_eq!(menu.top(), Some(&PauseScreenState::Main));
    }



}
