//! Instant Action on the shared battle picker (`picker`) and settings pages
//! (`match_pages`): the 2005 game's Instant Action layout (Map, Mode, Era,
//! Playlist, and Global, Hero and one page per mode down the left) for both
//! games, the same component as Host a Server without its Host page and its
//! connection panel. The playlist is `ShellApp::ia_entries`, kept between
//! sessions as before; LAUNCH plays it with the Global page's AI.

use super::match_pages::{self, Page};
use super::picker::{self, PickMap, PickerState};
use super::{host, ShellApp};
use crate::launch::{BattleAi, GameFamily, PlaylistEntry, MAX_PLAYLIST};

/// The picker's state, the page shown and the Global page's values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IaSetup {
    pub picker: PickerState,
    /// The settings page shown in place of the picker (None: the picker).
    pub page: Option<Page>,
    /// The settings pages' values by control id; a control left alone keeps
    /// the game's starting value. Map Playlist is `ShellApp::ia_random`.
    pub settings: match_pages::Values,
    /// Why the last action did nothing, in a sentence.
    pub error: Option<String>,
}

/// Unit counts chosen on a 2005 mode page and limits changed from that mode's defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModeRules {
    pub units_per_team: Option<u32>,
    pub time_limit_minutes: Option<u32>,
    pub score_limit: Option<u32>,
    pub reinforcement_percent: Option<u32>,
}

/// The rules of a battle of `mode` from the settings pages' `values`.
pub fn mode_rules(values: &match_pages::Values, mode: &str) -> ModeRules {
    let changed = |id: &str| {
        let control = match_pages::control(id)?;
        values.get(id)?;
        let value = match_pages::value(values, id);
        // A mode's unit count overrides Global even when the player chose 16.
        (match_pages::follows(id).is_some() || value != control.start).then_some(value.max(0) as u32)
    };
    match mode {
        "con" | "conquest" => ModeRules {
            units_per_team: changed("conAiUnits"),
            time_limit_minutes: changed("conTimer"),
            reinforcement_percent: changed("conReinforcements"),
            ..ModeRules::default()
        },
        "ctf" | "1flag" => ModeRules {
            units_per_team: changed("ctfAiUnits"),
            score_limit: changed("ctfScore"),
            time_limit_minutes: changed("ctfTimer"),
            ..ModeRules::default()
        },
        "ass" => ModeRules { units_per_team: changed("assAiUnits"), score_limit: changed("assScore"), ..ModeRules::default() },
        "hunt" => ModeRules { time_limit_minutes: changed("huntTimer"), score_limit: changed("huntScore"), ..ModeRules::default() },
        _ => ModeRules::default(),
    }
}

/// What the player did on the Instant Action screen.
#[derive(Clone, Debug, PartialEq)]
pub enum IaControl {
    /// The n-th game of [`ShellApp::ia_game_picker_options`].
    Game(usize),
    Map(usize),
    SelectAll,
    Mode(usize),
    Era(usize),
    AddMaps,
    Entry(usize),
    Remove,
    RemoveAll,
    Shuffle,
    Move(isize),
    /// The n-th ready-made list (`host::ReadyMade::ALL`).
    Ready(usize),
    /// A settings page by its place in [`ShellApp::ia_pages`]; None: the picker.
    Page(Option<usize>),
    /// A control of the page shown, by id, set to a value.
    Setting(String, i32),
    Back,
    Launch,
}

impl ShellApp {
    /// The pages of Instant Action's left column: the game's, without Host.
    pub fn ia_pages() -> Vec<Page> {
        Page::of(false)
    }

    /// The maps the picker lists: every map of the game it shows.
    pub fn ia_maps(&self) -> Vec<PickMap> {
        picker::maps_of(&self.data, self.ia_setup.picker.family)
    }

    /// A control's value as the page shows it (Map Playlist follows the
    /// playlist's order).
    pub fn ia_setting(&self, id: &str) -> i32 {
        if id == "mapOrder" {
            return i32::from(self.ia_random);
        }
        match_pages::value(&self.ia_setup.settings, id)
    }

    /// The Global page's AI as a battle takes it: No AI turns the AI off, the
    /// game's starting 16 keeps each mission's own count.
    pub fn ia_battle_ai(&self) -> BattleAi {
        let units = self.ia_setting("aiUnits").max(0) as u32;
        let mode = match (units, self.ia_setting("aiType")) {
            (0, _) => "off",
            (_, 1) => "classic",
            _ => "enhanced",
        };
        BattleAi {
            mode: mode.into(),
            difficulty: if self.ia_setting("aiDifficulty") == 1 { "hard" } else { "medium" }.into(),
            units_per_team: (units != 0 && units != 16).then_some(units),
            rules: self.ia_setup.settings.clone(),
        }
    }

    /// A battle's map as the menus name it ("CORUSCANT"), for a sentence about it.
    pub fn battle_title(&self, family: GameFamily, map: &str) -> String {
        self.data
            .maps
            .iter()
            .find(|m| m.family == family && m.id == map)
            .map(|m| m.name.clone())
            .or_else(|| match family {
                GameFamily::Swbf2 => bfe_family::swbf2::map_title(map).map(str::to_ascii_uppercase),
                GameFamily::Swbf1 => bfe_family::swbf1::map_title(map).map(str::to_ascii_uppercase),
            })
            .unwrap_or_else(|| map.to_ascii_uppercase())
    }

    /// What the player reads when an Instant Action battle is one this version does not play
    /// (its game is not available here, or it has no loading screen): the map by name and
    /// that it cannot be played yet. A battle that stops while it loads is another matter and
    /// says so in other words (the client's `battle_fault`).
    pub fn cannot_play_message(&self, family: GameFamily, map: &str) -> String {
        let name = self.battle_title(family, map);
        format!("{name} cannot be played yet in this version. Choose another battle.")
    }

    /// Complete a deferred Host opening against the whole list. A late first read alone
    /// must not edit either saved playlist while the player is elsewhere.
    pub fn finish_mod_read(&mut self) {
        if std::mem::take(&mut self.mod_maps_pending) && self.stack.contains(&super::ScreenId::HostDialog) {
            self.prepare_host_playlist();
        }
        self.ia_setup_settle();
    }

    /// A disabled map, era or mode must also leave any saved playlist.
    pub fn settle_mod_maps(&mut self) {
        // The background comparison for this list may still be running.
        self.remade_maps.clear();
        let (first, second) = self.ia_offers();
        self.ia_entries.retain(|entry| first.contains(entry) || second.contains(entry));
        self.finish_mod_read();
        let (first, second) = self.host_offers();
        self.host_config.playlist.retain(|entry| {
            first.iter().chain(&second).any(|battle| host::same_mission(entry, battle))
        });
        let maps = self.host_maps().len();
        let picker = &mut self.host_form.picker;
        picker.map = picker.map.min(maps.saturating_sub(1));
        picker.entry = picker.entry.min(self.host_config.playlist.len().saturating_sub(1));
    }

    /// Keeps the picker on a game the player has prepared and its cursors in range.
    pub fn ia_setup_settle(&mut self) {
        let offered = self.ia_game_picker_options();
        if !offered.iter().any(|(family, _)| *family == self.ia_setup.picker.family) {
            if let Some((family, _)) = offered.first() {
                self.ia_setup.picker.family = *family;
                self.ia_setup.picker.map = 0;
                self.ia_setup.picker.all = false;
            }
        }
        let maps = self.ia_maps().len();
        if self.ia_setup.picker.map >= maps {
            self.ia_setup.picker.map = maps.saturating_sub(1);
        }
        if self.ia_setup.picker.entry >= self.ia_entries.len() {
            self.ia_setup.picker.entry = self.ia_entries.len().saturating_sub(1);
        }
    }

    /// Every battle the player can play, of each game.
    fn ia_offers(&self) -> (Vec<PlaylistEntry>, Vec<PlaylistEntry>) {
        let prepared = self.data.prepared_games();
        let of = |family: GameFamily, has: bool| {
            if has {
                host::playable_battles(&picker::maps_of(&self.data, family))
            } else {
                Vec::new()
            }
        };
        (of(GameFamily::Swbf1, prepared[0]), of(GameFamily::Swbf2, prepared[1]))
    }

    /// Applies one action of the Instant Action screen.
    pub fn ia_control(&mut self, control: IaControl) {
        self.ia_setup.error = None;
        match control {
            IaControl::Game(index) => {
                if let Some((family, _)) = self.ia_game_picker_options().get(index).copied() {
                    let picker = &mut self.ia_setup.picker;
                    if picker.family != family {
                        picker.family = family;
                        picker.map = 0;
                        picker.all = false;
                        picker.help_mode = None;
                    }
                }
            }
            IaControl::Map(index) => {
                let picker = &mut self.ia_setup.picker;
                picker.map = index;
                picker.all = false;
                picker.help_mode = None;
            }
            IaControl::SelectAll => {
                self.ia_setup.picker.all = !self.ia_setup.picker.all;
                self.ia_setup.picker.help_mode = None;
            }
            IaControl::Mode(index) => {
                let maps = self.ia_maps();
                if let Some(mode) = self.ia_setup.picker.modes(&maps).get(index).cloned() {
                    self.ia_setup.picker.help_mode = Some(mode.code.clone());
                    if !mode.playable.is_empty() {
                        self.ia_setup.picker.toggle_mode(&maps, &mode.code);
                    }
                }
            }
            IaControl::Era(index) => {
                let maps = self.ia_maps();
                if let Some((code, _, true)) = self.ia_setup.picker.eras(&maps).get(index).cloned() {
                    self.ia_setup.picker.toggle_era(&maps, &code);
                }
            }
            IaControl::AddMaps => {
                let maps = self.ia_maps();
                let mut battles = self.ia_setup.picker.battles(&maps);
                battles.retain(|b| !self.ia_entries.contains(b));
                if battles.is_empty() {
                    self.ia_setup.error = Some("Tick a mode and an era this map can play.".into());
                    self.sound_queue.push("shell_menu_error");
                } else {
                    let room = MAX_PLAYLIST.saturating_sub(self.ia_entries.len());
                    self.ia_entries.extend(battles.into_iter().take(room));
                    self.ia_setup.picker.entry = self.ia_entries.len().saturating_sub(1);
                    self.sound_queue.push("shell_select_change");
                }
            }
            IaControl::Entry(index) => self.ia_setup.picker.entry = index,
            IaControl::Remove => {
                let at = self.ia_setup.picker.entry;
                if at < self.ia_entries.len() {
                    self.ia_entries.remove(at);
                    self.ia_setup.picker.entry = at.min(self.ia_entries.len().saturating_sub(1));
                    self.sound_queue.push("shell_select_change");
                }
            }
            IaControl::RemoveAll => {
                self.ia_entries.clear();
                self.ia_setup.picker.entry = 0;
            }
            IaControl::Shuffle => {
                self.shuffle_ia(moment_random());
            }
            IaControl::Move(delta) => {
                self.ia_setup.picker.entry = host::move_entry(&mut self.ia_entries, self.ia_setup.picker.entry, delta);
            }
            IaControl::Ready(index) => {
                let (swbf1, swbf2) = self.ia_offers();
                let list = host::ReadyMade::ALL.get(index).map(|ready| ready.build(&swbf1, &swbf2)).unwrap_or_default();
                if list.is_empty() {
                    self.ia_setup.error = Some("That list needs maps you have not prepared yet.".into());
                } else {
                    self.ia_entries = list.into_iter().take(MAX_PLAYLIST).collect();
                    self.ia_setup.picker.entry = 0;
                }
            }
            IaControl::Page(page) => {
                self.ia_setup.page = page.and_then(|i| Self::ia_pages().get(i).copied());
                self.sound_queue.push("shell_select_change");
            }
            IaControl::Setting(id, value) => {
                if match_pages::control(&id).is_some_and(|c| c.wired) {
                    if id == "mapOrder" {
                        self.ia_random = value != 0;
                    } else {
                        match_pages::set(&mut self.ia_setup.settings, &id, value);
                    }
                }
            }
            IaControl::Back => {
                if self.ia_setup.page.is_some() {
                    self.ia_control(IaControl::Page(None));
                } else {
                    self.back();
                }
            }
            IaControl::Launch => {
                if self.ia_entries.is_empty() {
                    self.ia_setup.error = Some("Add at least one map to the playlist.".into());
                    self.sound_queue.push("shell_menu_error");
                    return;
                }
                if self.data.later_playable.as_ref().is_some_and(|local| {
                    self.ia_entries.iter().any(|entry| {
                        entry.family == GameFamily::Swbf2 && entry.era.is_some() && !local.contains(&entry.format_prefixed())
                    })
                }) {
                    self.ia_setup.error = Some("The playlist includes a battle unavailable for Instant Action.".into());
                    self.sound_queue.push("shell_menu_error");
                    return;
                }
                // RANDOM ORDER shuffles with a seed of this moment.
                self.ia_launch(moment_random());
            }
        }
    }

    /// SHUFFLE beside the playlist: the same entries, repeats included, in a
    /// new order the player sees before LAUNCH. Fewer than two entries have
    /// no other order, so nothing happens then.
    pub(crate) fn shuffle_ia(&mut self, random: impl FnMut() -> f64) {
        if self.ia_entries.len() < 2 {
            return;
        }
        self.ia_entries = crate::launch::shuffle(&self.ia_entries, random);
        self.sound_queue.push("shell_select_change");
    }

    /// A key on the Instant Action screen: Escape goes back (a settings page
    /// to the picker first), Enter launches, the arrows walk the maps, Space
    /// adds the highlighted map's ticked battles and S shuffles the playlist.
    pub fn ia_setup_key(&mut self, key: &str) {
        match key {
            "Escape" => self.ia_control(IaControl::Back),
            "Enter" => self.ia_control(IaControl::Launch),
            " " => self.ia_control(IaControl::AddMaps),
            "s" | "S" if self.ia_setup.page.is_none() => self.ia_control(IaControl::Shuffle),
            "ArrowUp" | "ArrowDown" => {
                let last = self.ia_maps().len().saturating_sub(1);
                let map = self.ia_setup.picker.map;
                let next = if key == "ArrowUp" { map.saturating_sub(1) } else { (map + 1).min(last) };
                if next != map {
                    self.ia_control(IaControl::Map(next));
                    self.sound_queue.push("shell_select_change");
                }
            }
            _ => {}
        }
    }
}

/// A `[0, 1)` random source seeded by this moment, as LAUNCH in random order uses.
fn moment_random() -> impl FnMut() -> f64 {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x1234_5678, |since| since.subsec_nanos());
    move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / 16_777_216.0
    }
}
