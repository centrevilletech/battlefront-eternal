//! MANAGE SERVER: the pages of the pause menu for the player whose own computer runs the server
//! he plays on. The pages choose; the client asks the server, which decides.
use super::menu::{ConfirmKind, PauseMenu, PauseScreenState};

/// One thing asked of the server. `seen` names the battle it was chosen in, and `connection` the
/// player's connection, so that a request that comes late changes nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManageRequest {
    Change { step: &'static str, entry: Option<String>, seen: String },
    Kick { id: String, connection: u32 },
    ShutDown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManageRow {
    Skip,
    Restart,
    Previous,
    ChangeMap,
    Players,
    ShutDown,
}

/// The first page's rows. SHUT DOWN SERVER stands apart, last.
pub const MANAGE_ROWS: [ManageRow; 6] =
    [ManageRow::Skip, ManageRow::Restart, ManageRow::Previous, ManageRow::ChangeMap, ManageRow::Players, ManageRow::ShutDown];

/// The parts of CHANGE MAP, in the order the keys pass them.
pub const MAPS_LIST: usize = 0;
pub const MAPS_BATTLES: usize = 1;
pub const MAPS_NOW: usize = 2;
pub const MAPS_NEXT: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagePage {
    Overview { row: usize },
    Maps { map: usize, battle: usize, focus: usize },
    /// The player is held by his connection, never by his place in the list.
    Players { selected: Option<u32>, kick: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManageMap {
    pub name: String,
    pub game: String,
    /// Each battle's words and rotation entry.
    pub battles: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManagePerson {
    pub id: String,
    pub connection: u32,
    pub name: String,
    /// The start of his key and his connection number: what tells two of the same name apart.
    pub tag: String,
    pub team: String,
    pub score: String,
    pub ping: String,
    pub own: bool,
}

/// What the client last heard from the server, and what it is asking now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ManageState {
    /// The match token of the battle running; empty before the first answer.
    pub seen: String,
    pub previous: bool,
    /// The next battle has been announced already.
    pub pending: bool,
    /// A request is on its way.
    pub busy: bool,
    pub maps: Vec<ManageMap>,
    pub people: Vec<ManagePerson>,
    /// Taken by the client, which words the question ([`PauseMenu::confirm_manage`]).
    pub asking: Option<ManageRequest>,
    /// Under the open question.
    pub asked: Option<ManageRequest>,
    /// Confirmed, for the client to send.
    pub requests: Vec<ManageRequest>,
}

impl ManageState {
    pub fn enabled(&self, row: ManageRow) -> bool {
        let changes = !self.busy && !self.pending && !self.seen.is_empty();
        match row {
            ManageRow::Skip | ManageRow::Restart | ManageRow::ChangeMap => changes,
            ManageRow::Previous => changes && self.previous,
            ManageRow::Players => true,
            ManageRow::ShutDown => !self.busy && !self.seen.is_empty(),
        }
    }
}

fn step(code: &str) -> Option<bool> {
    match code {
        "ArrowDown" | "KeyS" => Some(true),
        "ArrowUp" | "KeyW" => Some(false),
        _ => None,
    }
}

fn moved(at: usize, down: bool, count: usize) -> usize {
    if down { (at + 1).min(count.saturating_sub(1)) } else { at.saturating_sub(1) }
}

impl PauseMenu {
    pub fn manage_page(&self) -> Option<&ManagePage> {
        self.stack.iter().rev().find_map(|screen| match screen {
            PauseScreenState::Manage(page) => Some(page),
            _ => None,
        })
    }

    fn manage_top(&mut self) -> Option<&mut ManagePage> {
        match self.stack.last_mut() {
            Some(PauseScreenState::Manage(page)) => Some(page),
            _ => None,
        }
    }

    /// The person KICK would act on.
    pub fn manage_person(&self) -> Option<&ManagePerson> {
        let Some(ManagePage::Players { selected: Some(connection), .. }) = self.manage_page() else { return None };
        self.manage.people.iter().find(|person| person.connection == *connection)
    }

    /// The battle PLAY NOW and PLAY NEXT would act on: its words and entry.
    pub fn manage_battle(&self) -> Option<(&str, &str)> {
        let Some(ManagePage::Maps { map, battle, .. }) = self.manage_page() else { return None };
        self.manage.maps.get(*map)?.battles.get(*battle).map(|(words, entry)| (words.as_str(), entry.as_str()))
    }

    /// Opens the question the client worded for what was chosen, CANCEL lit.
    pub fn confirm_manage(&mut self, request: ManageRequest, message: String) {
        if self.manage_top().is_none() {
            return;
        }
        self.manage.asked = Some(request);
        self.back_focused = false;
        self.stack.push(PauseScreenState::Confirm { kind: ConfirmKind::Manage, message, focused_button: 1 });
    }

    /// The open question in new words, its answer still the player's.
    pub fn reword_manage(&mut self, words: String) {
        if let Some(PauseScreenState::Confirm { kind: ConfirmKind::Manage, message, .. }) = self.stack.last_mut() {
            *message = words;
        }
    }

    fn ask_manage(&mut self, request: ManageRequest) {
        self.sounds.push("shell_menu_enter");
        self.manage.asking = Some(request);
    }

    pub fn press_manage_row(&mut self, at: usize) {
        let Some(&row) = MANAGE_ROWS.get(at) else { return };
        match self.manage_top() {
            Some(ManagePage::Overview { row }) => *row = at,
            _ => return,
        }
        self.back_focused = false;
        if !self.manage.enabled(row) {
            self.sounds.push("shell_menu_cancel");
            return;
        }
        let change = |step| ManageRequest::Change { step, entry: None, seen: self.manage.seen.clone() };
        let page = match row {
            ManageRow::Skip => return self.ask_manage(change("skip")),
            ManageRow::Restart => return self.ask_manage(change("restart")),
            ManageRow::Previous => return self.ask_manage(change("previous")),
            ManageRow::ShutDown => return self.ask_manage(ManageRequest::ShutDown),
            ManageRow::ChangeMap => ManagePage::Maps { map: 0, battle: 0, focus: MAPS_LIST },
            ManageRow::Players => ManagePage::Players { selected: None, kick: false },
        };
        self.sounds.push("shell_menu_enter");
        self.stack.push(PauseScreenState::Manage(page));
        self.settle_manage();
    }

    /// A button of the page: a row of the first, PLAY NOW or PLAY NEXT ([`MAPS_NOW`],
    /// [`MAPS_NEXT`]), or KICK.
    pub fn press_manage(&mut self, part: usize) {
        match self.manage_top() {
            Some(ManagePage::Overview { .. }) => self.press_manage_row(part),
            Some(ManagePage::Maps { .. }) if part >= MAPS_NOW => self.press_manage_play(part == MAPS_NEXT),
            Some(ManagePage::Players { .. }) => self.press_manage_kick(),
            _ => {}
        }
    }

    /// PLAY NOW (`next` false) or PLAY NEXT.
    pub fn press_manage_play(&mut self, next: bool) {
        self.focus_manage(if next { MAPS_NEXT } else { MAPS_NOW });
        let Some((_, entry)) = self.manage_battle() else { return };
        let request = ManageRequest::Change {
            step: if next { "queue" } else { "play" }, entry: Some(entry.to_string()), seen: self.manage.seen.clone(),
        };
        if self.manage.enabled(ManageRow::ChangeMap) {
            self.ask_manage(request);
        } else {
            self.sounds.push("shell_menu_cancel");
        }
    }

    pub fn can_kick(&self) -> bool {
        !self.manage.busy && self.manage_person().is_some_and(|person| !person.own)
    }

    pub fn press_manage_kick(&mut self) {
        if !self.can_kick() {
            self.sounds.push("shell_menu_cancel");
            return;
        }
        if let Some(person) = self.manage_person() {
            let request = ManageRequest::Kick { id: person.id.clone(), connection: person.connection };
            self.ask_manage(request);
        }
    }

    pub fn focus_manage(&mut self, part: usize) {
        match self.manage_top() {
            Some(ManagePage::Overview { row }) if part < MANAGE_ROWS.len() => *row = part,
            Some(ManagePage::Maps { focus, .. }) if part <= MAPS_NEXT => *focus = part,
            Some(ManagePage::Players { kick, .. }) => *kick = part > 0,
            _ => return,
        }
        self.back_focused = false;
    }

    /// A row of the page's list (`part`: which of the two on CHANGE MAP) was chosen.
    pub fn choose_manage(&mut self, part: usize, at: usize) {
        let person = self.manage.people.get(at).map(|person| person.connection);
        let maps = self.manage.maps.len();
        let battles = self.manage_battles();
        match self.manage_top() {
            Some(ManagePage::Maps { map, battle, focus }) if part == MAPS_LIST && at < maps => {
                if *map != at {
                    (*map, *battle) = (at, 0);
                }
                *focus = MAPS_LIST;
            }
            Some(ManagePage::Maps { battle, focus, .. }) if part == MAPS_BATTLES && at < battles => (*battle, *focus) = (at, MAPS_BATTLES),
            Some(ManagePage::Players { selected, kick }) if person.is_some() => (*selected, *kick) = (person, false),
            _ => return,
        }
        self.sounds.push("shell_select_change");
    }

    fn manage_battles(&self) -> usize {
        match self.manage_page() {
            Some(ManagePage::Maps { map, .. }) => self.manage.maps.get(*map).map_or(0, |map| map.battles.len()),
            _ => 0,
        }
    }

    /// After fresh lists: what was chosen stays chosen while it is there. A player who left takes
    /// the selection with him, and any question about him.
    pub fn settle_manage(&mut self) {
        let gone = match &self.manage.asked {
            Some(ManageRequest::Kick { connection, .. }) => !self.manage.people.iter().any(|person| person.connection == *connection),
            Some(ManageRequest::ShutDown) => self.manage.seen.is_empty(),
            Some(ManageRequest::Change { seen, .. }) => self.manage.pending || *seen != self.manage.seen,
            _ => false,
        };
        if gone && matches!(self.top(), Some(PauseScreenState::Confirm { kind: ConfirmKind::Manage, .. })) {
            self.stack.pop();
            self.manage.asked = None;
            self.sounds.push("shell_menu_cancel");
        }
        let (people, maps) = (&self.manage.people, &self.manage.maps);
        for screen in &mut self.stack {
            match screen {
                PauseScreenState::Manage(ManagePage::Players { selected, kick })
                    if !selected.is_some_and(|at| people.iter().any(|person| person.connection == at)) =>
                {
                    (*selected, *kick) = (None, false);
                }
                PauseScreenState::Manage(ManagePage::Maps { map, battle, .. }) => {
                    *map = (*map).min(maps.len().saturating_sub(1));
                    *battle = (*battle).min(maps.get(*map).map_or(0, |map| map.battles.len().saturating_sub(1)));
                }
                _ => {}
            }
        }
    }

    pub(super) fn manage_key(&mut self, code: &str, repeat: bool) -> bool {
        let press = matches!(code, "Enter" | "NumpadEnter" | "Space") && !repeat;
        let right = match code {
            "ArrowRight" | "KeyD" => Some(true),
            "ArrowLeft" | "KeyA" => Some(false),
            _ => None,
        };
        if !repeat && (code == "Backspace" || press && self.back_focused) {
            self.stack.pop();
            self.sounds.push("shell_menu_exit");
            return true;
        }
        let battles = self.manage_battles();
        let (maps, people) = (self.manage.maps.len(), self.manage.people.len());
        let at = self.manage_person().map(|chosen| chosen.connection)
            .and_then(|chosen| self.manage.people.iter().position(|person| person.connection == chosen));
        let Some(page) = self.manage_top() else { return false };
        let before = page.clone();
        match page {
            ManagePage::Overview { row } => {
                if press {
                    let row = *row;
                    self.press_manage_row(row);
                    return true;
                }
                let count = MANAGE_ROWS.len();
                match step(code) {
                    Some(true) => *row = (*row + 1) % count,
                    Some(false) => *row = (*row + count - 1) % count,
                    None => return false,
                }
            }
            ManagePage::Maps { map, battle, focus } => {
                if press {
                    match *focus {
                        MAPS_LIST => *focus = MAPS_BATTLES,
                        MAPS_BATTLES => *focus = MAPS_NOW,
                        MAPS_NOW => { self.press_manage_play(false); return true; }
                        _ => { self.press_manage_play(true); return true; }
                    }
                } else if let Some(right) = right {
                    *focus = if right { (*focus + 1).min(MAPS_NEXT) } else { focus.saturating_sub(1) };
                } else if let Some(down) = step(code) {
                    match *focus {
                        MAPS_LIST => {
                            let to = moved(*map, down, maps);
                            if to != *map { (*map, *battle) = (to, 0); }
                        }
                        MAPS_BATTLES if down && *battle + 1 >= battles => *focus = MAPS_NOW,
                        MAPS_BATTLES => *battle = moved(*battle, down, battles),
                        _ if !down => *focus = MAPS_BATTLES,
                        _ => {}
                    }
                } else if code == "Tab" {
                    *focus = (*focus + 1) % (MAPS_NEXT + 1);
                } else {
                    return false;
                }
            }
            ManagePage::Players { kick, .. } => {
                if press {
                    if *kick { self.press_manage_kick(); } else if at.is_some() { *kick = true; }
                } else if code == "Tab" {
                    *kick = !*kick && at.is_some();
                } else if let Some(right) = right {
                    *kick = right && at.is_some();
                } else if let Some(down) = step(code) {
                    let last = people.saturating_sub(1);
                    match at {
                        _ if *kick => { if !down { *kick = false; } }
                        Some(at) if down && at == last => *kick = true,
                        _ => { let to = at.map_or(0, |at| moved(at, down, last + 1)); self.choose_manage(0, to); return true; }
                    }
                } else {
                    return false;
                }
            }
        }
        if self.manage_top().is_some_and(|page| *page != before) {
            self.back_focused = false;
            self.sounds.push("shell_select_change");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, connection: u32, own: bool) -> ManagePerson {
        ManagePerson { id: id.into(), connection, name: "Same".into(), own, ..Default::default() }
    }

    fn menu() -> PauseMenu {
        let mut menu = PauseMenu::new();
        menu.show_manage = true;
        menu.open("key", 768.);
        menu.manage = ManageState {
            seen: "m1".into(),
            maps: vec![
                ManageMap { name: "A".into(), battles: vec![("CW".into(), "swbf1/a:rep:conquest".into()), ("GCW".into(), "swbf1/a:all:conquest".into())], ..Default::default() },
                ManageMap { name: "B".into(), battles: vec![("CTF".into(), "swbf2/b:cw:ctf".into())], ..Default::default() },
            ],
            people: vec![person("host", 1, true), person("x", 2, false), person("y", 3, false)],
            ..Default::default()
        };
        menu.stack.push(PauseScreenState::Manage(ManagePage::Overview { row: 0 }));
        menu
    }

    fn keys(menu: &mut PauseMenu, codes: &[&str]) {
        for code in codes {
            match menu.top() {
                Some(PauseScreenState::Manage(_)) => assert!(menu.manage_key(code, false), "{code}"),
                _ => panic!("not a manage page"),
            }
        }
    }

    #[test]
    fn a_map_change_is_asked_with_cancel_lit_and_names_the_battle_it_was_chosen_in() {
        let mut menu = menu();
        keys(&mut menu, &["ArrowDown", "ArrowDown", "ArrowDown", "Enter", "ArrowDown", "Enter", "Enter", "Enter"]);
        let request = menu.manage.asking.take().unwrap();
        assert_eq!(request, ManageRequest::Change { step: "play", entry: Some("swbf2/b:cw:ctf".into()), seen: "m1".into() });
        menu.confirm_manage(request.clone(), "PLAY B?".into());
        assert!(matches!(menu.top(), Some(PauseScreenState::Confirm { focused_button: 1, .. })));
        menu.answer_confirm(false, &std::collections::BTreeMap::new());
        assert!(menu.manage.requests.is_empty() && menu.manage.asked.is_none());
        menu.confirm_manage(request.clone(), "PLAY B?".into());
        menu.answer_confirm(true, &std::collections::BTreeMap::new());
        assert_eq!(menu.manage.requests, [request]);
    }

    #[test]
    fn a_question_about_an_ended_battle_or_a_player_who_left_closes() {
        let mut menu = menu();
        keys(&mut menu, &["Enter"]);
        let request = menu.manage.asking.take().unwrap();
        menu.confirm_manage(request, "SKIP?".into());
        menu.manage.pending = true;
        menu.settle_manage();
        assert!(matches!(menu.top(), Some(PauseScreenState::Manage(_))));
        assert!(!menu.manage.enabled(ManageRow::Skip) && menu.manage.enabled(ManageRow::ShutDown));

        menu.press_manage_row(4);
        assert!(!menu.can_kick());
        menu.choose_manage(0, 0);
        assert!(!menu.can_kick(), "not the host himself");
        menu.choose_manage(0, 1);
        menu.press_manage_kick();
        let request = menu.manage.asking.take().unwrap();
        assert_eq!(request, ManageRequest::Kick { id: "x".into(), connection: 2 });
        menu.confirm_manage(request, "KICK?".into());
        // He left and came back: another connection.
        menu.manage.people = vec![person("host", 1, true), person("x", 9, false), person("y", 3, false)];
        menu.settle_manage();
        assert!(matches!(menu.top(), Some(PauseScreenState::Manage(ManagePage::Players { selected: None, .. }))));
        assert!(!menu.can_kick());
    }

    #[test]
    fn losing_the_server_cancels_shutdown() {
        let mut menu = menu();
        keys(&mut menu, &["ArrowUp", "Enter"]);
        let request = menu.manage.asking.take().unwrap();
        assert_eq!(request, ManageRequest::ShutDown);
        menu.confirm_manage(request, "STOP?".into());
        assert!(matches!(menu.top(), Some(PauseScreenState::Confirm { focused_button: 1, .. })));
        menu.manage.seen.clear();
        menu.settle_manage();
        assert!(!menu.manage.enabled(ManageRow::ShutDown));
        assert!(menu.manage.asked.is_none() && menu.manage.requests.is_empty());
        assert!(matches!(menu.top(), Some(PauseScreenState::Manage(_))));
    }

    #[test]
    fn nothing_is_asked_twice_while_a_request_is_on_its_way() {
        let mut menu = menu();
        menu.manage.busy = true;
        for row in [0, 1, 2, 3, 5] {
            menu.press_manage_row(row);
        }
        assert!(menu.manage.asking.is_none() && menu.stack.len() == 2);
    }
}
