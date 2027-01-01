//! The map, mode and era picker with its playlist: one model for Instant
//! Action and Host a Server, laid out as the 2005 game's own launcher (Map,
//! Mode, Era, Playlist). Every map of a game is listed with every mode and era
//! it offers; a pair this build cannot play yet is shown and greyed, never
//! left out, and cannot be added. Each map keeps its own mode and era ticks
//! (all ticked at first, as in the game); ADD MAPS adds the ticked pairs the
//! map can play, one playlist entry each.
use crate::data::{ShellData, ShellMap};
use crate::launch::PlaylistEntry;
use bfe_family::GameFamily;
use std::collections::{BTreeMap, BTreeSet};

/// One mode of a map: its code, its name and help line in the game's words,
/// and the eras it is offered and playable in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickMode {
    pub code: String,
    pub label: String,
    pub help: String,
    /// The help is the mod's own line, even on a map that belongs to the library.
    pub authored_help: bool,
    /// Eras the game offers this mode in on this map.
    pub eras: Vec<String>,
    /// Of those, the eras this build plays it in.
    pub playable: Vec<String>,
}

/// One map of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickMap {
    pub family: GameFamily,
    pub id: String,
    /// The list's name (`"MOS EISLEY"`, `"NABOO: THEED"`).
    pub name: String,
    pub label_color: Option<[u8; 3]>,
    /// The description box's title (`"Tatooine: Mos Eisley"`) and line.
    pub title: String,
    pub line: String,
    /// Each era the map has: code and name.
    pub eras: Vec<(String, String)>,
    pub modes: Vec<PickMode>,
    /// The installed mod this map came from, by its record's own name; None for the game's maps.
    pub mod_name: Option<String>,
    /// The map's picture (a file of the player's prepared game), if any.
    pub picture: Option<String>,
}

impl PickMap {
    /// Whether this build plays `mode` in `era` on this map.
    pub fn plays(&self, era: &str, mode: &str) -> bool {
        self.modes.iter().any(|m| m.code == mode && m.playable.iter().any(|e| e == era))
    }

    /// Whether any battle of this map plays.
    pub fn any_playable(&self) -> bool {
        self.modes.iter().any(|m| !m.playable.is_empty())
    }

    /// Whether `mode` plays in any era of this map.
    pub fn mode_playable(&self, mode: &str) -> bool {
        self.modes.iter().any(|m| m.code == mode && !m.playable.is_empty())
    }

    /// Whether any mode plays in `era` on this map.
    pub fn era_playable(&self, era: &str) -> bool {
        self.modes.iter().any(|m| m.playable.iter().any(|e| e == era))
    }

    /// The playlist entry of a battle of this map.
    pub fn entry(&self, era: &str, mode: &str) -> PlaylistEntry {
        PlaylistEntry::with_family_and_mode(self.family, self.id.clone(), Some(era.to_string()), mode.to_string())
    }
}

fn era_label(era: &str) -> String {
    super::host::era_name(era).to_string()
}

/// Every map of `family` in the menus' data, as the picker lists it: the 2004
/// game's maps (conquest in each era they have), the 2005 game's (each mode
/// and era it has prepared, playable unless the preparation's mission list
/// says it does not play yet).
pub fn maps_of(data: &ShellData, family: GameFamily) -> Vec<PickMap> {
    picker_maps(data, family, false)
}

pub fn host_maps_of(data: &ShellData, family: GameFamily) -> Vec<PickMap> {
    picker_maps(data, family, true)
}

fn picker_maps(data: &ShellData, family: GameFamily, hosted: bool) -> Vec<PickMap> {
    data.maps
        .iter()
        .filter(|m| m.family == family && m.extracted != Some(false))
        .filter_map(|m| match family {
            GameFamily::Swbf1 => swbf1_map(m),
            GameFamily::Swbf2 => {
                let map = swbf2_map(data, m, hosted);
                (!map.modes.is_empty()).then_some(map)
            }
        })
        .map(|mut map| {
            map.picture = data.map_pictures.get(&format!("{}/{}", family.as_str(), map.id)).cloned();
            map
        })
        .collect()
}

// The 2004 game has no description of its maps; the box says what the map offers.
fn swbf1_line(eras: &[String]) -> String {
    let names: Vec<String> = eras.iter().map(|e| format!("the {}", era_label(e).to_lowercase().split(' ').map(capital).collect::<Vec<_>>().join(" "))).collect();
    format!("Conquest in {}.", names.join(" and "))
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn swbf1_map(map: &ShellMap) -> Option<PickMap> {
    let eras: Vec<String> = map.playable_eras().into_iter().map(str::to_string).collect();
    if eras.is_empty() {
        return None;
    }
    Some(PickMap {
        family: GameFamily::Swbf1,
        id: map.id.clone(),
        name: map.name.to_uppercase(),
        label_color: None,
        title: map.name.clone(),
        line: swbf1_line(&eras),
        eras: eras.iter().map(|e| (e.clone(), era_label(e))).collect(),
        modes: vec![PickMode {
            code: bfe_family::DEFAULT_MODE.to_string(),
            label: "CONQUEST".to_string(),
            help: String::new(),
            authored_help: false,
            eras: eras.clone(),
            playable: eras,
        }],
        mod_name: map.mod_name.clone(),
        picture: None,
    })
}

fn swbf2_map(data: &ShellData, map: &ShellMap, hosted: bool) -> PickMap {
    let available = if hosted { &data.later_online } else { &data.later_playable };
    let mut modes: Vec<PickMode> = Vec::new();
    let mut eras = Vec::new();
    for (era, info) in &map.eras {
        eras.push((era.clone(), info.label.clone().unwrap_or_else(|| era_label(era))));
        for mode in &info.modes {
            let id = format!("swbf2/{}:{era}:{}", map.id, mode.code);
            let plays = available.as_ref().map_or_else(
                || (!hosted || data.later_playable.is_none()) && !bfe_family::swbf2::mission_on_hold(&id),
                |set| set.contains(&id),
            );
            // Unavailable local missions can remain grey. Never offer an
            // offline battle for hosting, or an online-only one locally.
            if !plays && (hosted || data.later_online.as_ref().is_some_and(|set| set.contains(&id))) {
                continue;
            }
            let at = match modes.iter().position(|m| m.code == mode.code) {
                Some(at) => at,
                None => {
                    let mission = data.later_texts.mission_help.get(&id);
                    let help = mission.or_else(|| data.later_texts.modes.get(&mode.code).map(|(_, line)| line))
                        .cloned().unwrap_or_default();
                    modes.push(PickMode {
                        code: mode.code.clone(),
                        label: super::host::swbf2_mode_name(&mode.code, Some(&mode.label)),
                        help,
                        authored_help: mission.is_some() || data.later_texts.mod_modes.contains(&mode.code),
                        eras: Vec::new(),
                        playable: Vec::new(),
                    });
                    modes.len() - 1
                }
            };
            modes[at].eras.push(era.clone());
            if plays {
                modes[at].playable.push(era.clone());
            }
        }
    }
    eras.retain(|(era, _)| modes.iter().any(|mode| mode.eras.contains(era)));
    // The game's own order of its modes, followed by extended patch/mod modes.
    modes.sort_by(|a, b| {
        let rank = |code: &str| match code {
            "con" => 0,
            "ctf" => 1,
            "1flag" => 2,
            "ass" | "eli" => 3,
            "hunt" => 4,
            "xl" => 5,
            "c" => 6,
            "siege" | "seige" => 7,
            _ => 8,
        };
        rank(&a.code).cmp(&rank(&b.code)).then(a.label.cmp(&b.label)).then(a.code.cmp(&b.code))
    });
    let (mut title, line) = data.later_texts.maps.get(&map.id).cloned().unwrap_or_else(|| (map.name.clone(), String::new()));
    if title.trim().is_empty() {
        title = map.name.clone();
    }
    // v1.3 clears authored channels with custom colours off. The isModLevel
    // orange fallback applies to each missing channel in either menu.
    let label_color = data.later_texts.map_colors.get(&map.id)
        .and_then(|colors| if hosted { colors.hosted } else { colors.instant })
        .map(|color| {
            let mut rgb = if color.mod_level { [255, 128, 0] } else { [255; 3] };
            if data.later_texts.custom_map_color {
                for (channel, value) in rgb.iter_mut().zip(color.rgb) {
                    *channel = value.unwrap_or(*channel);
                }
            }
            rgb
        });
    PickMap {
        family: GameFamily::Swbf2, id: map.id.clone(), name: map.name.to_uppercase(),
        label_color,
        title, line, eras, modes, mod_name: map.mod_name.clone(), picture: None,
    }
}

/// What the picker shows and which ticks each map keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickerState {
    /// The game whose maps are listed.
    pub family: GameFamily,
    /// The highlighted map.
    pub map: usize,
    /// SELECT ALL: every map of the list is highlighted.
    pub all: bool,
    /// Per map (`"<family>/<id>"`, or `"*"` for SELECT ALL), the modes and eras
    /// the player unticked (everything is ticked at first).
    pub unticked: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>,
    /// The highlighted playlist row.
    pub entry: usize,
    /// A mode whose help line the description box shows (hovered or clicked).
    pub help_mode: Option<String>,
}

impl PickerState {
    fn key(&self, map: Option<&PickMap>) -> String {
        match (self.all, map) {
            (false, Some(m)) => format!("{}/{}", m.family.as_str(), m.id),
            _ => "*".to_string(),
        }
    }

    /// The modes the MODE panel lists: the highlighted map's, or under SELECT
    /// ALL every mode of the list's maps.
    pub fn modes(&self, maps: &[PickMap]) -> Vec<PickMode> {
        if self.all {
            let mut out: Vec<PickMode> = Vec::new();
            for mode in maps.iter().flat_map(|m| m.modes.iter()) {
                match out.iter_mut().find(|o| o.code == mode.code) {
                    Some(o) => {
                        for era in &mode.eras {
                            if !o.eras.contains(era) {
                                o.eras.push(era.clone());
                            }
                        }
                        for era in &mode.playable {
                            if !o.playable.contains(era) {
                                o.playable.push(era.clone());
                            }
                        }
                    }
                    None => out.push(mode.clone()),
                }
            }
            return out;
        }
        maps.get(self.map).map(|m| m.modes.clone()).unwrap_or_default()
    }

    /// The eras the ERA panel lists (code, name, playable).
    pub fn eras(&self, maps: &[PickMap]) -> Vec<(String, String, bool)> {
        let shown: Vec<&PickMap> = if self.all { maps.iter().collect() } else { maps.get(self.map).into_iter().collect() };
        let mut out: Vec<(String, String, bool)> = Vec::new();
        for map in shown {
            for (code, label) in &map.eras {
                let playable = map.era_playable(code);
                match out.iter_mut().find(|o| o.0 == *code) {
                    Some(o) => o.2 |= playable,
                    None => out.push((code.clone(), label.clone(), playable)),
                }
            }
        }
        out.sort_by(|a, b| {
            let rank = |code: &str| match code {
                "cw" => 0,
                "gcw" => 1,
                _ => 2,
            };
            rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0))
        });
        out
    }

    /// Whether a mode (by code) is ticked for what is highlighted.
    pub fn mode_ticked(&self, maps: &[PickMap], code: &str) -> bool {
        let key = self.key(maps.get(self.map));
        !self.unticked.get(&key).is_some_and(|(modes, _)| modes.contains(code))
    }

    /// Whether an era is ticked for what is highlighted.
    pub fn era_ticked(&self, maps: &[PickMap], code: &str) -> bool {
        let key = self.key(maps.get(self.map));
        !self.unticked.get(&key).is_some_and(|(_, eras)| eras.contains(code))
    }

    /// Ticks or unticks a mode; a mode that cannot play stays unticked.
    pub fn toggle_mode(&mut self, maps: &[PickMap], code: &str) {
        let key = self.key(maps.get(self.map));
        let set = &mut self.unticked.entry(key).or_default().0;
        if !set.remove(code) {
            set.insert(code.to_string());
        }
    }

    /// Ticks or unticks an era.
    pub fn toggle_era(&mut self, maps: &[PickMap], code: &str) {
        let key = self.key(maps.get(self.map));
        let set = &mut self.unticked.entry(key).or_default().1;
        if !set.remove(code) {
            set.insert(code.to_string());
        }
    }

    /// The battles ADD MAPS adds: for the highlighted map (or every map under
    /// SELECT ALL), each ticked mode in each ticked era that the map plays.
    pub fn battles(&self, maps: &[PickMap]) -> Vec<PlaylistEntry> {
        let shown: Vec<&PickMap> = if self.all { maps.iter().collect() } else { maps.get(self.map).into_iter().collect() };
        let mut out = Vec::new();
        for map in shown {
            for mode in &map.modes {
                if !self.mode_ticked(maps, &mode.code) {
                    continue;
                }
                for era in &mode.playable {
                    if self.era_ticked(maps, era) {
                        out.push(map.entry(era, &mode.code));
                    }
                }
            }
        }
        out
    }
}

/// The picture the description box shows: the highlighted map's (none while
/// every map is highlighted).
pub fn picture(state: &PickerState, maps: &[PickMap]) -> Option<String> {
    if state.all {
        return None;
    }
    maps.get(state.map).and_then(|m| m.picture.clone())
}

/// The first matching mode supplies the help under SELECT ALL, just as in the mode list.
/// An empty help line leaves the highlighted map's own description on screen.
pub fn described_mode<'a>(state: &PickerState, maps: &'a [PickMap]) -> Option<&'a PickMode> {
    let code = state.help_mode.as_ref()?;
    let shown = if state.all { maps } else { std::slice::from_ref(maps.get(state.map)?) };
    shown.iter().flat_map(|m| &m.modes).find(|m| &m.code == code).filter(|m| !m.help.is_empty())
}

/// The help line the description box shows: a chosen mode's, else the map's.
pub fn description(state: &PickerState, maps: &[PickMap]) -> (String, String) {
    if let Some(mode) = described_mode(state, maps) {
        return (mode.label.clone(), mode.help.clone());
    }
    if state.all {
        return ("ALL MAPS".to_string(), format!("{} maps highlighted: ADD MAPS adds each one's ticked battles.", maps.len()));
    }
    maps.get(state.map).map(|m| (m.title.clone(), m.line.clone())).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{MapEraInfo, MapMode, ShellMap};

    fn later(id: &str, missions: &[(&str, &str)]) -> ShellMap {
        let mut eras: BTreeMap<String, MapEraInfo> = BTreeMap::new();
        for (era, mode) in missions {
            let info = eras.entry(era.to_string()).or_insert_with(|| MapEraInfo { extracted: Some(true), label: Some(era.to_uppercase()), ..MapEraInfo::default() });
            info.modes.push(MapMode { code: mode.to_string(), label: mode.to_uppercase() });
        }
        ShellMap {
            family: GameFamily::Swbf2,
            id: id.into(),
            name: format!("Isle {id}"),
            title_resolved: true,
            name_key: None,
            extracted: Some(true),
            eras,
            fly: None,
            load: None,
            mod_id: None,
            mod_name: None,
            mod_authors: Vec::new(),
        }
    }

    fn data(playable: Option<&[&str]>) -> ShellData {
        let mut data = ShellData {
            maps: vec![later("dune7", &[("cw", "con"), ("gcw", "con"), ("gcw", "ctf")]), later("void3", &[("cw", "ass")])],
            ..ShellData::default()
        };
        data.later_playable = playable.map(|ids| ids.iter().map(|s| s.to_string()).collect());
        data.later_texts.maps.insert("dune7".into(), ("Sand: Dune Seven".into(), "A dry place.".into()));
        data.later_texts.modes.insert("ctf".into(), ("Flags".into(), "Carry the flag home.".into()));
        data
    }

    #[test]
    fn an_addon_can_describe_the_same_mode_differently_on_each_map() {
        let mut data = data(None);
        let maps = [later("bay", &[("cw", "con")]), later("hill", &[("cw", "con")])];
        data.later_texts.modes.insert("con".into(), ("Conquête".into(), "Défendre".into()));
        data.later_texts.mission_help.insert("swbf2/bay:cw:con".into(), "Défendre le port".into());
        data.later_texts.mission_help.insert("swbf2/hill:cw:con".into(), "Tenir la crête".into());
        assert_eq!(swbf2_map(&data, &maps[0], false).modes[0].help, "Défendre le port");
        assert_eq!(swbf2_map(&data, &maps[1], false).modes[0].help, "Tenir la crête");
    }

    #[test]
    fn host_and_instant_action_only_add_their_own_missions() {
        let mut data = data(Some(&["swbf2/dune7:cw:con", "swbf2/void3:cw:ass"]));
        assert!(host_maps_of(&data, GameFamily::Swbf2).is_empty(), "an IA catalog cannot authorize hosting");
        data.later_online = Some(["swbf2/dune7:gcw:ctf".into()].into());
        let local = maps_of(&data, GameFamily::Swbf2);
        assert_eq!(local.len(), 2);
        assert_eq!(local[0].modes.len(), 1);
        assert!(local[0].plays("cw", "con"));
        let hosted = host_maps_of(&data, GameFamily::Swbf2);
        assert_eq!(hosted.len(), 1);
        assert_eq!(hosted[0].modes.len(), 1);
        assert_eq!(hosted[0].eras.len(), 1);
        assert!(hosted[0].plays("gcw", "ctf"));
        assert!(!hosted[0].plays("cw", "con"));
    }

    #[test]
    fn split_world_missions_with_the_same_title_keep_their_map_ids() {
        let campaign = "swbf2/spa2:cw:c";
        let assault = "swbf2/spa2c:cw:ass";
        let mut data = data(Some(&[campaign, assault]));
        data.later_online = Some([assault.into()].into());
        data.maps = vec![later("spa2", &[("cw", "c")]), later("spa2c", &[("cw", "ass")])];
        for map in &mut data.maps {
            map.name = "Space Coruscant".into();
        }
        let state = PickerState { family: GameFamily::Swbf2, all: true, ..PickerState::default() };
        let ids = |maps: Vec<PickMap>| state.battles(&maps).iter()
            .map(PlaylistEntry::format_prefixed).collect::<Vec<_>>();
        assert_eq!(ids(maps_of(&data, GameFamily::Swbf2)), [campaign, assault]);
        assert_eq!(ids(host_maps_of(&data, GameFamily::Swbf2)), [assault]);
    }

    #[test]
    fn every_offered_battle_is_listed_and_only_the_playable_ones_are_added() {
        let data = data(Some(&["swbf2/dune7:cw:con", "swbf2/dune7:gcw:ctf"]));
        let maps = maps_of(&data, GameFamily::Swbf2);
        assert_eq!(maps.len(), 2);
        let dune = &maps[0];
        assert_eq!(dune.modes.iter().map(|m| (m.code.as_str(), m.eras.len(), m.playable.len())).collect::<Vec<_>>(), [("con", 2, 1), ("ctf", 1, 1)]);
        assert!(dune.plays("cw", "con") && !dune.plays("gcw", "con") && dune.plays("gcw", "ctf"));
        assert!(!maps[1].any_playable(), "a map none of whose battles plays is listed, greyed");
        assert_eq!((dune.title.as_str(), dune.line.as_str()), ("Sand: Dune Seven", "A dry place."));
        assert_eq!(dune.picture, None);
        let mut pictured = data.clone();
        pictured.map_pictures.insert("swbf2/dune7".into(), "/c/dune7.png".into());
        pictured.map_pictures.insert("swbf1/dune7".into(), "/c/other.png".into());
        let maps_pictured = maps_of(&pictured, GameFamily::Swbf2);
        let state = PickerState { family: GameFamily::Swbf2, ..PickerState::default() };
        assert_eq!(picture(&state, &maps_pictured).as_deref(), Some("/c/dune7.png"), "the picture of its own game");
        assert_eq!(picture(&PickerState { all: true, ..state }, &maps_pictured), None);

        let mut state = PickerState { family: GameFamily::Swbf2, ..PickerState::default() };
        let added: Vec<String> = state.battles(&maps).iter().map(PlaylistEntry::format_prefixed).collect();
        assert_eq!(added, ["swbf2/dune7:cw:con", "swbf2/dune7:gcw:ctf"]);
        state.toggle_era(&maps, "gcw");
        assert_eq!(state.battles(&maps).len(), 1, "an unticked era is not added");
        assert!(!state.era_ticked(&maps, "gcw"));
        state.map = 1;
        assert!(state.era_ticked(&maps, "gcw"), "each map keeps its own ticks");
        assert!(state.battles(&maps).is_empty());
    }

    // A mod's map carries the mod's own name from its installed record, so the
    // picker can tell it from a stock map (and from another mod's); a stock
    // map a mod only extends keeps no name, as `add_mod_maps` leaves it.
    #[test]
    fn a_mod_map_carries_its_mods_own_name_and_a_stock_map_none() {
        let mut data = data(None);
        data.maps[0].mod_id = Some("pack".into());
        data.maps[0].mod_name = Some("Invented Conversion Pack".into());
        let maps = maps_of(&data, GameFamily::Swbf2);
        assert_eq!(maps[0].mod_name.as_deref(), Some("Invented Conversion Pack"));
        assert_eq!(maps[1].mod_name, None);
    }

    #[test]
    fn a_2004_map_says_what_it_offers() {
        assert_eq!(swbf1_line(&["cw".into(), "gcw".into()]), "Conquest in the Clone Wars and the Galactic Civil War.");
        assert_eq!(swbf1_line(&["gcw".into()]), "Conquest in the Galactic Civil War.");
    }

    #[test]
    fn without_a_mission_list_every_prepared_battle_plays() {
        let maps = maps_of(&data(None), GameFamily::Swbf2);
        assert!(maps.iter().all(|m| m.modes.iter().all(|mode| mode.eras == mode.playable)));
    }

    #[test]
    fn select_all_lists_every_mode_and_adds_each_maps_ticked_battles() {
        let maps = maps_of(&data(None), GameFamily::Swbf2);
        let mut state = PickerState { family: GameFamily::Swbf2, all: true, ..PickerState::default() };
        assert_eq!(state.modes(&maps).iter().map(|m| m.code.as_str()).collect::<Vec<_>>(), ["con", "ctf", "ass"]);
        assert_eq!(state.battles(&maps).len(), 4);
        state.toggle_mode(&maps, "con");
        assert_eq!(state.battles(&maps).iter().map(|e| e.mode.as_str()).collect::<Vec<_>>(), ["ctf", "ass"]);
        assert_eq!(description(&state, &maps).0, "ALL MAPS");
        state.all = false;
        state.help_mode = Some("ctf".into());
        assert_eq!(description(&state, &maps), ("CTF".to_string(), "Carry the flag home.".to_string()));
    }

    #[test]
    fn blank_map_title_in_text_table_falls_back_to_map_name() {
        let mut d = data(None);
        d.later_texts.maps.insert("dune7".into(), (String::new(), "Outpost description.".into()));
        let maps = maps_of(&d, GameFamily::Swbf2);
        assert_eq!(maps[0].title, "Isle dune7");
        assert_eq!(maps[0].line, "Outpost description.");
    }
}
