// Scoreboard state machine, sorting, selection, scrolling, and idle clock.
//
// Ports `src/scoreboard/model.js` (`CLOSED`, `PEEK`, `END`, `TABLE`, `DETAILS`, `AWARDS`,
// `KILLS`, `DEATHS`, `POINTS`, `NAME`, `IDLE_QUIT`, `compareRows`, `ScoreboardModel`).
//
// Pure model invariants matching the 2004 game (`ifs_teamstats`, `ifs_personalstats`, `ifs_awardstats`):
// - Lifecycle states (`BoardState`): `Closed` (hidden), `Peek` (live in-battle table held or
//   tapped via `Tab`), and `End` (end-of-match table shown after the victory/defeat banner until
//   `DONE`, `Escape`, or `IDLE_QUIT = 30.0s` without user input).
// - Synchronized two-team lists: Team 1 (`lists[0]`) sits on the left and Team 2 (`lists[1]`) on
//   the right. The shorter team list is implicitly padded with blank rows so both lists share a
//   single scroll offset `first` and scroll together as one (`length = max(len1, len2)`).
// - Sort modes (`SortMode`) and tie-break order (`ORDER`): `Kills` and `Points` sort descending
//   (most first), `Deaths` sorts ascending (fewest first), and `Name` sorts descending by UTF-16
//   code units (`Z` before `A`, because the original game negates a comparator that already ran
//   backwards). Toggling `reverse` flips only the primary key (`i == 0`), and rows tied on all
//   four keys preserve their deterministic roster `slot` order.

use std::cmp::Ordering;

use super::stats::{PlayerListRow, ScoreRow, ScoreboardPort, TeamHeader};
use bfe_family::GameFamily;

/// Seconds without input before the end-of-match table quits (`IDLE_QUIT`).
pub const IDLE_QUIT: f64 = 30.0;

/// Maximum seconds subtracted from the idle clock in a single frame (`IDLE_STEP`).
pub const IDLE_STEP: f64 = 0.5;

/// Number of rows shown above the local player's row when the table opens (`ABOVE_PLAYER`).
///
/// The original Lua script sets 1-based `FirstShownIdx = max(row - 4, 1)`, which places 5 rows
/// above the local player's 0-based row (`first = selected.saturating_sub(5)`).
pub const ABOVE_PLAYER: usize = 5;

/// Lifecycle state of the scoreboard (`CLOSED`, `PEEK`, `END`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardState {
    Closed,
    Peek,
    End,
}

/// Active sub-page while the scoreboard is open (`TABLE`, `DETAILS`, `AWARDS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardPage {
    Table,
    Details,
    Awards,
    /// The 2005 game's network player list.
    Players,
}

/// Sort modes matching `ScriptCB_SetTeamStatsSortMode` (`KILLS`, `DEATHS`, `POINTS`, `NAME`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SortMode {
    Kills = 0,
    Deaths = 1,
    Points = 2,
    Name = 3,
}

impl SortMode {
    /// Tie-break order for a given primary `SortMode` (`ORDER`).
    pub fn order(self) -> [SortMode; 4] {
        match self {
            SortMode::Kills => [
                SortMode::Kills,
                SortMode::Deaths,
                SortMode::Points,
                SortMode::Name,
            ],
            SortMode::Deaths => [
                SortMode::Deaths,
                SortMode::Kills,
                SortMode::Points,
                SortMode::Name,
            ],
            SortMode::Points => [
                SortMode::Points,
                SortMode::Kills,
                SortMode::Deaths,
                SortMode::Name,
            ],
            SortMode::Name => [
                SortMode::Name,
                SortMode::Kills,
                SortMode::Deaths,
                SortMode::Points,
            ],
        }
    }
}

/// Compares two rows on a single `SortMode` key in its natural (non-reversed) direction
/// (`KEYS`).
fn compare_key(key: SortMode, a: &ScoreRow, b: &ScoreRow) -> Ordering {
    match key {
        SortMode::Kills => b.kills.cmp(&a.kills),
        SortMode::Deaths => a.deaths.cmp(&b.deaths),
        SortMode::Points => b.points.cmp(&a.points),
        // Z before A by UTF-16 code units, matching the original game's negated string compare.
        SortMode::Name => b.name.encode_utf16().cmp(a.name.encode_utf16()),
    }
}

/// Compares two `ScoreRow` entries under `mode` and `reverse` (`compareRows`).
///
/// `reverse` flips only the primary key (`i == 0`); rows equal in all four keys preserve roster `slot` order.
pub fn compare_rows(mode: SortMode, reverse: bool, a: &ScoreRow, b: &ScoreRow) -> Ordering {
    let keys = mode.order();
    for (i, &key) in keys.iter().enumerate() {
        let ord = compare_key(key, a, b);
        if ord != Ordering::Equal {
            return if i == 0 && reverse { ord.reverse() } else { ord };
        }
    }
    a.slot.cmp(&b.slot)
}

/// The 2005 game's Team Stats order for `mode`: ties keep the player ahead of the bots he is
/// level with, then the roster's order, so a battle's start lists each team as it joined.
pub fn compare_rows_swbf2(mode: SortMode, reverse: bool, a: &ScoreRow, b: &ScoreRow) -> Ordering {
    let keys = match mode {
        SortMode::Name => [SortMode::Name, SortMode::Points, SortMode::Kills, SortMode::Deaths],
        _ => [mode, SortMode::Points, SortMode::Kills, SortMode::Deaths],
    };
    for (i, &key) in keys.iter().enumerate() {
        let ord = match key {
            SortMode::Name => a.name.cmp(&b.name),
            _ => compare_key(key, a, b),
        };
        if ord != Ordering::Equal {
            return if i == 0 && reverse { ord.reverse() } else { ord };
        }
    }
    b.local.cmp(&a.local).then_with(|| a.slot.cmp(&b.slot))
}

/// Subject of the `DETAILS` page (`{ side, slot, name }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailsSubject {
    pub side: usize,
    pub slot: usize,
    pub name: String,
}

/// Hover coordinates (`{ side, index }`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowCursor {
    pub side: usize,
    pub index: usize,
}

/// Events emitted by `ScoreboardModel`.
///
/// Consumed by [`ScoreboardController::drain_model_events`](super::controller::ScoreboardController)
/// to trigger view transitions, cursor resets, and interface sound effects without coupling the
/// pure model to rendering or audio subsystems.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScoreboardEvent {
    /// Emitted when the scoreboard transitions from `from` into `state` (`Peek` or `End`).
    Open {
        state: BoardState,
        from: BoardState,
    },
    /// Emitted when the scoreboard closes back to `BoardState::Closed` (plays `shell_menu_exit`).
    Close {
        state: BoardState,
    },
    /// Emitted when a column sort header is clicked (plays `shell_select_change`).
    Sort {
        mode: SortMode,
        reverse: bool,
    },
    /// Emitted when the selected `(side, index)` row changes (plays `shell_select_change`).
    Select {
        side: usize,
        index: usize,
    },
    /// Emitted when the synchronized scroll offset `first` changes (plays `shell_select_change`).
    Scroll {
        first: usize,
    },
    /// Emitted when navigating between `Table`, `Details`, and `Awards` (`side` is `Some` when entering/leaving `Details`).
    Page {
        page: BoardPage,
        from: BoardPage,
        side: Option<usize>,
    },
    /// Emitted when the 30-second end-of-match idle timer (`IDLE_QUIT`) expires.
    Quit,
}

/// Pure scoreboard model (`ScoreboardModel`).
pub struct ScoreboardModel {
    pub state: BoardState,
    pub mode: SortMode,
    pub reverse: bool,
    /// Team 1 rows at index 0, team 2 rows at index 1.
    pub lists: [Vec<ScoreRow>; 2],
    /// Team 1 header at index 0, team 2 header at index 1.
    pub titles: [Option<TeamHeader>; 2],
    /// Local player's team (`1` or `2`).
    pub team: i32,
    /// Team side whose list holds the selection (`1` or `2`).
    pub side: usize,
    /// 0-based selected row index within `lists[side - 1]`.
    pub selected: usize,
    /// Row currently under the mouse pointer (`{ side, index }`).
    pub hover: Option<RowCursor>,
    /// First visible row index across both synchronized lists.
    pub first: usize,
    /// Number of rows visible at once (set by the view's layout, 16 at 768p).
    pub shown: usize,
    /// Remaining seconds before the end-of-match table auto-quits.
    pub idle: f64,
    /// Active page (`Table`, `Details`, or `Awards`).
    pub page: BoardPage,
    /// Subject inspected on the `DETAILS` page.
    pub subject: Option<DetailsSubject>,
    /// Events emitted since the last `drain_events` call.
    pub events: Vec<ScoreboardEvent>,
    /// The battle's game and whether it is a network game, as the port said when the board
    /// last refreshed.
    pub family: GameFamily,
    pub network: bool,
    /// The player has picked a sort column; until then a 2005 board sorts by points.
    sort_picked: bool,
    /// The 2005 network player list's rows, its selection, first visible row and visible count.
    pub players: Vec<PlayerListRow>,
    pub player_selected: usize,
    pub player_first: usize,
    pub player_shown: usize,
}

impl Default for ScoreboardModel {
    fn default() -> Self {
        Self::new()
    }
}

impl ScoreboardModel {
    /// Creates a closed `ScoreboardModel` with default sort (`KILLS`) and 16 visible rows.
    pub fn new() -> Self {
        Self {
            state: BoardState::Closed,
            mode: SortMode::Kills,
            reverse: false,
            lists: [Vec::new(), Vec::new()],
            titles: [None, None],
            team: 1,
            side: 1,
            selected: 0,
            hover: None,
            first: 0,
            shown: 16,
            idle: IDLE_QUIT,
            page: BoardPage::Table,
            subject: None,
            events: Vec::with_capacity(8),
            family: GameFamily::Swbf1,
            network: false,
            sort_picked: false,
            players: Vec::new(),
            player_selected: 0,
            player_first: 0,
            player_shown: 16,
        }
    }

    /// Whether the scoreboard is currently open (`Peek` or `End`).
    #[inline]
    pub fn is_open(&self) -> bool {
        self.state != BoardState::Closed
    }

    /// Length of the longer team list; both lists scroll together as one (`length`).
    #[inline]
    pub fn length(&self) -> usize {
        self.lists[0].len().max(self.lists[1].len())
    }

    /// Helper to convert 1-based side (`1` or `2`) to 0-based array index (`0` or `1`).
    #[inline]
    fn side_idx(side: usize) -> usize {
        if side == 2 {
            1
        } else {
            0
        }
    }

    /// Opens the scoreboard in `state` (`Peek` or `End`), refreshes rows from `port`,
    /// selects the local player's row, and scrolls so 5 rows appear above it (`open`).
    pub fn open(&mut self, state: BoardState, port: &dyn ScoreboardPort) -> bool {
        if state != BoardState::Peek && state != BoardState::End {
            return false;
        }
        // Reset the 30-second idle clock, clear any stale pointer hover or `DETAILS` subject,
        // and return to the main `Table` page before pulling fresh rows from `port`.
        // Then locate the local human player's row (`r.local == true`) so selection starts on
        // the player's own entry with up to `ABOVE_PLAYER` (`5`) rows visible above it.
        let was = self.state;
        self.state = state;
        self.idle = IDLE_QUIT;
        self.hover = None;
        self.family = port.family();
        self.network = port.network();
        if self.family == GameFamily::Swbf2 && !self.sort_picked {
            self.mode = SortMode::Points;
        }
        self.page = self.root_page();
        self.subject = None;
        self.refresh(port);
        if let Some((side, index)) = self.find_human() {
            self.side = side;
            self.selected = index;
        } else {
            self.side = 1;
            self.selected = 0;
        }
        self.first = self.selected.saturating_sub(ABOVE_PLAYER);
        self.autoscroll();
        self.player_selected = self.players.iter().position(|p| p.local).unwrap_or(0);
        self.player_first = self.player_selected.saturating_sub(ABOVE_PLAYER);
        self.show_selected_player();
        if was != state {
            self.events.push(ScoreboardEvent::Open { state, from: was });
        }
        true
    }

    /// The page the open board starts on and that BACK leaves it from: the 2005 game shows its
    /// network player list on the player list key, and the team stats otherwise.
    pub fn root_page(&self) -> BoardPage {
        if self.family == GameFamily::Swbf2 && self.network && self.state == BoardState::Peek {
            BoardPage::Players
        } else {
            BoardPage::Table
        }
    }

    /// Closes the scoreboard (`close`).
    pub fn close(&mut self) {
        if self.state == BoardState::Closed {
            return;
        }
        let state = self.state;
        self.state = BoardState::Closed;
        self.hover = None;
        self.events.push(ScoreboardEvent::Close { state });
    }

    /// Refreshes both teams' sorted rows and team headers from `port` (`refresh`).
    pub fn refresh(&mut self, port: &dyn ScoreboardPort) {
        let rows = port.roster();
        self.team = port.human_team();
        let mode = self.mode;
        let reverse = self.reverse;
        let family = self.family;
        for (idx, team_num) in [1i32, 2i32].into_iter().enumerate() {
            self.lists[idx].clear();
            self.lists[idx].extend(rows.iter().filter(|r| r.team == team_num).cloned());
            self.lists[idx].sort_by(|a, b| match family {
                GameFamily::Swbf1 => compare_rows(mode, reverse, a, b),
                GameFamily::Swbf2 => compare_rows_swbf2(mode, reverse, a, b),
            });
        }
        self.titles = port.teams();
        if family == GameFamily::Swbf2 {
            self.players = port.players().unwrap_or_default();
            self.players.sort_by_key(|p| (p.team, p.slot));
            self.player_selected = self.player_selected.min(self.players.len().saturating_sub(1));
            self.player_first = self
                .player_first
                .min(self.players.len().saturating_sub(self.player_shown));
        }
        self.clamp();
    }

    /// Finds `(side, index)` of the local human player's row (`findHuman`).
    pub fn find_human(&self) -> Option<(usize, usize)> {
        for side in [1usize, 2usize] {
            if let Some(index) = self.lists[Self::side_idx(side)].iter().position(|r| r.local) {
                return Some((side, index));
            }
        }
        None
    }

    /// Returns the row at `index` on `side` (`1` or `2`), or `None` if past the end (`row`).
    pub fn row(&self, side: usize, index: usize) -> Option<&ScoreRow> {
        if side != 1 && side != 2 {
            return None;
        }
        self.lists[Self::side_idx(side)].get(index)
    }

    /// Sorts by `mode` (toggling `reverse` if already in `mode`) and refreshes (`sortBy`).
    pub fn sort_by(&mut self, mode: SortMode, port: &dyn ScoreboardPort) -> bool {
        if self.page != BoardPage::Table {
            return false;
        }
        // Clicking the already-active column header toggles `reverse` on the primary sort key;
        // clicking a different column switches to that `mode` in its default (`reverse = false`) order.
        if mode == self.mode {
            self.reverse = !self.reverse;
        } else {
            self.mode = mode;
            self.reverse = false;
        }
        self.sort_picked = true;
        self.idle = IDLE_QUIT;
        self.refresh(port);
        self.events.push(ScoreboardEvent::Sort {
            mode: self.mode,
            reverse: self.reverse,
        });
        true
    }

    /// Clamps `selected` to the active side's list length and `first` to the scrollable range (`clamp`).
    pub fn clamp(&mut self) {
        let count = self.lists[Self::side_idx(self.side)].len();
        self.selected = self.selected.min(count.saturating_sub(1));
        let max_first = self.length().saturating_sub(self.shown);
        self.first = self.first.min(max_first);
    }

    /// Scrolls `first` so `selected` remains in view (`autoscroll`).
    pub fn autoscroll(&mut self) {
        // Mirrors `ListManager` autoscroll: clamp first, then shift the `[first, first + shown)`
        // window just enough to include `self.selected`, and clamp once more.
        self.clamp();
        if self.first > self.selected {
            self.first = self.selected;
        }
        if self.first + self.shown <= self.selected {
            self.first = (self.selected + 1).saturating_sub(self.shown);
        }
        self.clamp();
    }

    /// Selects `index` on `side` (`1` or `2`) (`select`).
    pub fn select(&mut self, side: usize, index: usize) -> bool {
        if self.page != BoardPage::Table || self.row(side, index).is_none() {
            return false;
        }
        let changed = side != self.side || index != self.selected;
        self.side = side;
        self.selected = index;
        self.idle = IDLE_QUIT;
        self.autoscroll();
        if changed {
            self.events.push(ScoreboardEvent::Select { side, index });
        }
        changed
    }

    /// Moves selection up or down by `step` within the active list (`move`).
    pub fn move_selection(&mut self, step: isize) -> bool {
        if self.page == BoardPage::Players {
            return self.select_player(self.player_selected as isize + step);
        }
        let len = self.lists[Self::side_idx(self.side)].len();
        if len == 0 {
            return false;
        }
        let target = (self.selected as isize + step).clamp(0, len as isize - 1) as usize;
        self.select(self.side, target)
    }

    /// Pages up (`step < 0`) or down (`step > 0`): jumps to the top/bottom of the visible window first,
    /// then by a full `shown` page (`turnPage`).
    pub fn turn_page(&mut self, step: isize) -> bool {
        // Replicates `ListManager` page-up / page-down behavior:
        // - If `selected` is not yet at the top (`step < 0`) or bottom (`step > 0`) edge of the
        //   currently visible window, jump to that window edge first (`first` or `first + shown - 1`).
        // - Once already at the window edge, advance by a full `shown` page.
        if self.page == BoardPage::Players {
            let page = self.player_shown.max(1) as isize;
            return self.select_player(self.player_selected as isize + step.signum() * page);
        }
        let len = self.lists[Self::side_idx(self.side)].len();
        if len == 0 {
            return false;
        }
        let last = len - 1;
        let top = self.selected.saturating_sub(self.first);
        let index = if step < 0 {
            if top > 0 {
                self.first
            } else {
                self.selected.saturating_sub(self.shown)
            }
        } else if top + 1 < self.shown {
            (self.first + self.shown.saturating_sub(1)).min(last)
        } else {
            (self.selected + self.shown).min(last)
        };
        self.select(self.side, index)
    }

    /// Flips selection between team 1 and team 2 at the same row (or clamped to the other list's last row) (`flip`).
    pub fn flip(&mut self) -> bool {
        // Switching between Team 1 and Team 2 preserves the row index `selected` when the
        // target team has at least that many entries, or clamps to `count - 1` when shorter,
        // and only succeeds when the target team list is non-empty on `BoardPage::Table`.
        let side = if self.side == 1 { 2 } else { 1 };
        let count = self.lists[Self::side_idx(side)].len();
        if count == 0 || self.page != BoardPage::Table {
            return false;
        }
        self.side = side;
        self.selected = self.selected.min(count - 1);
        self.idle = IDLE_QUIT;
        self.autoscroll();
        self.events.push(ScoreboardEvent::Select {
            side,
            index: self.selected,
        });
        true
    }

    /// Scrolls the view by `step` rows while keeping the selection inside the visible window (`scroll`).
    pub fn scroll(&mut self, step: isize) -> bool {
        if self.page == BoardPage::Players {
            let most = self.players.len().saturating_sub(self.player_shown) as isize;
            let first = (self.player_first as isize + step).clamp(0, most) as usize;
            if first == self.player_first {
                return false;
            }
            self.player_first = first;
            self.player_selected = self
                .player_selected
                .clamp(first, first + self.player_shown.saturating_sub(1));
            self.idle = IDLE_QUIT;
            self.events.push(ScoreboardEvent::Scroll { first });
            return true;
        }
        // Clicking the up/down scroll arrows shifts `first` by `step` rows and pulls `selected`
        // inward if it would fall outside the new `[first, first + shown)` window.
        let max_first = self.length().saturating_sub(self.shown) as isize;
        let first = (self.first as isize + step).clamp(0, max_first) as usize;
        if first == self.first || self.page != BoardPage::Table {
            return false;
        }
        self.first = first;
        if self.selected < first {
            self.selected = first;
        }
        if self.selected >= first + self.shown {
            self.selected = first + self.shown.saturating_sub(1);
        }
        let count = self.lists[Self::side_idx(self.side)].len();
        self.selected = self.selected.min(count.saturating_sub(1));
        self.idle = IDLE_QUIT;
        self.events.push(ScoreboardEvent::Scroll { first });
        true
    }

    /// Whether there are rows above the visible window (`canScrollUp`).
    #[inline]
    pub fn can_scroll_up(&self) -> bool {
        self.first > 0
    }

    /// Whether there are rows below the visible window (`canScrollDown`).
    #[inline]
    pub fn can_scroll_down(&self) -> bool {
        self.first + self.shown < self.length()
    }

    /// Selects a row of the 2005 player list, scrolling it into view.
    pub fn select_player(&mut self, index: isize) -> bool {
        if self.page != BoardPage::Players || self.players.is_empty() {
            return false;
        }
        let index = index.clamp(0, self.players.len() as isize - 1) as usize;
        let changed = index != self.player_selected;
        self.player_selected = index;
        self.show_selected_player();
        self.idle = IDLE_QUIT;
        if changed {
            self.events.push(ScoreboardEvent::Select { side: 1, index });
        }
        changed
    }

    /// The rows the player list has room for, keeping its scroll within the list.
    pub fn fit_players(&mut self, shown: usize) {
        self.player_shown = shown.max(1);
        self.player_first = self
            .player_first
            .min(self.players.len().saturating_sub(self.player_shown));
    }

    fn show_selected_player(&mut self) {
        let shown = self.player_shown.max(1);
        let most = self.players.len().saturating_sub(shown);
        if self.player_first > self.player_selected {
            self.player_first = self.player_selected;
        }
        if self.player_first + shown <= self.player_selected {
            self.player_first = (self.player_selected + 1).saturating_sub(shown);
        }
        self.player_first = self.player_first.min(most);
    }

    /// The 2005 network board's two lists: from the player list to the team stats and back.
    pub fn show_page(&mut self, page: BoardPage) -> bool {
        let from = self.page;
        let swap = matches!(
            (from, page),
            (BoardPage::Players, BoardPage::Table) | (BoardPage::Table, BoardPage::Players)
        );
        if !self.is_open() || !swap || self.root_page() != BoardPage::Players {
            return false;
        }
        self.page = page;
        self.idle = IDLE_QUIT;
        self.events.push(ScoreboardEvent::Page {
            page,
            from,
            side: None,
        });
        true
    }

    /// Resets the 30-second end-of-match idle timer on any user input (`touch`).
    #[inline]
    pub fn touch(&mut self) {
        self.idle = IDLE_QUIT;
    }

    /// Opens the `DETAILS` page for the currently selected row (`showDetails`).
    pub fn show_details(&mut self) -> bool {
        // `DETAILS` (`ifs_personalstats`) can be opened from both in-battle `Peek` and end-of-match
        // `End` as long as a valid row is selected on `BoardPage::Table`. Captures the row's
        // `(side, slot, name)` into `self.subject` so personal stats track that character slot.
        if !self.is_open() || self.page != BoardPage::Table {
            return false;
        }
        let Some(row) = self.row(self.side, self.selected) else {
            return false;
        };
        let subject = DetailsSubject {
            side: self.side,
            slot: row.slot,
            name: row.name.clone(),
        };
        self.page = BoardPage::Details;
        self.subject = Some(subject);
        self.idle = IDLE_QUIT;
        self.events.push(ScoreboardEvent::Page {
            page: BoardPage::Details,
            from: BoardPage::Table,
            side: Some(self.side),
        });
        true
    }

    /// Opens the `AWARDS` page on the end-of-match scoreboard (`showAwards`).
    pub fn show_awards(&mut self) -> bool {
        // `AWARDS` (`ifs_awardstats`) is only available on the end-of-match scoreboard (`BoardState::End`),
        // never during mid-battle `Peek`.
        if self.state != BoardState::End || self.page != BoardPage::Table {
            return false;
        }
        self.page = BoardPage::Awards;
        self.idle = IDLE_QUIT;
        self.events.push(ScoreboardEvent::Page {
            page: BoardPage::Awards,
            from: BoardPage::Table,
            side: None,
        });
        true
    }

    /// Returns from `DETAILS` or `AWARDS` to `TABLE`, preserving selection (`back`).
    pub fn back(&mut self, port: &dyn ScoreboardPort) -> bool {
        if !self.is_open() || self.page == self.root_page() {
            return false;
        }
        if self.page == BoardPage::Table {
            return self.show_page(BoardPage::Players);
        }
        // Record the inspected team `side` when returning from `DETAILS` so `ClassicScoreboardView`
        // can fly that team's hologram logo from the top corner back to its table column center.
        let from = self.page;
        let side = self.subject.as_ref().map(|s| s.side);
        self.page = BoardPage::Table;
        self.idle = IDLE_QUIT;
        self.refresh(port);
        self.events.push(ScoreboardEvent::Page {
            page: BoardPage::Table,
            from,
            side: if from == BoardPage::Details {
                side
            } else {
                None
            },
        });
        true
    }

    /// Advances the end-of-match idle timer by at most `IDLE_STEP` (`0.5s`) per frame;
    /// emits `ScoreboardEvent::Quit` and returns `true` when `idle < 0` (`update`).
    pub fn update(&mut self, dt: f64) -> bool {
        if self.state != BoardState::End {
            return false;
        }
        // Cap per-frame idle subtraction to `IDLE_STEP` (`0.5s`) so a single long frame hitch
        // during end-of-match cleanup cannot consume the entire 30-second countdown at once.
        self.idle -= dt.clamp(0.0, IDLE_STEP);
        if self.idle >= 0.0 {
            return false;
        }
        self.idle = IDLE_QUIT;
        self.events.push(ScoreboardEvent::Quit);
        true
    }
}
