//! Slint model synchronization and action routing for page-look battle screens:
//! spawn screen, scoreboard, and pause menu.
use super::text_language::caption;
use bfe_render::hud_model2::message::uppercase;

use super::{
    battle::BattleController,
    settings::AppSettingsStore,
    slint_ui::{
        BattleChatLine, BattleClassModel, BattleModel, BattlePauseActionModel, BattlePinModel,
        BattleScorePlayerModel, BattleStatLineModel, BattleTeamModel, CountMotionModel, GameUi,
        ListEntry, ManageFact, ManageModel, Theme,
    },
};
use bfe_battle_ui::{
    pause::{PauseHitTarget, PauseHotspot, PauseScreenState},
    scoreboard::{BoardPage, BoardState, ScoreboardAction, ScoreboardHitTarget, ScoreboardPort, SortMode},
    shapes::HudBatchSurface,
    spawn::{SpawnHitTarget, SpawnPort, TeamSwitchSource},
};
use bfe_shell::page::SpawnBattleStatus;
use super::slint_models::sync_rows;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, rc::Rc};

/// The lists the battle screens repeat over. They live as long as the window does and are handed to the
/// `BattleModel` global once; each sync brings them up to date row by row (slint_models.rs), so the rows
/// keep their hover, held press and double-click state.
pub(super) struct BattleLists {
    // The server changes this line once a second during a countdown.
    notice: RefCell<(usize, String)>,
    pub(super) spectator_language: std::cell::Cell<usize>,
    chat_lines: Rc<VecModel<BattleChatLine>>,
    chat_caret: slint::Timer,
    prompt: std::cell::Cell<Option<(usize, bfe_battle_ui::ChatChannel)>>,
    classes: Rc<VecModel<BattleClassModel>>,
    objectives: Rc<VecModel<SharedString>>,
    pins: Rc<VecModel<BattlePinModel>>,
    team1_rows: Rc<VecModel<BattleScorePlayerModel>>,
    team2_rows: Rc<VecModel<BattleScorePlayerModel>>,
    detail_lines: Rc<VecModel<BattleStatLineModel>>,
    award_lines: Rc<VecModel<BattleStatLineModel>>,
    pause_rows: Rc<VecModel<BattlePauseActionModel>>,
    pause_players: Rc<VecModel<ListEntry>>,
    manage: ManageLists,
    stats2: super::slint_battle_stats::Stats2Lists,
    // Preserve the list's hover and scroll state while names and badges are unchanged.
    player_names: RefCell<Vec<(String, String)>>,
}

impl BattleLists {
    pub(super) fn new(root: &GameUi) -> Self {
        let bm = root.global::<BattleModel>();
        let lists = Self {
            notice: Default::default(),
            spectator_language: Default::default(),
            chat_lines: Rc::default(),
            chat_caret: slint::Timer::default(),
            prompt: Default::default(),
            classes: Rc::default(),
            objectives: Rc::default(),
            pins: Rc::default(),
            team1_rows: Rc::default(),
            team2_rows: Rc::default(),
            detail_lines: Rc::default(),
            award_lines: Rc::default(),
            pause_rows: Rc::default(),
            pause_players: Rc::default(),
            manage: Default::default(),
            player_names: RefCell::default(),
            stats2: Default::default(),
        };
        lists.stats2.bind(root);
        lists.manage.bind(root);
        bm.set_classes(ModelRc::from(lists.classes.clone()));
        bm.set_chat_lines(ModelRc::from(lists.chat_lines.clone()));
        bm.set_objectives(ModelRc::from(lists.objectives.clone()));
        bm.set_pins(ModelRc::from(lists.pins.clone()));
        bm.set_score_team1_rows(ModelRc::from(lists.team1_rows.clone()));
        bm.set_score_team2_rows(ModelRc::from(lists.team2_rows.clone()));
        bm.set_score_detail_lines(ModelRc::from(lists.detail_lines.clone()));
        bm.set_score_award_lines(ModelRc::from(lists.award_lines.clone()));
        bm.set_pause_main_rows(ModelRc::from(lists.pause_rows.clone()));
        bm.set_pause_players(ModelRc::from(lists.pause_players.clone()));
        lists
    }
}

#[derive(Clone, Debug)]
pub(super) enum BattleUiAction {
    SpawnSelectTeam(u8),
    SpawnToggleTeam,
    SpawnSelectClass(usize),
    SpawnSelectPin(String),
    SpawnClicked,
    Spectate,
    SpawnFigureDown(f32, f32),
    SpawnFigureMove(f32, f32),
    SpawnFigureUp,
    ScoreSelectPage(String),
    ScoreSortClicked(String),
    ScoreRowClicked(i32, i32),
    ScoreRowDoubleClicked(i32, i32),
    ScoreTeamScrolled(i32, i32),
    ScoreLeftFootClicked,
    ScoreMidFootClicked,
    ScoreRightFootClicked,
    PauseRowHovered(usize),
    PauseRowActivated(usize),
    PauseOptionHovered(usize),
    PauseOptionActivated(usize),
    ConsoleRow(usize, bool),
    PausePlayerSelected(usize),
    PauseFriendToggled(usize, String),
    PauseBackHovered,
    PauseBackActivated,
    PauseConfirmHovered(usize),
    PauseConfirmAccepted,
    PauseConfirmCancelled,
    PauseThemeChanged(usize),
    /// Edits, focus changes and actions on the report sheet.
    BugEdited(String),
    BugCredit(bool),
    BugNickname(String),
    BugFocused(usize),
    BugSend,
    BugCancel,
    ManageFocused(usize),
    ManageChosen(usize, usize),
    ManagePressed(usize),
}

pub(super) fn register_battle_callbacks(
    root: &GameUi,
    actions: &Rc<RefCell<Vec<BattleUiAction>>>,
) {
    let bm = root.global::<BattleModel>();
    let push = |a: &Rc<RefCell<Vec<BattleUiAction>>>, act: BattleUiAction| {
        a.borrow_mut().push(act);
    };

    let q = Rc::clone(actions);
    bm.on_select_team(move |team| push(&q, BattleUiAction::SpawnSelectTeam(team.clamp(1, 2) as u8)));
    let q = Rc::clone(actions);
    bm.on_toggle_team(move || push(&q, BattleUiAction::SpawnToggleTeam));
    let q = Rc::clone(actions);
    bm.on_select_class(move |idx| push(&q, BattleUiAction::SpawnSelectClass(idx.max(0) as usize)));
    let q = Rc::clone(actions);
    bm.on_select_pin(move |id| push(&q, BattleUiAction::SpawnSelectPin(id.into())));
    let q = Rc::clone(actions);
    bm.on_spectate(move || push(&q, BattleUiAction::Spectate));
    let q = Rc::clone(actions);
    bm.on_spawn_clicked(move || push(&q, BattleUiAction::SpawnClicked));
    let q = Rc::clone(actions);
    bm.on_figure_pointer_down(move |x, y| push(&q, BattleUiAction::SpawnFigureDown(x, y)));
    let q = Rc::clone(actions);
    bm.on_figure_pointer_move(move |x, y| push(&q, BattleUiAction::SpawnFigureMove(x, y)));
    let q = Rc::clone(actions);
    bm.on_figure_pointer_up(move || push(&q, BattleUiAction::SpawnFigureUp));

    let q = Rc::clone(actions);
    bm.on_score_select_page(move |p| push(&q, BattleUiAction::ScoreSelectPage(p.into())));
    let q = Rc::clone(actions);
    bm.on_score_sort_clicked(move |k| push(&q, BattleUiAction::ScoreSortClicked(k.into())));
    let q = Rc::clone(actions);
    bm.on_score_row_clicked(move |slot, tid| push(&q, BattleUiAction::ScoreRowClicked(slot, tid)));
    let q = Rc::clone(actions);
    bm.on_score_row_double_clicked(move |slot, tid| {
        push(&q, BattleUiAction::ScoreRowDoubleClicked(slot, tid));
    });
    let q = Rc::clone(actions);
    bm.on_score_team_scrolled(move |tid, dir| {
        push(&q, BattleUiAction::ScoreTeamScrolled(tid, dir));
    });
    let q = Rc::clone(actions);
    bm.on_score_left_foot_clicked(move || push(&q, BattleUiAction::ScoreLeftFootClicked));
    let q = Rc::clone(actions);
    bm.on_score_mid_foot_clicked(move || push(&q, BattleUiAction::ScoreMidFootClicked));
    let q = Rc::clone(actions);
    bm.on_score_right_foot_clicked(move || push(&q, BattleUiAction::ScoreRightFootClicked));

    let q = Rc::clone(actions);
    bm.on_pause_row_hovered(move |idx| {
        push(&q, BattleUiAction::PauseRowHovered(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_pause_row_activated(move |idx| {
        push(&q, BattleUiAction::PauseRowActivated(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_pause_option_hovered(move |idx| {
        push(&q, BattleUiAction::PauseOptionHovered(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_pause_option_activated(move |idx| {
        push(&q, BattleUiAction::PauseOptionActivated(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_console_row(move |idx, activate| push(&q, BattleUiAction::ConsoleRow(idx as usize, activate)));
    let q = Rc::clone(actions);
    bm.on_pause_player_selected(move |idx| {
        push(&q, BattleUiAction::PausePlayerSelected(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_pause_friend_toggled(move |slot, name| {
        if let Ok(slot) = usize::try_from(slot) {
            push(&q, BattleUiAction::PauseFriendToggled(slot, name.into()));
        }
    });
    let q = Rc::clone(actions);
    bm.on_pause_back_hovered(move || push(&q, BattleUiAction::PauseBackHovered));
    let q = Rc::clone(actions);
    bm.on_pause_back_activated(move || push(&q, BattleUiAction::PauseBackActivated));
    let q = Rc::clone(actions);
    bm.on_pause_confirm_hovered(move |idx| {
        push(&q, BattleUiAction::PauseConfirmHovered(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_pause_confirm_accepted(move || push(&q, BattleUiAction::PauseConfirmAccepted));
    let q = Rc::clone(actions);
    bm.on_pause_confirm_cancelled(move || push(&q, BattleUiAction::PauseConfirmCancelled));
    let q = Rc::clone(actions);
    bm.on_pause_theme_changed(move |idx| {
        push(&q, BattleUiAction::PauseThemeChanged(idx.max(0) as usize));
    });
    let q = Rc::clone(actions);
    bm.on_bug_edited(move |text| push(&q, BattleUiAction::BugEdited(text.to_string())));
    let q = Rc::clone(actions);
    bm.on_bug_credit_changed(move |enabled| push(&q, BattleUiAction::BugCredit(enabled)));
    let q = Rc::clone(actions);
    bm.on_bug_nickname_edited(move |name| push(&q, BattleUiAction::BugNickname(name.to_string())));
    let q = Rc::clone(actions);
    bm.on_bug_focused(move |part| push(&q, BattleUiAction::BugFocused(part.max(0) as usize)));
    let q = Rc::clone(actions);
    bm.on_bug_send(move || push(&q, BattleUiAction::BugSend));
    let q = Rc::clone(actions);
    bm.on_bug_cancel(move || push(&q, BattleUiAction::BugCancel));
    let mm = root.global::<ManageModel>();
    let q = Rc::clone(actions);
    mm.on_focused(move |part| push(&q, BattleUiAction::ManageFocused(part.max(0) as usize)));
    let q = Rc::clone(actions);
    mm.on_chosen(move |part, row| push(&q, BattleUiAction::ManageChosen(part.max(0) as usize, row.max(0) as usize)));
    let q = Rc::clone(actions);
    mm.on_pressed(move |part| push(&q, BattleUiAction::ManagePressed(part.max(0) as usize)));
}

pub(super) fn battle_overlay_visible(root: &GameUi) -> bool {
    let bm = root.global::<BattleModel>();
    root.global::<super::slint_ui::VoteModel>().get_active() || bm.get_pause_open()
        // The pause menu just closed is still drawn while it leaves (motion.slint).
        || root.global::<super::slint_ui::Motion>().get_leaving_drawing() == "pause"
        || bm.get_chat_open()
        || bm.get_chat_ink_width() > 0.
        || bm.get_chat_lines().row_count() > 0
        || bm.get_spectate_available() || !bm.get_spectator_mode().is_empty()
        || bm.get_waiting_prompt_visible()
        || !bm.get_battle_notice().is_empty()
        || !bm.get_next_scenario().is_empty()
        || (bm.get_spawn_visible() && bm.get_page_spawn_look())
        || bm.get_spawn_waiting()
        || root.global::<super::slint_ui::TouchModel>().get_visible()
        || (bm.get_scoreboard_visible() && bm.get_page_score_look())
}

pub(super) fn battle_modal_open(root: &GameUi) -> bool {
    let bm = root.global::<BattleModel>();
    let options = root.global::<super::slint_ui::OptionsModel>();
    let motion = root.global::<super::slint_ui::Motion>();
    bm.get_pause_open()
        && (bm.get_pause_subscreen() == "confirm"
            || motion.get_popup_closing()
            || (options.get_battle_open() && options.get_modal_open()))
}

pub(super) fn spawn_battle_status(battle: &BattleController) -> SpawnBattleStatus {
    battle.scene.online.as_ref().map_or_else(
        SpawnBattleStatus::default,
        |r| SpawnBattleStatus {
            countdown: r.hud.end_countdown(battle.authority.receiver(), battle.spawn_ctrl.model.team),
            start: [r.hud.teams[1][1], r.hud.teams[2][1]],
            bleeding: [r.hud.teams[1][3] > 0., r.hud.teams[2][3] > 0.],
        },
    )
}

pub(super) fn sync_spectator_mode(bm: &BattleModel<'_>, camera: Option<&crate::spectator::Spectator>) {
    // Slint selects the movement help by mode before translating the mode label.
    let mode = camera.map_or("", |s| s.label());
    if bm.get_spectator_mode().as_str() != mode { bm.set_spectator_mode(mode.into()); }
}

pub(super) fn sync_battle(root: &GameUi, lists: &BattleLists, battle: &mut BattleController) {
    let (look_idx, look_str) = match battle.pause_page.theme.as_str() {
        "bf1" => (0, "bf1"),
        "bf2" => (1, "bf2"),
        _ => (2, "eternal"),
    };
    root.global::<Theme>().set_menu_theme(look_str.into());
    root.global::<Theme>().set_scale_factor(battle.page_battle.scale as f32);

    let bm = root.global::<BattleModel>();
    // Browsing the pause menu's picker moves a cursor, not the saved look.
    if !bm.get_theme_picker_open() {
        bm.set_theme_index(look_idx);
    }
    let page_spawn = battle.page_battle.spawn;
    let page_score = battle.page_battle.scoreboard;
    let pause_open = battle.pause_menu.is_open;
    // The page goes while its player waits for a server battle's spawn wave with it put away (only the count
    // shows), after fading for `WAIT_FADE`.
    let spawn_visible = page_spawn && battle.spawn_page_shown() && !pause_open;
    let scoreboard_visible = page_score && battle.scoreboard_ctrl.model.is_open() && !pause_open;
    let waiting_prompt_visible = !pause_open
        && battle
            .pause_menu
            .waiting_time
            .is_some_and(|t| t >= bfe_battle_ui::pause::PROMPT_DELAY);
    let waiting_prompt_opacity = (0.5 + 0.5 * battle.pause_menu.pulse()) as f32;

    bm.set_page_spawn_look(page_spawn);
    bm.set_page_score_look(page_score);
    bm.set_spawn_visible(spawn_visible);
    bm.set_spectate_available(battle.can_spectate() && battle.spawn_page_shown());
    // Chosen and waiting for his team's spawn wave: the count (still in Classic, moving in Enhanced; the THEME
    // skins it), a plain line above it and the game's own line under it; alone over the battle while the page
    // is put away, with the key that brings the page back. Hidden while a scoreboard is up over the wait.
    let board_open = battle.any_board_open();
    let waiting = battle.spawn_waiting_hidden() && !board_open;
    if battle.spawn_ctrl.is_open() && page_spawn && !pause_open && !board_open {
        let port = &battle.spawn_port;
        // Choosing again with no pick held: the wave he can still make, still and plainly labelled, never a
        // count that ends in a spawn he will not get.
        let (due, choosing) = super::battle::shown_count(battle.spawn_browsing(), port.mission.deploy_due, port.mission.deploy_next);
        let style = if choosing { None } else { port.mission.count_style };
        let frame = port.mission.count.frame_now(due, style);
        // A wave gone by without him: the count says why under it (see `spawn_answer`).
        let ready_note = battle.spawn_note().unwrap_or(port.mission.ready_note.as_str());
        let (caption, note) = if choosing { (CHOOSING_CAPTION, CHOOSING_NOTE) } else { (READY_CAPTION, ready_note) };
        sync_spawn_count(&bm, &frame, style, caption, note);
    } else {
        sync_spawn_count(&bm, &super::spawn_count::Frame { count: None, ring: 0. }, None, READY_CAPTION, "");
    }
    if bm.get_spawn_waiting() != waiting {
        bm.set_spawn_waiting(waiting);
    }
    let fade = battle.spawn_page_opacity() as f32;
    if bm.get_spawn_page_opacity() != fade {
        bm.set_spawn_page_opacity(fade);
    }
    sync_spectator_mode(&bm, battle.scene.spectator.as_ref().filter(|_| !pause_open && !scoreboard_visible));
    let free_camera = battle.free_camera_active();
    if bm.get_free_camera_active() != free_camera { bm.set_free_camera_active(free_camera); }
    let status = battle.playback.as_mut().map(|p| p.label(match &battle.authority { super::battle::BattleAuthority::InstantAction { world,.. }=>world.latest_tick() as u32, _=>0 })).unwrap_or_default();
    if bm.get_replay_status().as_str() != status { bm.set_replay_status(status.into()); }
    bm.set_scoreboard_visible(scoreboard_visible);
    // Classic draws its own board, but both its peek and end screens use Slint chat.
    bm.set_classic_score_visible(!page_score && board_open && !pause_open);
    let swbf2 = battle.authority.family() == bfe_family::GameFamily::Swbf2;
    root.global::<super::slint_ui::Stats2Model>().set_active(swbf2);
    bm.set_pause_open(pause_open);
    bm.set_waiting_prompt_visible(waiting_prompt_visible);
    bm.set_waiting_prompt_opacity(waiting_prompt_opacity);
    // The server's waiting line while the battle waits for more players.
    let notice = match &battle.authority {
        super::battle::BattleAuthority::Online { client, .. } => client.receiver.waiting_for_players.as_deref(),
        _ => None,
    };
    let notice = notice.unwrap_or("");
    let language = bfe_render::hud_model2::language::active().index();
    let mut cached = lists.notice.borrow_mut();
    if cached.0 != language || cached.1 != notice {
        cached.0 = language;
        notice.clone_into(&mut cached.1);
        let line = notice.strip_prefix("Battle starts in ").and_then(|s| s.split_once(' '))
            .and_then(|(seconds, _)| seconds.parse::<usize>().ok())
            .map(|n| bfe_render::counted!("Battle starts in {n} seconds ...", "Battle starts in {n} second ...", n))
            .unwrap_or_else(|| caption(notice).to_owned());
        bm.set_battle_notice(line.into());
    }
    let scenario = match &battle.authority {
        super::battle::BattleAuthority::Online { client, .. } if battle.scoreboard_ctrl.model.state == BoardState::End => {
            client.receiver.next_match.as_ref().and_then(|next| next.scenario.as_ref())
        }
        _ => None,
    };
    let (title, label, detail) = scenario.map_or(("", "", ""), |s| (s.title.as_str(), s.label.as_str(), s.detail.as_str()));
    if bm.get_next_scenario().as_str() != title { bm.set_next_scenario(title.into()); }
    if bm.get_next_scenario_label().as_str() != label { bm.set_next_scenario_label(label.into()); }
    if bm.get_next_scenario_detail().as_str() != detail { bm.set_next_scenario_detail(detail.into()); }
    if !pause_open && bm.get_theme_picker_open() {
        bm.set_theme_picker_open(false);
    }

    if spawn_visible {
        sync_spawn_model(&bm, lists, battle);
    }
    // Chat wraps to the current page's width, including the first frame after a death or resize.
    sync_chat_model(root, lists, battle);
    if scoreboard_visible {
        if swbf2 {
            super::slint_battle_stats::sync(root, &lists.stats2, &lists.detail_lines, battle);
        } else {
            sync_scoreboard_model(&bm, lists, battle);
        }
    }
    if pause_open {
        sync_manage_model(root, &lists.manage, battle);
        sync_pause_model(&bm, lists, battle);
    }
}

fn sync_chat_model(root: &GameUi, lists: &BattleLists, battle: &mut BattleController) {
    use bfe_battle_ui::ChatChannel;
    let bm = root.global::<BattleModel>();
    let color = |channel| match channel {
        ChatChannel::Global => slint::Color::from_rgb_u8(255, 255, 64),
        ChatChannel::Team => slint::Color::from_rgb_u8(80, 255, 112),
        ChatChannel::Server => slint::Color::from_rgb_u8(96, 184, 255),
    };
    // Over a 2005 board the box keeps to the strip above its page tabs, left of the title, so it
    // covers none of the board; the end display's fade darkens it with everything else.
    let board = battle.authority.family() == bfe_family::GameFamily::Swbf2
        && battle.page_battle.scoreboard
        && battle.scoreboard_ctrl.model.is_open()
        && !battle.pause_menu.is_open;
    let band = board.then(|| super::slint_battle_stats::chat_band(battle).map(|n| n as f32));
    bm.set_chat_in_band(band.is_some());
    if let Some([x, y, width, height]) = band {
        bm.set_chat_band_x(x);
        bm.set_chat_band_y(y);
        bm.set_chat_band_width(width);
        bm.set_chat_band_height(height);
    }
    bm.set_chat_opacity(1. - battle.hud_end_darkness.clamp(0., 1.));
    let shown = !battle.hud_lists_chat;
    let open = shown && battle.chat.is_open();
    let deploy = bm.get_spawn_chat();
    let pixel = battle.page_size[0] as f32 / battle.size[0].max(1) as f32;
    let ink = if shown && (open || !battle.chat.log.messages.is_empty()) {
        let width = if deploy { Some(bm.get_spawn_chat_width()) } else { band.map(|rect| rect[2]) };
        // The HUD draft spans the whole window. In the preview column use the scrolling field.
        battle.menu_chat(width.map(|w| f64::from(w / pixel)), !deploy)
    } else {
        None
    };
    let fallback = shown && ink.is_none();
    if let Some(image) = ink {
        bm.set_chat_ink_width(image.size().width as f32 * pixel);
        bm.set_chat_ink_height(image.size().height as f32 * pixel);
        bm.set_chat_ink(image);
    } else if bm.get_chat_ink_width() > 0. {
        bm.set_chat_ink_width(0.);
        bm.set_chat_ink_height(0.);
        bm.set_chat_ink(slint::Image::default());
    }
    let field = fallback || deploy;
    if field && open && (!lists.chat_caret.running() || bm.get_chat_draft().as_str() != battle.chat.draft) {
        bm.set_chat_caret_visible(true);
        let weak = root.as_weak();
        lists.chat_caret.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(500), move || {
            if let Some(root) = weak.upgrade() {
                let bm = root.global::<BattleModel>();
                bm.set_chat_caret_visible(!bm.get_chat_caret_visible());
            }
        });
    } else if !open || !field {
        lists.chat_caret.stop();
    }
    bm.set_chat_open(open);
    bm.set_chat_draft(battle.chat.draft.as_str().into());
    let channel = battle.chat.active_channel.unwrap_or(ChatChannel::Global);
    let prompt = (bfe_render::hud_model2::language::active().index(), channel);
    if lists.prompt.get() != Some(prompt) {
        lists.prompt.set(Some(prompt));
        bm.set_chat_prompt(format!("{} ", caption(channel.prompt().trim_end())).into());
    }
    bm.set_chat_color(color(channel));
    sync_rows(&lists.chat_lines, &battle.chat.log.messages.iter()
        .filter(|message| fallback && (open || battle.chat.log.is_recent(message, battle.elapsed_s * 1000.0)))
        .map(|message| BattleChatLine {
            prefix: message.formatted_prefix().into(),
            text: message.text.as_str().into(),
            color: color(message.channel),
        }).collect::<Vec<_>>());
}

/// The line above the count while a pick waits for its wave (ours: the 2005 language table has none).
const READY_CAPTION: &str = "Spawning in";
/// The lines while the player has taken his pick back to choose again: the wave he can still make.
const CHOOSING_CAPTION: &str = "Next wave in";
const CHOOSING_NOTE: &str = "Choosing a unit or spawn point";

/// The spawn wave count's properties (`SpawnWaveCount` in the spawn page): the number, the share of the wave
/// left, the lines above and under it, and the Enhanced style's times (no motion in Classic).
fn sync_spawn_count(bm: &BattleModel<'_>, frame: &super::spawn_count::Frame, style: Option<super::spawn_count::Style>, caption: &str, note: &str) {
    let (caption, note) = (super::text_language::caption(caption), super::text_language::caption(note));
    let text = frame.count.map(|n| n.to_string()).unwrap_or_default();
    if bm.get_deploy_due_text().as_str() != text {
        bm.set_deploy_due_text(text.into());
    }
    if bm.get_deploy_due_caption().as_str() != caption {
        bm.set_deploy_due_caption(caption.into());
    }
    let note = if frame.count.is_some() { note } else { "" };
    if bm.get_deploy_due_note().as_str() != note {
        bm.set_deploy_due_note(note.into());
    }
    if bm.get_deploy_due_ring() != frame.ring {
        bm.set_deploy_due_ring(frame.ring);
    }
    let motion = style.map_or(CountMotionModel::default(), |s| CountMotionModel {
        on: true,
        pulse_ms: s.pulse_ms,
        pop: s.pop,
        overshoot: s.overshoot,
        burst_ms: s.burst_ms,
    });
    if bm.get_deploy_due_motion() != motion {
        bm.set_deploy_due_motion(motion);
    }
}

fn sync_spawn_model(bm: &BattleModel<'_>, lists: &BattleLists, battle: &BattleController) {
    let status = spawn_battle_status(battle);
    let layout = battle.page_battle.layout;
    let w = layout.width;
    let _h = layout.height;
    let model = &battle.spawn_ctrl.model;
    let port = &battle.spawn_port;
    let can_switch = model.can_switch_teams(port);

    let build_team = |side: usize| -> BattleTeamModel {
        let team_id = (side + 1) as u8;
        let own = team_id == model.team;
        let interactive = !own && can_switch;
        let bleeding = status.bleeding[side];
        let count = port.teams[side].reinforcements.max(0);
        let start = status.start[side].max(count.max(1) as f64);
        let fill_ratio = (count as f64 / start).clamp(0., 1.) as f32;
        // A 2005 mission that counts points: the plate shows the team's points and
        // its bar fills toward the limit.
        let fill_ratio = match port.mission.points[side] {
            Some(limit) if limit > 0 => (count as f64 / f64::from(limit)).clamp(0., 1.) as f32,
            _ => fill_ratio,
        };
        let tickets = count.to_string();
        let (badge_mode, badge_text) = if own {
            ("own", caption("YOUR TEAM"))
        } else if can_switch {
            ("switch", caption("SWITCH TEAM"))
        } else {
            ("auto", caption("TEAMS: AUTO ASSIGN"))
        };
        let plate = layout.teams[side];
        let emblem = layout.metrics.emblem();
        let gap = 0.7 * layout.metrics.vw;
        let logo_x = if side == 0 {
            plate[0] - gap - emblem * 0.5
        } else {
            plate[2] + gap + emblem * 0.5
        };
        let logo_y = (plate[1] + plate[3]) * 0.5;
        BattleTeamModel {
            id: team_id as i32,
            name: uppercase(caption(&port.teams[side].name)).into(),
            tickets: tickets.into(),
            fill_ratio,
            own,
            interactive,
            bleeding,
            badge_mode: badge_mode.into(),
            badge_text: badge_text.into(),
            plate_x: plate[0] as f32,
            plate_y: plate[1] as f32,
            plate_w: (plate[2] - plate[0]) as f32,
            plate_h: (plate[3] - plate[1]) as f32,
            logo_x: logo_x as f32,
            logo_y: logo_y as f32,
            logo_size: emblem as f32,
        }
    };

    // The screen's entrance and change animations (entering/turning/changed), in seconds since each;
    // held at 2 once over, so the cached layer is not redrawn for them.
    let pb = &battle.page_battle;
    let since = |age: f64| if age < pb.age { age.min(2.) } else { 2. } as f32;
    bm.set_entry(pb.age.min(2.) as f32);
    bm.set_turn(since(pb.team_age));
    bm.set_class_change(since(pb.class_age));
    bm.set_post_change(since(pb.post_age));
    bm.set_team_one(build_team(0));
    bm.set_team_two(build_team(1));
    bm.set_can_switch_teams(can_switch);
    bm.set_swap_size(layout.metrics.swap() as f32);
    bm.set_swap_x((w * 0.5) as f32);
    bm.set_swap_y(((layout.teams[0][1] + layout.teams[0][3]) * 0.5) as f32);
    bm.set_switch_hint_y(layout.keys_y as f32);

    let pulse_alpha = if ((battle.page_battle.age * 2.0) as u64).is_multiple_of(2) {
        1.0
    } else {
        0.35
    };
    bm.set_pulse_alpha(pulse_alpha);

    if let Some((seconds, losing)) = status.countdown {
        let clock = if seconds >= 60 {
            format!("{}:{:02}", seconds / 60, seconds % 60)
        } else {
            seconds.to_string()
        };
        let label = caption(if losing { "DEFEAT IN" } else { "VICTORY IN" });
        bm.set_countdown_visible(true);
        bm.set_countdown_text(format!("{label} {clock}").into());
        bm.set_countdown_winning(!losing);
        bm.set_countdown_y(layout.countdown_y as f32);
    } else {
        bm.set_countdown_visible(false);
        bm.set_countdown_text(SharedString::default());
    }
    // The hero offered to the player: the game's question and its whole seconds left.
    let (offer, seconds) = match &port.mission.hero_offer {
        Some((line, left)) => (line.as_str(), (left.max(0.).ceil() as u32).to_string()),
        None => ("", String::new()),
    };
    if bm.get_hero_offer_text().as_str() != offer {
        bm.set_hero_offer_text(offer.into());
    }
    if bm.get_hero_offer_seconds().as_str() != seconds {
        bm.set_hero_offer_seconds(seconds.into());
    }
    bm.set_roster_x(layout.roster[0] as f32);
    bm.set_roster_y(layout.label[1] as f32);
    bm.set_roster_w((layout.roster[2] - layout.roster[0]) as f32);

    let roster = model.roster(port);
    let classes: Vec<BattleClassModel> = roster
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let picked = i == model.class_index;
            let closed = !port.class_inspectable(model.team, i);
            let r = layout.class_rect(i, picked);
            let mut w_slots: [SharedString; 6] = Default::default();
            for (wi, w_name) in entry.weapons.iter().take(6).enumerate() {
                w_slots[wi] = uppercase(caption(w_name)).into();
            }
            let icons = battle.deployment_icons(&entry.class_name);
            let icon = |slot: usize| icons.get(slot).cloned().unwrap_or_default();
            BattleClassModel {
                mission_weapons: battle.authority.family() == bfe_family::GameFamily::Swbf2,
                i0: icon(0), i1: icon(1), i2: icon(2), i3: icon(3), i4: icon(4), i5: icon(5),
                index: i as i32,
                name: uppercase(caption(&entry.display_name)).into(),
                picked,
                w0: w_slots[0].clone(),
                w1: w_slots[1].clone(),
                w2: w_slots[2].clone(),
                w3: w_slots[3].clone(),
                w4: w_slots[4].clone(),
                w5: w_slots[5].clone(),
                compact: layout.compact && !picked,
                closed,
                note: if closed { port.mission.closed_note.as_str().into() } else { SharedString::default() },
                rect_x: r[0] as f32,
                rect_y: r[1] as f32,
                rect_w: (r[2] - r[0]) as f32,
                rect_h: (r[3] - r[1]) as f32,
            }
        })
        .collect();
    sync_rows(&lists.classes, &classes);

    bm.set_figure_x(layout.figure[0] as f32);
    bm.set_figure_y(layout.figure[1] as f32);
    bm.set_figure_w((layout.figure[2] - layout.figure[0]) as f32);
    bm.set_figure_h((layout.figure[3] - layout.figure[1]) as f32);
    bm.set_figure_dragging(battle.page_battle.dragging());
    bm.set_figure_turned(battle.page_battle.turned());
    // The caption runs the width of the stage column (the grid's middle track), not just the figure's.
    bm.set_title_y(layout.caption[1] as f32);
    bm.set_title_x(layout.caption[0] as f32);
    bm.set_title_w((layout.caption[2] - layout.caption[0]) as f32);

    let selected_title = roster
        .get(model.class_index)
        .map(|e| uppercase(caption(&e.display_name)))
        .unwrap_or_default();
    bm.set_selected_class_title(selected_title.into());

    let posts = port.posts(model.team);
    bm.set_posts_unnamed(port.mission.unnamed_posts);
    if let Some(post) = posts
        .iter()
        .find(|p| model.post.as_deref() == Some(p.name.as_str()))
    {
        let post_label = post_caption(post);
        let vehicles = if post.vehicles.is_empty() {
            caption("NONE").to_owned()
        } else {
            uppercase(&post.vehicles.iter().map(|s| caption(s)).collect::<Vec<_>>().join(", "))
        };
        bm.set_selected_post_name(post_label.into());
        bm.set_selected_vehicles(vehicles.into());
    } else {
        bm.set_selected_post_name(SharedString::default());
        bm.set_selected_vehicles(caption("NONE").into());
    }

    // A 2005 mission may place the player without a post, close the picked
    // class, or still hold the deployment. The 2005 game shows no seconds for
    // that wait, so SPAWN only stays unlit until it ends.
    let waiting = port.deploy_wait().is_some_and(|seconds| seconds > 0.);
    let can_spawn = (model.post.is_some() || !port.post_required())
        && !roster.is_empty()
        && port.class_open(model.team, model.class_index)
        && !waiting;
    bm.set_spawn_x(layout.spawn[0] as f32);
    bm.set_spawn_y(layout.spawn[1] as f32);
    bm.set_spawn_w((layout.spawn[2] - layout.spawn[0]) as f32);
    bm.set_spawn_h((layout.spawn[3] - layout.spawn[1]) as f32);
    bm.set_spawn_label(caption("SPAWN").into());
    bm.set_can_spawn(can_spawn);
    // A refused change of unit, else a SPAWN the battle has not answered, else the class's own limit.
    let class_note = battle
        .change_refused()
        .or(battle.spawn_note())
        .map(str::to_uppercase)
        .unwrap_or_else(|| port.mission.specialist_note(model.team, model.class_index));
    bm.set_class_limit_text(class_note.into());

    bm.set_objectives_x(layout.objectives[0] as f32);
    bm.set_objectives_y(layout.objectives[1] as f32);
    bm.set_objectives_w((layout.objectives[2] - layout.objectives[0]) as f32);
    bm.set_objectives_h((layout.objectives[3] - layout.objectives[1]) as f32);
    let obj_lines: Vec<SharedString> = port
        .team_facts(model.team)
        .map(|f| {
            f.objectives
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| SharedString::from(uppercase(caption(s)).as_str()))
                .collect()
        })
        .unwrap_or_default();
    sync_rows(&lists.objectives, &obj_lines);

    bm.set_map_x(layout.map[0] as f32);
    bm.set_map_y(layout.map[1] as f32);
    bm.set_map_w((layout.map[2] - layout.map[0]) as f32);
    bm.set_map_h((layout.map[3] - layout.map[1]) as f32);
    bm.set_friendly_blue(battle.authority.family() == bfe_family::GameFamily::Swbf2);

    // The labels keep the places the page chose for this view of the map and
    // ride the disc (page_battle/labels.rs).
    let metrics = battle.page_battle.map_metrics;
    let up = battle.page_battle.labels_up();
    let pins: Vec<BattlePinModel> = posts
        .iter()
        .enumerate()
        .map(|(index, p)| {
            let pt = battle
                .page_battle
                .pin_point(p, battle.spawn_ctrl.view.map_proj);
            let relation = if p.owner == 0 {
                0
            } else if p.owner == model.team {
                1
            } else {
                2
            };
            let label = battle.page_battle.label(index);
            let visible = label.is_some() && up > 0.;
            let label = label.unwrap_or_default();
            let [x0, y0, x1, y1] = label.rect;
            let line = label.leader.unwrap_or_default();
            BattlePinModel {
                id: p.name.as_str().into(),
                label: label.lines[0].as_str().into(),
                label2: label.lines[1].as_str().into(),
                x: pt[0] as f32,
                y: pt[1] as f32,
                hit_size: metrics.hit_diameter_logical as f32,
                label_x: x0 as f32,
                label_y: y0 as f32,
                label_w: (x1 - x0) as f32,
                label_h: (y1 - y0) as f32,
                label_font: label.font as f32,
                label_scale: label.scale as f32,
                label_visible: visible,
                label_up: up as f32,
                emphasis: label.emphasis as f32,
                leader: label.leader.is_some(),
                leader_x0: line[0] as f32,
                leader_y0: line[1] as f32,
                leader_x1: line[2] as f32,
                leader_y1: line[3] as f32,
                eligible: p.eligible,
                selected: model.post.as_deref() == Some(p.name.as_str()),
                relation,
            }
        })
        .collect();
    sync_rows(&lists.pins, &pins);
}

fn sync_scoreboard_model(bm: &BattleModel<'_>, lists: &BattleLists, battle: &mut BattleController) {
    let h = battle.page_size[1].max(1) as f64;
    let shown = ((h * 0.90 - (h * 0.122 + 51. + h * 0.006 + h * 0.047 + (h * 0.038).clamp(28., 40.) + 6.))
        / ((h * 0.034).clamp(26., 38.) + 2.))
        .floor()
        .max(1.) as usize;
    battle.scoreboard_ctrl.model.shown = shown;
    battle.scoreboard_ctrl.model.clamp();

    let model = &battle.scoreboard_ctrl.model;
    let port = &battle.scoreboard_port;

    let page_str = match model.page {
        BoardPage::Table | BoardPage::Players => "table",
        BoardPage::Details => "details",
        BoardPage::Awards => "awards",
    };
    bm.set_score_page(page_str.into());
    bm.set_score_is_end(model.state == BoardState::End);
    let show_ping = port.network() && model.state == BoardState::Peek;
    bm.set_score_show_ping(show_ping);

    let sort_key = match model.mode {
        SortMode::Kills => "kills",
        SortMode::Deaths => "deaths",
        SortMode::Points => "cp",
        SortMode::Name => "name",
    };
    bm.set_score_sort_key(sort_key.into());
    bm.set_score_sort_asc((model.mode == SortMode::Deaths) != model.reverse);

    let own_team = model.team;
    let tone_for = |team_num: i32| -> i32 {
        let rel = port.relation(own_team, team_num);
        if rel > 0 {
            1
        } else if rel < 0 {
            2
        } else {
            0
        }
    };

    let build_team_rows = |side: usize| -> Vec<BattleScorePlayerModel> {
        let list = &model.lists[side - 1];
        list.iter()
            .enumerate()
            .skip(model.first)
            .take(shown)
            .map(|(idx, row)| {
                let (ping_text, ping_bars, ping_tone) = match row.ping {
                    Some(ms) if show_ping => {
                        let bars = if ms < 60 {
                            4
                        } else if ms < 100 {
                            3
                        } else if ms < 160 {
                            2
                        } else {
                            1
                        };
                        let tone = if ms < 100 {
                            1
                        } else if ms < 160 {
                            2
                        } else {
                            3
                        };
                        (ms.to_string(), bars, tone)
                    }
                    _ => (String::new(), 0, 0),
                };
                BattleScorePlayerModel {
                    slot: idx as i32,
                    team_id: side as i32,
                    rank: (idx + 1).to_string().into(),
                    name: row.name.to_uppercase().into(),
                    kills: row.kills.to_string().into(),
                    deaths: row.deaths.to_string().into(),
                    cp: row.points.to_string().into(),
                    ping_text: ping_text.into(),
                    ping_bars,
                    ping_tone,
                    local: row.local,
                    human: row.human && !row.local,
                    selected: model.side == side && model.selected == idx,
                }
            })
            .collect()
    };

    let t1 = model.titles[0].as_ref();
    let t2 = model.titles[1].as_ref();
    bm.set_score_team1_name(uppercase(caption(t1.map_or("REPUBLIC", |t| t.name.as_str()))).into());
    bm.set_score_team1_tickets(t1.map_or(0, |t| t.reinforcements.max(0)).to_string().into());
    bm.set_score_team1_tone(tone_for(1));
    sync_rows(&lists.team1_rows, &build_team_rows(1));
    bm.set_score_team1_scroll(model.first as i32);
    bm.set_score_team1_total(model.length() as i32);
    bm.set_score_team1_visible(shown as i32);

    bm.set_score_team2_name(uppercase(caption(t2.map_or("CIS", |t| t.name.as_str()))).into());
    bm.set_score_team2_tickets(t2.map_or(0, |t| t.reinforcements.max(0)).to_string().into());
    bm.set_score_team2_tone(tone_for(2));
    sync_rows(&lists.team2_rows, &build_team_rows(2));
    bm.set_score_team2_scroll(model.first as i32);
    bm.set_score_team2_total(model.length() as i32);
    bm.set_score_team2_visible(shown as i32);

    if model.page == BoardPage::Details {
        if let Some(subject) = &model.subject {
            let side_idx = if subject.side == 2 { 1 } else { 0 };
            let row = model.lists[side_idx]
                .iter()
                .find(|r| r.slot == subject.slot);
            let team_name = model.titles[side_idx]
                .as_ref()
                .map_or_else(String::new, |t| uppercase(caption(t.name.as_str())));
            bm.set_score_subject_name(subject.name.to_uppercase().into());
            bm.set_score_subject_team(team_name.into());
            bm.set_score_subject_tone(tone_for(subject.side as i32));
            bm.set_score_subject_kills(row.map_or(0, |r| r.kills).to_string().into());
            bm.set_score_subject_deaths(row.map_or(0, |r| r.deaths).to_string().into());
            bm.set_score_subject_cp(row.map_or(0, |r| r.points).to_string().into());

            let personal = port.personal(subject.slot);
            let detail_lines: Vec<BattleStatLineModel> = personal
                .into_iter()
                .map(|entry| {
                    let trimmed = entry.value.trim();
                    let empty = trimmed.is_empty();
                    BattleStatLineModel {
                        label: uppercase(caption(entry.label)).into(),
                        value: if empty {
                            "-".into()
                        } else {
                            uppercase(trimmed).into()
                        },
                        empty,
                        tag: SharedString::default(),
                        tag_tone: 0,
                    }
                })
                .collect();
            sync_rows(&lists.detail_lines, &detail_lines);
        }
    } else if model.page == BoardPage::Awards {
        let awards = port.awards();
        let award_lines: Vec<BattleStatLineModel> = awards
            .into_iter()
            .map(|award| {
                let trimmed = award.text.trim();
                let empty = trimmed.is_empty();
                let (tag, tag_tone) = match award.team {
                    Some(t) if !empty => {
                        let name = model.titles[usize::from(t == 2)]
                            .as_ref()
                            .map_or_else(String::new, |th| uppercase(caption(th.name.as_str())));
                        (SharedString::from(name), tone_for(t))
                    }
                    _ => (SharedString::default(), 0),
                };
                BattleStatLineModel {
                    label: uppercase(caption(award.label)).into(),
                    value: if empty {
                        "-".into()
                    } else {
                        trimmed.to_uppercase().into()
                    },
                    empty,
                    tag,
                    tag_tone,
                }
            })
            .collect();
        sync_rows(&lists.award_lines, &award_lines);
    }

    let is_end = model.state == BoardState::End;
    let is_table = model.page == BoardPage::Table;
    let done = is_end && is_table;
    bm.set_score_show_left_foot(!done || port.can_restart());
    let next = port.next().filter(|_| is_end);
    bm.set_score_left_foot_label(match next {
        Some(next) if done => next.label.as_str(),
        _ if done => "DONE",
        _ => "BACK",
    }.into());
    set_next_status(bm, next);
    bm.set_score_show_mid_foot(is_table);
    bm.set_score_show_right_foot(is_end && is_table);
}

/// The line of an online battle's results on who is ready for the next one, and when it comes.
pub(super) fn set_next_status(bm: &BattleModel<'_>, next: Option<&bfe_battle_ui::scoreboard::NextFoot>) {
    let text = next.map_or("", |next| next.text.as_str());
    if bm.get_score_next_status().as_str() != text { bm.set_score_next_status(text.into()); }
}

fn sync_pause_model(bm: &BattleModel<'_>, lists: &BattleLists, battle: &mut BattleController) {
    if let Some(PauseScreenState::FakeConsole(page)) = battle.pause_menu.top() {
        if bm.get_pause_subscreen() != "console" {
            bm.set_pause_subscreen("console".into());
        }
        bm.set_pause_back_focused(battle.pause_menu.back_focused);
        bm.set_console_focus(page.focused as i32);
        let [health, ammo, energy, cool, toggle] = page.selected;
        bm.set_console_health(health);
        bm.set_console_ammo(ammo);
        bm.set_console_energy(energy);
        bm.set_console_cool(cool);
        bm.set_console_toggle(toggle);
        bm.set_console_hud_hidden(battle.console.hud_hidden());
        return;
    }
    let Some(replicas) = &battle.scene.online else {
        return;
    };
    let surface = HudBatchSurface {
        height: battle.height,
        aspect: battle.aspect,
        batch: &mut battle.scene.bridge.hud_model.batch,
        fonts: &battle.scene.bridge.hud_model.fonts,
        assets: &battle.scene.bridge.hud_model.assets,
        textures: Some(&replicas.hud.names),
        strings: Some(&replicas.hud.strings),
    };
    let rows = battle.pause_menu.visible_rows(&surface);
    // Behind the YES / NO popup no row is lit.
    let asking = matches!(battle.pause_menu.top(), Some(PauseScreenState::Confirm { .. }));
    let main_rows: Vec<BattlePauseActionModel> = rows
        .iter()
        .enumerate()
        .map(|(i, (id, label))| BattlePauseActionModel {
            id: format!("{id:?}").into(),
            label: uppercase(caption(label)).into(),
            enabled: true,
            highlighted: !asking && i == battle.pause_menu.focused_row && !battle.pause_menu.back_focused,
        })
        .collect();
    sync_rows(&lists.pause_rows, &main_rows);
    bm.set_pause_back_focused(battle.pause_menu.back_focused);
    // The message box is given the kept text only when the client changed it (a new battle,
    // a message cut to the limit, a box emptied by a send): otherwise typing is the box's.
    if std::mem::take(&mut battle.bug.push_text) && bm.get_bug_text().as_str() != battle.bug.text {
        bm.set_bug_text(battle.bug.text.as_str().into());
    }
    if !matches!(battle.pause_menu.top(), Some(PauseScreenState::BugReport { .. }))
        && bm.get_pause_subscreen() == "bugreport"
    {
        // The global model outlives this sheet. Drop its copy of the choice and nickname.
        bm.set_bug_text_focused(false);
        bm.set_bug_credit(false);
        bm.set_bug_nickname(Default::default());
        bm.set_bug_credit_invalid(false);
    }

    match battle.pause_menu.top() {
        Some(PauseScreenState::BugReport { focus, credit, nickname }) => {
            bm.set_pause_subscreen("bugreport".into());
            let view = battle.bug.view();
            bm.set_bug_credit(*credit);
            let nickname = if *credit { nickname.as_str() } else { "" };
            if bm.get_bug_nickname().as_str() != nickname {
                bm.set_bug_nickname(nickname.into());
            }
            bm.set_bug_credit_invalid(*credit && super::bug_report::credit_name(nickname).is_none());
            if bm.get_bug_focus() != *focus as i32 {
                bm.set_bug_focus(*focus as i32);
            }
            if bm.get_bug_note().as_str() != view.note {
                bm.set_bug_note(view.note.as_str().into());
            }
            if bm.get_bug_detail().as_str() != view.detail {
                bm.set_bug_detail(view.detail.as_str().into());
            }
            bm.set_bug_note_tone(view.tone);
            bm.set_bug_busy(view.busy);
        }
        Some(PauseScreenState::Manage(_)) => bm.set_pause_subscreen("manage".into()),
        Some(PauseScreenState::Main) | None => {
            bm.set_pause_subscreen("main".into());
        }
        Some(PauseScreenState::FakeConsole(_)) => unreachable!(),
        Some(PauseScreenState::Options { focused_row }) => {
            bm.set_pause_subscreen("options".into());
            bm.set_pause_option_focused(*focused_row as i32);
        }
        Some(PauseScreenState::PlayerList { selected, .. }) => {
            bm.set_pause_subscreen("playerlist".into());
            bm.set_pause_selected_player(*selected as i32);
            let menu = &battle.pause_menu;
            let target = menu.friend_target();
            bm.set_pause_friend_slot(target.map_or(-1, |p| p.slot as i32));
            bm.set_pause_friend_name(target.map_or("", |p| p.name.as_str()).into());
            bm.set_pause_is_friend(target.is_some_and(|p| menu.is_friend(p.slot, &p.name)));
            let names: Vec<_> = menu
                .players
                .iter()
                .map(|p| {
                    let badge = if p.local {
                        caption("YOU")
                    } else if menu.is_friend(p.slot, &p.name) {
                        caption("FRIEND")
                    } else {
                        ""
                    };
                    (p.name.clone(), badge.to_owned())
                })
                .collect();
            if *lists.player_names.borrow() != names {
                let players: Vec<ListEntry> = names
                    .iter()
                    .map(|(name, badge)| ListEntry {
                        label_color: Default::default(),
                        badge: badge.as_str().into(),
                        cells: ModelRc::new(VecModel::from(vec![SharedString::from(name.as_str())])),
                        disabled: false,
                    })
                    .collect();
                lists.pause_players.set_vec(players);
                *lists.player_names.borrow_mut() = names;
            }
        }
        Some(PauseScreenState::Confirm {
            message,
            focused_button,
            ..
        }) => {
            bm.set_pause_subscreen("confirm".into());
            bm.set_pause_confirm_message(caption(message.as_str()).into());
            bm.set_pause_confirm_focused_button(*focused_button as i32);
        }
    }
}

#[derive(Default)]
struct ManageLists {
    facts: Rc<VecModel<ManageFact>>,
    rows: Rc<VecModel<BattlePauseActionModel>>,
    /// The page's lists: the maps and the battles of the one chosen, or the players.
    first: Rc<VecModel<ListEntry>>,
    second: Rc<VecModel<ListEntry>>,
    /// What the lists hold: a row made again would lose its hover and the list its place.
    shown: RefCell<[Vec<Vec<String>>; 2]>,
}

impl ManageLists {
    fn bind(&self, root: &GameUi) {
        let mm = root.global::<ManageModel>();
        mm.set_facts(ModelRc::from(self.facts.clone()));
        mm.set_rows(ModelRc::from(self.rows.clone()));
        mm.set_first(ModelRc::from(self.first.clone()));
        mm.set_second(ModelRc::from(self.second.clone()));
    }

    fn list(&self, which: usize, rows: Vec<Vec<String>>) {
        let shown = &mut self.shown.borrow_mut()[which];
        if *shown == rows {
            return;
        }
        let entries: Vec<ListEntry> = rows.iter().map(|cells| ListEntry {
            cells: ModelRc::new(VecModel::from(cells.iter().map(SharedString::from).collect::<Vec<_>>())),
            ..Default::default()
        }).collect();
        [&self.first, &self.second][which].set_vec(entries);
        *shown = rows;
    }
}

/// The MANAGE SERVER pages, and the buttons of the question over them.
fn sync_manage_model(root: &GameUi, lists: &ManageLists, battle: &BattleController) {
    use bfe_battle_ui::pause::manage::{ManagePage, ManageRow, MANAGE_ROWS};
    let mm = root.global::<ManageModel>();
    let menu = &battle.pause_menu;
    let page = menu.manage_page();
    let name = match page {
        None => "",
        Some(ManagePage::Overview { .. }) => "overview",
        Some(ManagePage::Maps { .. }) => "maps",
        Some(ManagePage::Players { .. }) => "players",
    };
    if mm.get_page().as_str() != name {
        mm.set_page(name.into());
    }
    let Some(page) = page else { return };
    let asking = matches!(menu.top(), Some(PauseScreenState::Confirm { .. }));
    mm.set_accept(battle.manage.accept.as_str().into());
    mm.set_cancel(battle.manage.cancel.as_str().into());
    let hint = super::host_manage::hint(battle);
    let (note, failed) = if hint.is_empty() { (battle.manage.note.as_str(), battle.manage.failed) } else { (caption(hint), false) };
    if mm.get_note().as_str() != note {
        mm.set_note(note.into());
    }
    mm.set_failed(failed);
    match page {
        ManagePage::Overview { row } => {
            let facts: Vec<_> = battle.manage.facts.iter()
                .map(|(label, value)| ManageFact { label: label.as_str().into(), value: value.as_str().into() }).collect();
            sync_rows(&lists.facts, &facts);
            let rows: Vec<_> = MANAGE_ROWS.iter().enumerate().map(|(i, id)| BattlePauseActionModel {
                id: format!("{id:?}").into(),
                label: caption(match id {
                    ManageRow::Skip => "SKIP TO NEXT MAP",
                    ManageRow::Restart => "RESTART BATTLE",
                    ManageRow::Previous => "PREVIOUS MAP",
                    ManageRow::ChangeMap => "CHANGE MAP",
                    ManageRow::Players => "PLAYERS",
                    ManageRow::ShutDown => "SHUT DOWN SERVER",
                }).into(),
                enabled: menu.manage.enabled(*id),
                highlighted: !asking && i == *row && !menu.back_focused,
            }).collect();
            sync_rows(&lists.rows, &rows);
        }
        ManagePage::Maps { map, battle, focus } => {
            lists.list(0, menu.manage.maps.iter().map(|map| vec![map.name.clone(), map.game.clone()]).collect());
            let battles = menu.manage.maps.get(*map).map(|map| map.battles.iter().map(|(words, _)| vec![words.clone()]).collect());
            lists.list(1, battles.unwrap_or_default());
            mm.set_first_selected(*map as i32);
            mm.set_second_selected(*battle as i32);
            mm.set_focus(if menu.back_focused { -1 } else { *focus as i32 });
            mm.set_can_act(menu.manage.enabled(ManageRow::ChangeMap) && menu.manage_battle().is_some());
        }
        ManagePage::Players { selected, kick } => {
            lists.list(0, menu.manage.people.iter().map(|person| {
                let tag = if person.own { caption("YOU").to_string() } else { person.tag.clone() };
                vec![person.name.clone(), person.team.clone(), person.score.clone(), person.ping.clone(), tag]
            }).collect());
            let at = selected.and_then(|chosen| menu.manage.people.iter().position(|person| person.connection == chosen));
            mm.set_first_selected(at.map_or(-1, |at| at as i32));
            mm.set_focus(if menu.back_focused { -1 } else { i32::from(*kick) });
            mm.set_can_act(menu.can_kick());
        }
    }
}

pub(super) fn drain_battle_actions(
    actions: &Rc<RefCell<Vec<BattleUiAction>>>,
    battle: &mut BattleController,
    settings: &mut AppSettingsStore,
) {
    let drained: Vec<BattleUiAction> = actions.borrow_mut().drain(..).collect();
    if drained.is_empty() {
        return;
    }
    for act in drained {
        if battle.spawn_waiting_hidden()
            && matches!(
                act,
                BattleUiAction::SpawnSelectTeam(_)
                    | BattleUiAction::SpawnToggleTeam
                    | BattleUiAction::SpawnSelectClass(_)
                    | BattleUiAction::SpawnSelectPin(_)
                    | BattleUiAction::Spectate
                    | BattleUiAction::SpawnClicked
                    | BattleUiAction::SpawnFigureDown(..)
                    | BattleUiAction::SpawnFigureMove(..)
                    | BattleUiAction::SpawnFigureUp
            )
        {
            continue;
        }
        match act {
            BattleUiAction::SpawnSelectTeam(team) => {
                if battle.spawn_ctrl.model.team != team
                    && battle.spawn_ctrl.model.can_switch_teams(&battle.spawn_port)
                {
                    battle.spawn_ctrl.model.switch_team(
                        &battle.spawn_port,
                        TeamSwitchSource::Mouse,
                        super::battle::unit_random(),
                    );
                    battle.spawn_ctrl.sync_model_events();
                }
            }
            BattleUiAction::SpawnToggleTeam => {
                if battle.spawn_ctrl.model.can_switch_teams(&battle.spawn_port) {
                    battle.spawn_ctrl.model.switch_team(
                        &battle.spawn_port,
                        TeamSwitchSource::Mouse,
                        super::battle::unit_random(),
                    );
                    battle.spawn_ctrl.sync_model_events();
                }
            }
            BattleUiAction::SpawnSelectClass(idx) => {
                if battle.spawn_ctrl.model.select_class(&battle.spawn_port, idx) {
                    battle.spawn_ctrl.sync_model_events();
                }
            }
            BattleUiAction::SpawnSelectPin(post_name) => {
                if battle
                    .spawn_ctrl
                    .model
                    .select_post(&battle.spawn_port, &post_name)
                {
                    battle.spawn_ctrl.sync_model_events();
                }
            }
            BattleUiAction::Spectate => battle.toggle_spectator(),
            BattleUiAction::SpawnClicked => battle.commit_spawn(),
            BattleUiAction::SpawnFigureDown(x, y) => {
                battle.page_battle.drag_start([x as f64, y as f64]);
            }
            BattleUiAction::SpawnFigureMove(x, y) => {
                battle.page_battle.drag_move([x as f64, y as f64]);
            }
            BattleUiAction::SpawnFigureUp => {
                battle.page_battle.drag_end();
            }
            BattleUiAction::ScoreSelectPage(page)
                if battle.authority.family() == bfe_family::GameFamily::Swbf2 =>
            {
                battle.select_stats_page(&page);
            }
            BattleUiAction::ScoreSelectPage(page) => {
                let target = match page.as_str() {
                    "table" => Some(ScoreboardAction::Back),
                    "details" => Some(ScoreboardAction::Details),
                    "awards" => Some(ScoreboardAction::Awards),
                    _ => None,
                };
                if let Some(target) = target {
                    let current = battle.scoreboard_ctrl.model.page;
                    let valid = match target {
                        ScoreboardAction::Back => current != BoardPage::Table,
                        ScoreboardAction::Details => current != BoardPage::Details,
                        ScoreboardAction::Awards => current != BoardPage::Awards,
                        _ => false,
                    };
                    if valid {
                        battle.scoreboard_ctrl.act(
                            target,
                            &mut battle.scoreboard_port,
                            battle.height,
                        );
                    }
                }
            }
            BattleUiAction::ScoreSortClicked(key) => {
                let mode = match key.as_str() {
                    "kills" => Some(SortMode::Kills),
                    "deaths" => Some(SortMode::Deaths),
                    "cp" | "points" => Some(SortMode::Points),
                    "name" => Some(SortMode::Name),
                    _ => None,
                };
                if let Some(mode) = mode {
                    if battle
                        .scoreboard_ctrl
                        .model
                        .sort_by(mode, &battle.scoreboard_port)
                    {
                        battle
                            .scoreboard_ctrl
                            .sounds
                            .push("shell_select_change");
                    }
                }
            }
            BattleUiAction::ScoreRowClicked(slot, tid) => {
                let side = if tid == 2 { 2 } else { 1 };
                let idx = slot.max(0) as usize;
                let model = &mut battle.scoreboard_ctrl.model;
                if model.page == BoardPage::Players {
                    model.select_player(idx as isize);
                } else if model.select(side, idx) {
                    battle
                        .scoreboard_ctrl
                        .sounds
                        .push("shell_select_change");
                }
            }
            BattleUiAction::ScoreRowDoubleClicked(slot, tid) => {
                let side = if tid == 2 { 2 } else { 1 };
                let idx = slot.max(0) as usize;
                let _ = battle.scoreboard_ctrl.model.select(side, idx);
                battle.scoreboard_ctrl.act(
                    ScoreboardAction::Details,
                    &mut battle.scoreboard_port,
                    battle.height,
                );
            }
            BattleUiAction::ScoreTeamScrolled(_tid, dir) => {
                if battle.scoreboard_ctrl.model.scroll(dir as isize) {
                    battle
                        .scoreboard_ctrl
                        .sounds
                        .push("shell_select_change");
                }
            }
            BattleUiAction::ScoreLeftFootClicked => {
                let done = battle.scoreboard_ctrl.model.state == BoardState::End
                    && battle.scoreboard_ctrl.model.page == BoardPage::Table;
                let act = if done {
                    ScoreboardAction::Done
                } else {
                    ScoreboardAction::Back
                };
                battle
                    .scoreboard_ctrl
                    .act(act, &mut battle.scoreboard_port, battle.height);
            }
            BattleUiAction::ScoreMidFootClicked => {
                let action = if battle.authority.family() == bfe_family::GameFamily::Swbf2 {
                    ScoreboardAction::Players
                } else {
                    ScoreboardAction::Details
                };
                battle.scoreboard_ctrl.act(
                    action,
                    &mut battle.scoreboard_port,
                    battle.height,
                );
            }
            BattleUiAction::ScoreRightFootClicked => {
                let action = if battle.authority.family() != bfe_family::GameFamily::Swbf2 {
                    ScoreboardAction::Awards
                } else if battle.scoreboard_ctrl.model.page == BoardPage::Players {
                    ScoreboardAction::TeamStats
                } else {
                    ScoreboardAction::Details
                };
                battle.scoreboard_ctrl.act(
                    action,
                    &mut battle.scoreboard_port,
                    battle.height,
                );
            }
            BattleUiAction::ConsoleRow(idx, activate) => battle.pause_menu.console_row(idx, activate),
            BattleUiAction::PauseRowHovered(idx) => {
                if !matches!(battle.pause_menu.top(), Some(PauseScreenState::Main)) { continue; }
                if battle.pause_menu.focused_row != idx || battle.pause_menu.back_focused {
                    battle.pause_menu.focused_row = idx;
                    battle.pause_menu.back_focused = false;
                    battle.pause_menu.sounds.push("shell_select_change");
                }
            }
            BattleUiAction::PauseRowActivated(idx) => {
                if !matches!(battle.pause_menu.top(), Some(PauseScreenState::Main)) { continue; }
                battle.pause_menu.focused_row = idx;
                battle.pause_menu.back_focused = false;
                if let Some(replicas) = &battle.scene.online {
                    let surface = HudBatchSurface {
                        height: battle.height,
                        aspect: battle.aspect,
                        batch: &mut battle.scene.bridge.hud_model.batch,
                        fonts: &battle.scene.bridge.hud_model.fonts,
                        assets: &battle.scene.bridge.hud_model.assets,
                        textures: Some(&replicas.hud.names),
                        strings: Some(&replicas.hud.strings),
                    };
                    battle.pause_menu.activate_main_row(
                        idx,
                        &surface,
                        &settings.player.pause_kv,
                    );
                }
            }
            BattleUiAction::PauseOptionHovered(idx) => {
                if let Some(PauseScreenState::Options { focused_row }) =
                    battle.pause_menu.stack.last_mut()
                {
                    if *focused_row != idx || battle.pause_menu.back_focused {
                        *focused_row = idx;
                        battle.pause_menu.back_focused = false;
                        battle.pause_menu.sounds.push("shell_select_change");
                    }
                }
            }
            BattleUiAction::PauseOptionActivated(idx) => {
                if let Some(PauseScreenState::Options { focused_row }) =
                    battle.pause_menu.stack.last_mut()
                {
                    *focused_row = idx;
                    battle.pause_menu.back_focused = false;
                    battle.pause_menu.sounds.push("shell_menu_enter");
                    // The client opens the chosen page over the paused battle.
                    battle.pause_menu.options_request = Some(idx);
                }
            }
            BattleUiAction::PausePlayerSelected(idx) => {
                if idx >= battle.pause_menu.players.len() { continue; }
                if let Some(PauseScreenState::PlayerList { selected, .. }) =
                    battle.pause_menu.stack.last_mut()
                {
                    if *selected != idx {
                        *selected = idx;
                        battle.pause_menu.sounds.push("shell_select_change");
                    }
                }
            }
            BattleUiAction::PauseFriendToggled(slot, name) => {
                battle.pause_menu.toggle_friend(slot, &name);
            }
            BattleUiAction::PauseBackHovered => {
                if !battle.pause_menu.back_focused {
                    battle.pause_menu.back_focused = true;
                    battle.pause_menu.sounds.push("shell_select_change");
                }
            }
            BattleUiAction::PauseBackActivated => {
                if battle.pause_menu.stack.len() > 1 {
                    battle.pause_menu.stack.pop();
                    battle.pause_menu.back_focused = false;
                    battle.pause_menu.sounds.push("shell_menu_exit");
                } else {
                    battle.pause_menu.sounds.push("shell_menu_exit");
                    battle.pause_menu.close(true);
                }
            }
            BattleUiAction::PauseConfirmHovered(idx) => {
                if let Some(PauseScreenState::Confirm { focused_button, .. }) =
                    battle.pause_menu.stack.last_mut()
                {
                    if *focused_button != idx {
                        *focused_button = idx;
                        battle.pause_menu.sounds.push("shell_select_change");
                    }
                }
            }
            BattleUiAction::PauseConfirmAccepted => {
                battle
                    .pause_menu
                    .answer_confirm(true, &settings.player.pause_kv);
            }
            BattleUiAction::PauseConfirmCancelled => {
                battle
                    .pause_menu
                    .answer_confirm(false, &settings.player.pause_kv);
            }
            BattleUiAction::PauseThemeChanged(idx) => {
                battle.pause_page.set_theme(idx);
                battle.pause_page.save(settings);
            }
            BattleUiAction::BugEdited(text) => {
                battle.bug.edited(&text);
            }
            BattleUiAction::BugCredit(enabled) => battle.pause_menu.set_bug_credit(enabled),
            BattleUiAction::BugNickname(name) => battle.pause_menu.edit_bug_nickname(name),
            BattleUiAction::BugFocused(part) => battle.pause_menu.focus_bug_report(part),
            BattleUiAction::BugSend => battle.pause_menu.press_bug_report(true),
            BattleUiAction::BugCancel => battle.pause_menu.press_bug_report(false),
            BattleUiAction::ManageFocused(part) => battle.pause_menu.focus_manage(part),
            BattleUiAction::ManageChosen(part, row) => battle.pause_menu.choose_manage(part, row),
            BattleUiAction::ManagePressed(part) => battle.pause_menu.press_manage(part),
        }
    }
}

pub(super) fn sync_spawn_hotspots(battle: &mut BattleController) {
    let layout = battle.page_battle.layout;
    let w = layout.width;
    let h = layout.height;
    let ih = battle.height;
    let model = &battle.spawn_ctrl.model;
    let port = &battle.spawn_port;

    let Some(regions) = &mut battle.spawn_ctrl.view.theme_hotspots else {
        return;
    };
    regions.clear();

    if model.can_switch_teams(port) {
        for (i, r) in layout.teams.iter().copied().enumerate() {
            if (i + 1) as u8 != model.team {
                let mut hit = r;
                let emblem = (h * 0.074).clamp(46., 80.) + w * 0.007;
                if i == 0 {
                    hit[0] -= emblem;
                } else {
                    hit[2] += emblem;
                }
                regions.push((layout.interface(hit, ih), SpawnHitTarget::Team));
            }
        }
        let size = (h * 0.046).clamp(32., 46.);
        let center = [w * 0.5, (layout.teams[0][1] + layout.teams[0][3]) * 0.5];
        let swap = [
            center[0] - size * 0.5,
            center[1] - size * 0.5,
            center[0] + size * 0.5,
            center[1] + size * 0.5,
        ];
        regions.push((layout.interface(swap, ih), SpawnHitTarget::Team));
    }

    let roster = model.roster(port);
    for i in 0..roster.len() {
        let picked = i == model.class_index;
        let r = layout.class_rect(i, picked);
        regions.push((layout.interface(r, ih), SpawnHitTarget::Class(i)));
    }

    regions.push((layout.interface(layout.spawn, ih), SpawnHitTarget::Spawn));
    battle.page_battle.post_regions(
        model,
        port,
        battle.spawn_ctrl.view.map_proj,
        ih,
        regions,
    );
}

pub(super) fn sync_scoreboard_hotspots(battle: &mut BattleController) {
    if battle.authority.family() == bfe_family::GameFamily::Swbf2 {
        super::slint_battle_stats::hotspots(battle);
        return;
    }
    let w = battle.page_size[0].max(1) as f64;
    let h = battle.page_size[1].max(1) as f64;
    let ih = battle.height;
    let shown = ((h * 0.90 - (h * 0.122 + 51. + h * 0.006 + h * 0.047 + (h * 0.038).clamp(28., 40.) + 6.))
        / ((h * 0.034).clamp(26., 38.) + 2.))
        .floor()
        .max(1.) as usize;
    battle.scoreboard_ctrl.model.shown = shown;

    let Some(regions) = &mut battle.scoreboard_ctrl.view.theme_hotspots else {
        return;
    };
    regions.clear();

    let to_if = |r: [f64; 4]| -> [f64; 4] {
        [
            r[0] * 1024. / w,
            r[1] * ih / h,
            r[2] * 1024. / w,
            r[3] * ih / h,
        ]
    };

    let edge = w * 0.03;
    let tab_y = h * 0.122;
    let model = &battle.scoreboard_ctrl.model;

    let mut tx = edge;
    for (page, label) in [
        (BoardPage::Table, "TABLE"),
        (BoardPage::Details, "DETAILS"),
        (BoardPage::Awards, "AWARDS"),
    ] {
        if page == BoardPage::Awards && model.state != BoardState::End {
            continue;
        }
        let tw = label.len() as f64 * 10. + 54.;
        let r = [tx, tab_y, tx + tw, tab_y + 42.];
        tx += tw + 8.;
        if page != model.page {
            regions.push((
                to_if(r),
                match page {
                    BoardPage::Players => continue,
                    BoardPage::Table => ScoreboardHitTarget::Back,
                    BoardPage::Details => ScoreboardHitTarget::Details,
                    BoardPage::Awards => ScoreboardHitTarget::Awards,
                },
            ));
        }
    }

    if model.page == BoardPage::Table {
        let gap = w * 0.016;
        let pw = (w - 2. * edge - gap) * 0.5;
        let body_y = tab_y + 51. + h * 0.006;
        let panel_y = body_y + h * 0.047;
        let col_h = (h * 0.038).clamp(28., 40.);
        let row_h = (h * 0.034).clamp(26., 38.);
        let pitch = row_h + 2.;
        let list_top = panel_y + col_h + 2.;
        let show_ping = battle.scoreboard_port.network() && model.state == BoardState::Peek;
        let num_w = pw * if show_ping { 0.115 } else { 0.14 };
        let cp_w = pw * if show_ping { 0.15 } else { 0.17 };
        let ping_w = if show_ping { pw * 0.15 } else { 0. };
        let name_w = pw - ping_w - num_w * 2. - cp_w - 22.;
        let kills_x = 12. + name_w + ping_w;
        let deaths_x = kills_x + num_w;
        let cp_x = deaths_x + num_w;

        for side in [1usize, 2usize] {
            let x = if side == 1 { edge } else { edge + pw + gap };
            for (mode, cx, cw) in [
                (SortMode::Kills, x + kills_x, num_w),
                (SortMode::Deaths, x + deaths_x, num_w),
                (SortMode::Points, x + cp_x, cp_w),
            ] {
                regions.push((
                    to_if([cx, panel_y, cx + cw, panel_y + col_h]),
                    ScoreboardHitTarget::Sort { mode, side },
                ));
            }
            for (i, _) in model.lists[side - 1]
                .iter()
                .enumerate()
                .skip(model.first)
                .take(shown)
            {
                let y = list_top + (i - model.first) as f64 * pitch;
                let r = [x + 4., y, x + pw - 4., y + row_h];
                regions.push((to_if(r), ScoreboardHitTarget::Row { side, index: i }));
            }
        }
    }

    let bh = (h * 0.05).clamp(34., 48.);
    let bottom = h * 0.97;
    let done = model.state == BoardState::End && model.page == BoardPage::Table;
    regions.push((
        to_if([edge, bottom - bh, edge + 140., bottom]),
        if done {
            ScoreboardHitTarget::Done
        } else {
            ScoreboardHitTarget::Back
        },
    ));
    if model.page == BoardPage::Table {
        regions.push((
            to_if([w * 0.5 - 70., bottom - bh, w * 0.5 + 70., bottom]),
            ScoreboardHitTarget::Details,
        ));
        if model.state == BoardState::End {
            regions.push((
                to_if([w - edge - 140., bottom - bh, w - edge, bottom]),
                ScoreboardHitTarget::Awards,
            ));
        }
    }
}

pub(super) fn sync_pause_hotspots(battle: &mut BattleController) {
    // This sheet clears the previous hit list on entry. Its Slint controls
    // own every click, including Back.
    if matches!(battle.pause_menu.top(), Some(PauseScreenState::FakeConsole(_))) { return; }
    let w = battle.page_size[0].max(1) as f64;
    let h = battle.page_size[1].max(1) as f64;
    let ih = battle.height;
    let hotspot = |r: [f64; 4], target: PauseHitTarget| PauseHotspot {
        target,
        corners: [
            [r[0] * 1024. / w, r[1] * ih / h],
            [r[0] * 1024. / w, r[3] * ih / h],
            [r[2] * 1024. / w, r[3] * ih / h],
            [r[2] * 1024. / w, r[1] * ih / h],
        ],
    };

    let mut hits = Vec::with_capacity(16);
    let bw = (w * 0.30).min(400.) - 16.;
    let bh = (h * 0.056).clamp(38., 56.);
    let gap = (h * 0.011).clamp(8., 14.);
    let heading_h = (h * 0.046).clamp(26., 50.);
    let head_gap = h * 0.05;
    // The row layout PauseMainBody and PauseOptionsBody share in battle.slint:
    // the first row's top, the row height and the gap for `n` rows.
    let rows_layout = |n: usize| {
        let n = n.max(1);
        let pad_top = (h * 0.07).max(44.);
        let pad_hint_h = (h * 0.025).max(16.);
        let footer_bottom = (h * 0.03).max(pad_hint_h + 3.);
        let pad_bottom = footer_bottom + (h * 0.046).clamp(34., 46.) + h * 0.03;
        let avail_h = (h - pad_top - pad_bottom).max(0.);
        let natural_rows_h = n as f64 * bh + n.saturating_sub(1) as f64 * gap + 8.;
        let tight = heading_h + head_gap + natural_rows_h > avail_h;
        let head_gap = if tight { (h * 0.022).max(6.) } else { head_gap };
        let gap = if tight { (h * 0.0085).max(3.) } else { gap };
        let bh = if tight {
            ((avail_h - heading_h - head_gap - 8. - n.saturating_sub(1) as f64 * gap) / n as f64)
                .max(16.)
                .min(bh)
        } else {
            bh
        };
        let rows_h = (n as f64 * bh + n.saturating_sub(1) as f64 * gap + 8.).max(0.);
        let heading_y = pad_top.max(pad_top + (avail_h - (heading_h + head_gap + rows_h)) * 0.5);
        (heading_y + heading_h + head_gap + 4., bh, gap)
    };
    let confirm = matches!(battle.pause_menu.top(), Some(PauseScreenState::Confirm { .. }));

    if matches!(
        battle.pause_menu.top(),
        Some(PauseScreenState::Main) | None
    ) {
        let n = if let Some(replicas) = &battle.scene.online {
            let surface = HudBatchSurface {
                height: battle.height,
                aspect: battle.aspect,
                batch: &mut battle.scene.bridge.hud_model.batch,
                fonts: &battle.scene.bridge.hud_model.fonts,
                assets: &battle.scene.bridge.hud_model.assets,
                textures: Some(&replicas.hud.names),
                strings: Some(&replicas.hud.strings),
            };
            battle.pause_menu.visible_rows(&surface).len()
        } else {
            6 + usize::from(battle.pause_menu.show_free_camera) + usize::from(battle.pause_menu.shows_console()) + usize::from(!matches!(
                battle.pause_menu.restart_mode,
                bfe_battle_ui::pause::PauseRestartMode::Hidden
            )) + usize::from(battle.pause_menu.show_player_list) + usize::from(battle.pause_menu.show_manage)
        };
        let (top, bh, gap) = rows_layout(n);
        let n = n.max(1);
        for i in 0..n {
            let y = top + i as f64 * (bh + gap);
            let r = [(w - bw) * 0.5, y, (w + bw) * 0.5, y + bh];
            hits.push(hotspot(r, PauseHitTarget::MainRow(i)));
        }
    } else if matches!(
        battle.pause_menu.top(),
        Some(PauseScreenState::Options { .. })
    ) {
        let n = 5usize;
        let (top, bh, gap) = rows_layout(n);
        for i in 0..n {
            let y = top + i as f64 * (bh + gap);
            let r = [(w - bw) * 0.5, y, (w + bw) * 0.5, y + bh];
            hits.push(hotspot(r, PauseHitTarget::OptionRow(i)));
        }
    } else if matches!(battle.pause_menu.top(), Some(PauseScreenState::PlayerList { .. })) {
        // PageList owns its scrolling rows. Crossing the list to reach MARK FRIEND
        // must never change the selection, even when the list is scrolled.
    } else if matches!(
        battle.pause_menu.top(),
        Some(PauseScreenState::Confirm { .. })
    ) {
        for i in 0..2 {
            let button_w = (w * 0.11).clamp(120., 200.);
            let button_h = (h * 0.046).clamp(34., 46.);
            let x = w * 0.5 + (i as f64 - 0.5) * (button_w + w * 0.012);
            let by = h * 0.5 + 24.;
            let r = [x - button_w * 0.5, by, x + button_w * 0.5, by + button_h];
            hits.push(hotspot(r, PauseHitTarget::ConfirmButton(i)));
        }
    }

    // The bug report sheet has no BACK (its CANCEL is the sheet's own, and the sheet's parts
    // take the pointer through the screen itself).
    let sheet = matches!(battle.pause_menu.top(), Some(PauseScreenState::BugReport { .. }));
    if !confirm && !sheet {
        let edge = (w * 0.03).clamp(20., 56.);
        let r = [edge, h * 0.923, edge + 140., h * 0.97];
        hits.push(hotspot(r, PauseHitTarget::BackButton));
    }
    battle.pause_menu.set_theme_hotspots(&mut hits);
}

/// The picked post's caption: its display name (post_names), never its
/// system name; a post without one shows none.
fn post_caption(post: &bfe_battle_ui::spawn::SpawnPostEntry) -> String {
    bfe_render::hud_model2::message::uppercase(&bfe_render::hud_model2::captions::post_name(post.display_name.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_left_unnamed_shows_no_label_of_its_own() {
        let post = |name: &str, display: &str| bfe_battle_ui::spawn::SpawnPostEntry { name: name.into(), display_name: display.into(), ..Default::default() };
        assert_eq!(post_caption(&post("hill_cp4", "")), "", "an unnamed post never shows its mission label");
        assert_eq!(post_caption(&post("hill_cp4", " ")), "");
        assert_eq!(post_caption(&post("hill_cp4", "Orchard")), "ORCHARD");
        assert_eq!(post_caption(&post("cp3", "Command Post 3")), "COMMAND POST 3");
    }
}
