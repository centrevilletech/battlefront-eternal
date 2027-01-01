// Complete scoreboard controller combining `ScoreboardModel`, `ScoreboardInput`, and `ClassicScoreboardView`.
//
// Ports `createScoreboard`.
//
// Coordinates the three scoreboard layers:
// - `ScoreboardModel`: pure state machine (`Closed`, `Peek`, `End`), sorting, selection,
//   synchronized two-team scrolling, and the 30-second end-of-match idle timer.
// - `ScoreboardInput`: keyboard navigation, mouse hover/click/double-click, and `TabHold`
//   (the 0.5-second hold-vs-tap rule from `ScriptCB_CheckPlayerListDone`).
// - `ClassicScoreboardView`: 1024xH layout, `TitleIntro` text animations, and 3D hologram
//   `Flight` trajectories for team logos and award icons.

use super::input::{ScoreboardAction, ScoreboardInput};
use super::model::{BoardPage, BoardState, ScoreboardEvent, ScoreboardModel};
use super::stats::ScoreboardPort;
use super::view::ClassicScoreboardView;
use crate::shapes::{BattleUiSurface, GameFamily, GameFamilyError};

/// A controller's face buttons as the end table reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScoreboardPad {
    Confirm,
    Back,
    Details,
}

/// Complete scoreboard controller combining `ScoreboardModel`, `ScoreboardInput`, and `ClassicScoreboardView`
/// (`createScoreboard`).
pub struct ScoreboardController {
    pub family: GameFamily,
    pub model: ScoreboardModel,
    pub input: ScoreboardInput,
    pub view: ClassicScoreboardView,
    /// Latch ensuring the end-of-match table opens automatically only once when `port.state().finished` becomes `true`.
    pub ended: bool,
    /// Latch preventing duplicate `port.restart()` calls once `DONE` or the 30s idle timer has triggered.
    pub quitting: bool,
    /// Queued UI sound names (`"shell_select_change"`, `"shell_menu_enter"`, `"shell_menu_exit"`).
    pub sounds: Vec<&'static str>,
}

impl Default for ScoreboardController {
    fn default() -> Self {
        Self::new(768.0)
    }
}

impl ScoreboardController {
    /// Creates a new `ScoreboardController` for the given interface `height` (`768.0` at 4:3, `624.0` at 16:9).
    pub fn new(height: f64) -> Self {
        Self {
            family: GameFamily::Swbf1,
            model: ScoreboardModel::new(),
            input: ScoreboardInput::new(height),
            view: ClassicScoreboardView::new(),
            ended: false,
            quitting: false,
            sounds: Vec::with_capacity(8),
        }
    }

    /// Constructs a `ScoreboardController` for `family`, returning [`GameFamilyError`]
    /// if `family` is [`GameFamily::Swbf2`].
    pub fn try_with_family(family: GameFamily, height: f64) -> Result<Self, GameFamilyError> {
        let view = ClassicScoreboardView::try_with_family(family)?;
        Ok(Self {
            family,
            model: ScoreboardModel::new(),
            input: ScoreboardInput::new(height),
            view,
            ended: false,
            quitting: false,
            sounds: Vec::with_capacity(8),
        })
    }

    /// Whether `Tab` may open the peek scoreboard right now (`canPeek`).
    ///
    /// `Tab` cannot open the peek scoreboard when the scoreboard is already open, once `game_over`
    /// has stopped scores, while the spawn screen is open (`Tab` cycles command posts there),
    /// or while the pause menu is open.
    pub fn can_peek(&self, port: &dyn ScoreboardPort, spawn_open: bool, menu_open: bool) -> bool {
        !self.model.is_open() && !port.state().game_over && !spawn_open && !menu_open
    }

    /// Opens the scoreboard in `Peek` mode (`peek`).
    ///
    /// Starts the `TabHold` timer at `self.input.time` so releasing `Tab` within `0.5s` pins the
    /// scoreboard open, whereas holding `Tab` past `0.5s` closes it on release.
    pub fn peek(
        &mut self,
        port: &dyn ScoreboardPort,
        surface: &dyn BattleUiSurface,
        spawn_open: bool,
        menu_open: bool,
    ) -> bool {
        if !self.can_peek(port, spawn_open, menu_open) {
            return false;
        }
        self.model.open(BoardState::Peek, port);
        self.input.tab.start(self.input.time);
        self.drain_model_events(port, surface.height());
        true
    }

    /// Whether the peek board closes this frame. The 2005 game shows its board only while `Tab` is held, a short
    /// press included: it closes as soon as a frame comes without `Tab`. The 2004 game's `TabHold` pins a tap open.
    fn peek_released(&mut self) -> bool {
        let tab_held = self.input.held.contains("Tab");
        if self.model.family == GameFamily::Swbf2 {
            return self.input.tab.step_held_only(tab_held);
        }
        self.input.tab.step(tab_held, self.input.time)
    }

    /// Closes the peek scoreboard (`close`).
    ///
    /// Only `BoardState::Peek` can be closed via `close`; the end-of-match table (`BoardState::End`)
    /// stays up until `quit` (`DONE` or 30s idle).
    pub fn close(&mut self, port: &dyn ScoreboardPort, height: f64) {
        if self.model.state == BoardState::Peek {
            self.model.close();
            self.drain_model_events(port, height);
        }
    }

    /// Executes `DONE` or the 30s end-of-match auto-quit (`quit`).
    ///
    /// Calls `port.restart()` to advance to the next battle in the Instant Action playlist
    /// (`ScriptCB_QuitFromStats` in the 2004 game). Matches the original's audio quirk where
    /// quitting from `AWARDS` plays `"shell_menu_enter"` while quitting from `Table` or `DETAILS`
    /// plays `"shell_menu_exit"`.
    pub fn quit(&mut self, port: &mut dyn ScoreboardPort) -> bool {
        if self.model.state != BoardState::End || self.quitting || !port.can_restart() {
            return false;
        }
        if !port.restart() {
            return false;
        }
        // NEXT stays the player's to press again for as long as the server has not been told.
        self.quitting = port.next().is_none();
        self.sounds.push(if self.model.page == BoardPage::Awards {
            "shell_menu_enter"
        } else {
            "shell_menu_exit"
        });
        true
    }

    /// Steps back from `DETAILS`/`AWARDS` to `Table`, or closes `Peek` (`back`).
    pub fn back(&mut self, port: &dyn ScoreboardPort, height: f64) {
        if self.model.page != self.model.root_page() {
            self.model.back(port);
        } else {
            self.close(port, height);
        }
        self.drain_model_events(port, height);
    }

    /// Executes a scoreboard button action (`act`).
    ///
    /// Switching directly between `Details` and `Awards` (e.g. via page tabs) steps through
    /// `model.back(port)` first while clearing the intermediate `Table` transition event
    /// (`passing = true`) so only the target page's enter sound plays.
    pub fn act(&mut self, action: ScoreboardAction, port: &mut dyn ScoreboardPort, height: f64) {
        // The 2004 board knows the 2005 board's player list key not at all, and its own Return
        // only as DONE on the end table: anything else is not even input to it.
        let end_table = self.model.state == BoardState::End && self.model.page == BoardPage::Table;
        let foreign = match action {
            ScoreboardAction::Turn => true,
            ScoreboardAction::Confirm => !end_table,
            _ => false,
        };
        if !self.model.is_open() || (foreign && self.model.family != GameFamily::Swbf2) {
            return;
        }
        self.model.touch();
        let action = match action {
            ScoreboardAction::Confirm if self.model.family == GameFamily::Swbf2 => {
                match (self.model.state, self.model.page) {
                    (BoardState::End, BoardPage::Table) => ScoreboardAction::Done,
                    (_, BoardPage::Table) => ScoreboardAction::Details,
                    (_, BoardPage::Players) => ScoreboardAction::TeamStats,
                    _ => ScoreboardAction::Back,
                }
            }
            ScoreboardAction::Turn
                if self.model.family == GameFamily::Swbf2 && self.model.state == BoardState::End =>
            {
                if self.model.page == BoardPage::Table {
                    ScoreboardAction::Details
                } else {
                    ScoreboardAction::Back
                }
            }
            action => action,
        };
        match action {
            // The 2004 board: DONE on the end table, nothing during play.
            ScoreboardAction::Confirm => {
                if self.model.state == BoardState::End && self.model.page == BoardPage::Table {
                    self.quit(port);
                }
            }
            ScoreboardAction::Turn => {}
            ScoreboardAction::Players => {
                self.model.show_page(BoardPage::Players);
                self.drain_model_events(port, height);
            }
            ScoreboardAction::TeamStats => {
                self.model.show_page(BoardPage::Table);
                self.drain_model_events(port, height);
            }
            ScoreboardAction::Back => self.back(port, height),
            ScoreboardAction::Done => {
                self.quit(port);
            }
            ScoreboardAction::Details => {
                if self.model.page != BoardPage::Table && self.model.page != BoardPage::Details {
                    self.model.back(port);
                    self.model.events.clear();
                }
                self.model.show_details();
                self.drain_model_events(port, height);
            }
            ScoreboardAction::Awards => {
                if self.model.page != BoardPage::Table && self.model.page != BoardPage::Awards {
                    self.model.back(port);
                    self.model.events.clear();
                }
                self.model.show_awards();
                self.drain_model_events(port, height);
            }
        }
    }

    /// A controller's face button on the end table, as the 2004 game's table answers a
    /// controller: confirm opens AWARDS, back is DONE and the third button opens DETAILS. On
    /// DETAILS and AWARDS back returns to the table. Returns false when the end table is not up
    /// (the table during play keeps its keys).
    pub fn pad(&mut self, button: ScoreboardPad, port: &mut dyn ScoreboardPort, height: f64) -> bool {
        // The 2005 end screens keep their own pad keys (confirm takes the page's next step).
        if self.model.state != BoardState::End || self.model.family != GameFamily::Swbf1 {
            return false;
        }
        self.model.touch();
        let action = match (self.model.page, button) {
            (BoardPage::Table, ScoreboardPad::Confirm) => ScoreboardAction::Awards,
            (BoardPage::Table, ScoreboardPad::Back) => ScoreboardAction::Done,
            (BoardPage::Table, ScoreboardPad::Details) => ScoreboardAction::Details,
            (_, ScoreboardPad::Back) => ScoreboardAction::Back,
            _ => return true,
        };
        self.act(action, port, height);
        true
    }

    /// Translates queued `ScoreboardEvent` items emitted by `self.model` into view transitions,
    /// input cursor resets, and interface sound effects (`model.on(...)`).
    fn drain_model_events(&mut self, port: &dyn ScoreboardPort, height: f64) {
        let events: Vec<ScoreboardEvent> = std::mem::take(&mut self.model.events);
        for ev in events {
            match ev {
                ScoreboardEvent::Open { .. } => {
                    self.quitting = false;
                    self.view.open(&mut self.model, port, height);
                    self.input.set_height(height);
                    self.input.reset();
                }
                ScoreboardEvent::Close { .. } => {
                    self.sounds.push("shell_menu_exit");
                }
                ScoreboardEvent::Sort { .. }
                | ScoreboardEvent::Select { .. }
                | ScoreboardEvent::Scroll { .. } => {
                    self.sounds.push("shell_select_change");
                }
                ScoreboardEvent::Page { page, from, side } => {
                    self.view
                        .page_changed(page, from, side, &self.model, port, height);
                    self.sounds.push(if page == BoardPage::Table {
                        "shell_menu_exit"
                    } else {
                        "shell_menu_enter"
                    });
                }
                ScoreboardEvent::Quit => {}
            }
        }
    }

    /// Steps one frame of the scoreboard (`update`).
    pub fn update(
        &mut self,
        dt: f64,
        port: &mut dyn ScoreboardPort,
        surface: &dyn BattleUiSurface,
        spawn_open: bool,
        menu_open: bool,
    ) {
        let height = surface.height();
        let state = port.state();
        if state.finished && !self.ended {
            self.ended = true;
            if self.model.state == BoardState::Peek {
                self.model.close();
            }
            self.model.open(BoardState::End, port);
            self.drain_model_events(port, height);
        }
        if !self.model.is_open() {
            return;
        }
        if self.model.state == BoardState::Peek && (state.game_over || spawn_open) {
            self.model.close();
            self.drain_model_events(port, height);
            return;
        }
        self.view.hide_pointer = menu_open;
        if menu_open {
            return;
        }

        // Sync the current interface height (`768` at 4:3, `624` at 16:9) before hit-testing
        // queued keyboard `Enter` presses and pointer hover coordinates against `self.view`.
        self.input.set_height(height);
        {
            let view_ref = &self.view;
            let port_ref: &dyn ScoreboardPort = &*port;
            self.input
                .update(dt, &mut self.model, port_ref, |m, x, y| {
                    view_ref.hit(x, y, m, port_ref, surface)
                });
        }

        let pending_actions: Vec<ScoreboardAction> = std::mem::take(&mut self.input.actions);
        for action in pending_actions {
            self.act(action, port, height);
        }
        self.drain_model_events(port, height);

        // In `Peek` mode, check `TabHold::step` to see whether releasing `Tab` should close
        // the overlay, and refresh live scores from `port` every frame while it stays open.
        if self.model.state == BoardState::Peek {
            if self.peek_released() {
                self.model.close();
                self.drain_model_events(port, height);
                return;
            }
            self.model.refresh(port);
        }

        // On the end-of-match screen, `model.update(dt)` counts down the 30-second idle clock
        // and returns `true` when it expires, advancing to the next battle via `self.quit(port)`.
        // Online the server's own wait ends the results, and NEXT is the player's to press.
        if self.model.update(dt) && port.next().is_none() {
            self.model.events.clear();
            self.quit(port);
            return;
        }
        self.drain_model_events(port, height);
        self.view
            .update(dt, &mut self.model, port, surface, self.input.cursor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scoreboard::{CharacterStatsEntry, SortMode, WorldScoreboardPort};

    fn port(family: GameFamily, network: bool) -> WorldScoreboardPort {
        let mut port = WorldScoreboardPort::new();
        port.family = family;
        port.network = network;
        let one = |slot, team, name: &str, points, kills, human, local| CharacterStatsEntry {
            slot,
            team,
            name: name.into(),
            points,
            kills,
            human,
            local,
            ..CharacterStatsEntry::default()
        };
        port.characters = vec![
            one(0, 1, "Aster", 0, 0, false, false),
            one(1, 1, "Kestrel", 0, 0, true, true),
            one(2, 1, "Wren", 5, 0, false, false),
            one(3, 2, "Linden", 0, 3, true, false),
            one(4, 2, "Rowan", 0, 0, false, false),
        ];
        port
    }

    fn names(model: &ScoreboardModel, side: usize) -> Vec<&str> {
        model.lists[side - 1].iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn the_2004_board_writes_names_and_values_in_capitals() {
        use crate::{scoreboard::pages::{StatsPage, StatsPageRow}, surface::OwnedUiSurface};
        let mut surface = OwnedUiSurface::new(1024, 768);
        // With no small letters in the face, one left small leaves a gap.
        for font in &mut surface.fonts {
            font.glyphs.retain(|ch, _| !(97..=122).contains(ch));
        }
        let drawn = |draw: &dyn Fn(&mut bfe_render::interface::Batch)| {
            let mut batch = bfe_render::interface::Batch::new();
            draw(&mut batch);
            batch.count
        };
        let board = |change: fn(&str) -> String| {
            let mut port = port(GameFamily::Swbf1, false);
            for c in &mut port.characters { c.name = change(&c.name); }
            let mut c = ScoreboardController::new(768.0);
            assert!(c.peek(&port, &surface, false, false));
            for _ in 0..200 { c.update(0.05, &mut port, &surface, false, false); }
            assert!(c.model.is_open());
            drawn(&|batch| c.view.draw_over(&surface, batch, &c.model, &port, None))
        };
        assert_eq!(board(str::to_owned), board(str::to_uppercase));
        for details in [true, false] {
            let page = |name: &str, value: &str| {
                let mut page = StatsPage::new(details);
                page.open(vec![StatsPageRow { key: "", label: "", value: value.into() }]);
                for _ in 0..200 { page.update(0.05); }
                let m = bfe_render::interface::anchor(0., 0., false, 768.);
                drawn(&|batch| page.draw(&surface, batch, m, Some(name)))
            };
            assert_eq!(page("Kestrel", "Clone Trooper 1:05"), page("KESTREL", "CLONE TROOPER 1:05"));
        }
    }

    #[test]
    fn a_2005_team_list_starts_by_points_then_the_player_ahead_of_level_bots() {
        let port = port(GameFamily::Swbf2, false);
        let mut c = ScoreboardController::new(768.0);
        c.model.open(BoardState::Peek, &port);
        assert_eq!(c.model.mode, SortMode::Points);
        assert_eq!(names(&c.model, 1), ["Wren", "Kestrel", "Aster"]);
        assert_eq!(names(&c.model, 2), ["Linden", "Rowan"]);
        // A column the player picked stays picked when the board opens again.
        c.model.sort_by(SortMode::Name, &port);
        c.model.close();
        c.model.open(BoardState::Peek, &port);
        assert_eq!(c.model.mode, SortMode::Name);
        // The 2004 board keeps its own start.
        let mut old = ScoreboardController::new(768.0);
        old.model.open(BoardState::Peek, &self::port(GameFamily::Swbf1, false));
        assert_eq!(old.model.mode, SortMode::Kills);
        assert_eq!(old.model.page, BoardPage::Table);
    }

    // Stock: the 2005 board shows only while Tab is held, however short the press; the 2004 board pins a tap
    // (under 0.5 s) open until the next press.
    #[test]
    fn a_2005_board_closes_when_tab_is_let_go_and_a_2004_tap_stays_open() {
        for (family, tapped_open) in [(GameFamily::Swbf2, false), (GameFamily::Swbf1, true)] {
            let port = port(family, false);
            let mut c = ScoreboardController::new(768.0);
            c.input.time = 10.0;
            c.model.open(BoardState::Peek, &port);
            c.input.tab.start(c.input.time);
            let _ = c.input.key("Tab", true, false, false, false, |_, _| None);
            c.input.time = 10.05;
            assert!(!c.peek_released(), "{family:?}: open while Tab is held");
            let _ = c.input.key("Tab", false, false, true, true, |_, _| None);
            c.input.time = 10.1;
            assert_eq!(!c.peek_released(), tapped_open, "{family:?}: a tap");
            c.input.time = 11.0;
            assert_eq!(!c.peek_released(), tapped_open, "{family:?}: later");
            // Held past half a second then let go: both close.
            let mut c = ScoreboardController::new(768.0);
            c.model.open(BoardState::Peek, &port);
            c.input.tab.start(0.0);
            let _ = c.input.key("Tab", true, false, false, false, |_, _| None);
            c.input.time = 0.3;
            assert!(!c.peek_released());
            c.input.time = 0.8;
            assert!(!c.peek_released());
            let _ = c.input.key("Tab", false, false, true, true, |_, _| None);
            c.input.time = 0.9;
            assert!(c.peek_released(), "{family:?}: a hold closes on release");
            // Pressed and let go before any frame looked (a quick tap, a slow frame): the 2005 board closes too.
            let mut c = ScoreboardController::new(768.0);
            c.model.open(BoardState::Peek, &port);
            c.input.tab.start(0.0);
            let _ = c.input.key("Tab", true, false, false, false, |_, _| None);
            let _ = c.input.key("Tab", false, false, true, true, |_, _| None);
            c.input.time = 0.016;
            assert_eq!(!c.peek_released(), tapped_open, "{family:?}: a tap within one frame");
        }
    }

    #[test]
    fn a_2005_network_battle_opens_the_player_list_and_back_steps_out_through_it() {
        let mut port = port(GameFamily::Swbf2, true);
        let mut c = ScoreboardController::new(768.0);
        c.model.open(BoardState::Peek, &port);
        assert_eq!(c.model.page, BoardPage::Players);
        // People only, the player's own row selected.
        assert_eq!(c.model.players.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Kestrel", "Linden"]);
        assert_eq!(c.model.player_selected, 0);
        c.model.move_selection(5);
        assert_eq!(c.model.player_selected, 1);
        c.act(ScoreboardAction::TeamStats, &mut port, 768.0);
        assert_eq!(c.model.page, BoardPage::Table);
        c.act(ScoreboardAction::Details, &mut port, 768.0);
        assert_eq!(c.model.page, BoardPage::Details);
        for page in [BoardPage::Table, BoardPage::Players] {
            c.back(&port, 768.0);
            assert_eq!((c.model.page, c.model.is_open()), (page, true));
        }
        c.back(&port, 768.0);
        assert!(!c.model.is_open());
        // Offline and in the 2004 game the key opens the team table.
        for (family, network) in [(GameFamily::Swbf2, false), (GameFamily::Swbf1, true)] {
            c.model.open(BoardState::Peek, &self::port(family, network));
            assert_eq!(c.model.page, BoardPage::Table);
            c.model.close();
        }
    }

    #[test]
    fn confirm_with_nothing_under_the_pointer_takes_the_2005_boards_next_step_and_ends_the_2004_end_table() {
        let mut port = port(GameFamily::Swbf2, false);
        let mut c = ScoreboardController::new(768.0);
        c.model.open(BoardState::End, &port);
        c.act(ScoreboardAction::Details, &mut port, 768.0);
        c.act(ScoreboardAction::Confirm, &mut port, 768.0);
        assert_eq!(c.model.page, BoardPage::Table);
        for page in [BoardPage::Details, BoardPage::Table] {
            c.act(ScoreboardAction::Turn, &mut port, 768.0);
            assert_eq!(c.model.page, page);
        }
        assert_eq!(port.restarted_count, 0);
        c.act(ScoreboardAction::Confirm, &mut port, 768.0);
        assert_eq!(port.restarted_count, 1);
        // The 2004 board: nothing during play, DONE on the end table (Return is DONE there).
        let mut old = self::port(GameFamily::Swbf1, false);
        let mut c = ScoreboardController::new(768.0);
        c.model.open(BoardState::Peek, &old);
        c.model.idle = 7.0;
        c.act(ScoreboardAction::Confirm, &mut old, 768.0);
        c.act(ScoreboardAction::Turn, &mut old, 768.0);
        assert_eq!((old.restarted_count, c.model.page, c.model.idle), (0, BoardPage::Table, 7.0));
        assert!(c.model.is_open());
        c.model.close();
        c.model.open(BoardState::End, &old);
        c.act(ScoreboardAction::Details, &mut old, 768.0);
        c.model.idle = 7.0;
        c.act(ScoreboardAction::Confirm, &mut old, 768.0);
        c.act(ScoreboardAction::Turn, &mut old, 768.0);
        assert_eq!((old.restarted_count, c.model.page, c.model.idle), (0, BoardPage::Details, 7.0));
        c.act(ScoreboardAction::Back, &mut old, 768.0);
        c.act(ScoreboardAction::Confirm, &mut old, 768.0);
        assert_eq!(old.restarted_count, 1);
    }

    #[test]
    fn a_next_that_did_not_reach_the_server_can_be_pressed_again() {
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let mut port = port(family, true);
            port.next = Some(crate::scoreboard::NextFoot { press: true, ..Default::default() });
            let mut c = ScoreboardController::new(768.0);
            c.model.open(BoardState::End, &port);
            assert!(c.quit(&mut port) && c.quit(&mut port));
            port.next.as_mut().unwrap().press = false;
            assert!(!c.quit(&mut port));
            assert_eq!(port.restarted_count, 2);
        }
    }
}
