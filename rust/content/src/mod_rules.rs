//! A mod's user scripts read as class rules (docs/mods-internals.md): `skins/<mod>/rules.json`,
//! written by tools/zero_mod_skins.py, composed for one mission with the choices the overlay
//! wrote to `mod-options.json`, mod after mod in the order it composed them (the later wins).
//! Two compositions, apart: the look ([`read`]), with every choice, drawn by the client only;
//! and the play ([`PlayRules`]), of the mods composed as the server's with the server's own
//! choices alone, a player's at their defaults, taken by the battle's admission on the server
//! and every client alike and named in the 2005 fingerprint. Without those files nothing here
//! changes a battle.

use crate::files::Files;
use crate::value::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub mod battle;

/// The composed options file (`mods_overlay::COMPOSED_OPTIONS_FILE`).
pub const OPTIONS_FILE: &str = "/mod-options.json";

/// Whether `path` (with or without its leading `/`) is the options file or a mod's class rules
/// and their files: what a battle reads only through [`read`] and [`PlayRules::read`].
pub fn rules_path(path: &str) -> bool {
    let path = path.trim_start_matches('/');
    path == OPTIONS_FILE.trim_start_matches('/') || path.strip_prefix(SKINS_DIR).is_some_and(|rest| rest.starts_with('/'))
}
/// The folder holding each mod's rules, bodies and pictures.
pub const SKINS_DIR: &str = "skins";
const SCHEMA: f64 = 1.0;

/// What a rule does here (rules.json names it for each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Drawn by the client.
    Look,
    /// Taken by the battle's admission, for a server's choice.
    Play,
    /// A look while it names the class's own skeleton, else the class keeps its look.
    Skeleton,
    /// Nothing drawn differs.
    Ignored,
    /// Not drawn here: the class keeps its prepared look.
    Unsupported,
}

impl Status {
    fn parse(text: Option<&str>) -> Status {
        match text {
            Some("look") => Status::Look,
            Some("play") => Status::Play,
            Some("skeleton") => Status::Skeleton,
            Some("ignored") => Status::Ignored,
            _ => Status::Unsupported,
        }
    }
}

/// One look rule that holds: a class's property, its value and the mod folder it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// The property, in lower case (`geometryname`, `overridetexture`, ...).
    pub property: String,
    pub value: String,
    /// Optional ID of the exact body or sheet selected by this replay.
    pub asset: Option<String>,
    pub status: Status,
    /// `skins/<mod>`: where the bodies and pictures the rule names are.
    pub dir: String,
}

/// One mod's look rules for one mission.
#[derive(Debug, Default)]
pub struct ModRules {
    pub dir: String,
    /// (class, property), both lower case: the value and what it does. Never a play rule.
    pub rules: Composed,
    /// A body's file by model name (lower case), under `dir`.
    pub actors: BTreeMap<String, String>,
    /// A picture's file by name (lower case), under `dir`.
    pub textures: BTreeMap<String, String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('.') && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Whether a file a mod's rules name stays in the mod's folder: a relative path of plain names
/// (letters, digits, `-`, `_`, `.`), none of them `.` or `..`.
fn safe_rel(path: &str) -> bool {
    path.len() <= 255
        && path.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

fn options(files: &dyn Files) -> Option<Value> {
    files.read(OPTIONS_FILE).and_then(|b| crate::json::parse_bytes(&b).ok())
}

/// The mods of the options file in load order, the last loading last, as
/// [`crate::mods_overlay::composed_options`] reads them: those its `order` lists, then any it
/// does not.
fn composed(options: &Value) -> Vec<(&str, &Value)> {
    let Some(mods) = options.get("mods").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out: Vec<(&str, &Value)> = Vec::new();
    for id in options.get("order").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if let Some(entry) = mods.get(id).filter(|_| !out.iter().any(|(seen, _)| *seen == id)) {
            out.push((id, entry));
        }
    }
    for (id, entry) in mods.entries() {
        if !out.iter().any(|(seen, _)| *seen == id) {
            out.push((id, entry));
        }
    }
    out.retain(|(id, _)| valid_id(id));
    out
}

fn rules_file(files: &dyn Files, id: &str) -> Option<Value> {
    files.read(&format!("/{SKINS_DIR}/{id}/rules.json")).and_then(|b| crate::json::parse_bytes(&b).ok())
}

/// Every enabled mod's look rules for `mission`, in the order the overlay composed them, with
/// the choices made of every group.
pub fn read(files: &dyn Files, mission: &str) -> Vec<ModRules> {
    read_for_setup(files, mission, None)
}

/// A scripted scene can only use a skin helper replay for the requests the mission
/// actually made, in order. Static previews and older rules use the recorded setup.
/// This selects presentation alone, independently of server-owned play properties.
pub fn read_for_setup(files: &dyn Files, mission: &str, skin_requests: Option<&[String]>) -> Vec<ModRules> {
    let Some(options) = options(files) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (id, entry) in composed(&options) {
        let Some(file) = rules_file(files, id) else { continue };
        let choices = entry.get("choices");
        let choice = |group: &str| choices.and_then(|c| c.get(group)).and_then(Value::as_str);
        if let Some(rules) = compose(&file, mission, &choice, false, skin_requests) {
            out.push(ModRules {
                dir: format!("{SKINS_DIR}/{id}"),
                rules,
                actors: names(file.get("actors")),
                textures: names(file.get("textures")),
            });
        }
    }
    out
}

fn names(table: Option<&Value>) -> BTreeMap<String, String> {
    table
        .and_then(Value::as_object)
        .map(|t| {
            t.entries()
                .filter_map(|(k, v)| Some((k.to_ascii_lowercase(), v.as_str().filter(|path| safe_rel(path))?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

type Composed = BTreeMap<(String, String), (String, Status, Option<String>)>;

/// The rules a mission's choices make: the defaults' set, then each chosen group's, a set of
/// groups that change the same classes as their replayed combination where there is one. A
/// look composition (`play` false) keeps every rule but the play ones, a play composition the
/// play ones alone; a value of none takes the rule away.
fn compose<'a>(
    file: &Value, mission: &str, choice: &dyn Fn(&str) -> Option<&'a str>,
    play: bool, skin_requests: Option<&[String]>,
) -> Option<Composed> {
    if file.get("schema").and_then(Value::as_f64) != Some(SCHEMA) {
        return None;
    }
    if let Some(switch) = file.get("switch").filter(|s| s.as_object().is_some()) {
        let group = switch.get("group").and_then(Value::as_str).unwrap_or("");
        let off = switch.get("off").and_then(Value::as_array).unwrap_or(&[]);
        if choice(group).is_some_and(|c| off.iter().any(|o| o.as_str() == Some(c))) {
            return None;
        }
    }
    let record = file.get("missions")?.get(&mission.to_ascii_lowercase())?;
    if let (Some(actual), Some(requests)) = (skin_requests, record.get("skinRequests")) {
        let names = requests.as_array()?;
        if !names.iter().map(Value::as_str).eq(actual.iter().map(|name| Some(name.as_str()))) {
            return None;
        }
    }
    let entries = file.get("rules").and_then(Value::as_array).unwrap_or(&[]);
    let sets = file.get("sets").and_then(Value::as_array).unwrap_or(&[]);
    let groups = file.get("groups").and_then(Value::as_object)?;
    let chosen = |group: &str| {
        let default = groups.get(group).and_then(|g| g.get("default")).and_then(Value::as_str);
        choice(group).filter(|c| Some(*c) != default)
    };
    let mut rules = Composed::new();
    let mut apply = |set: Option<&Value>| {
        let Some(at) = set.and_then(Value::as_f64).filter(|n| *n >= 0.0 && n.fract() == 0.0) else { return };
        for index in sets.get(at as usize).and_then(Value::as_array).unwrap_or(&[]) {
            let Some(entry) = index.as_f64().and_then(|n| entries.get(n as usize)) else { continue };
            let (Some(class), Some(property)) = (entry.at(0).and_then(Value::as_str), entry.at(1).and_then(Value::as_str))
            else {
                continue;
            };
            let key = (class.to_ascii_lowercase(), property.to_ascii_lowercase());
            match entry.at(2).and_then(Value::as_str) {
                None => {
                    rules.remove(&key);
                }
                Some(value) => {
                    let status = Status::parse(entry.at(3).and_then(Value::as_str));
                    if (status == Status::Play) == play {
                        let asset = entry.at(4).and_then(Value::as_str).map(str::to_ascii_lowercase);
                        rules.insert(key, (value.to_string(), status, asset));
                    }
                }
            }
        }
    };
    apply(record.get("base"));
    let clusters: Vec<Vec<&str>> = file
        .get("clusters")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .map(|c| c.as_array().unwrap_or(&[]).iter().filter_map(Value::as_str).collect())
        .collect();
    let mut done: Vec<&str> = Vec::new();
    for cluster in &clusters {
        let picked: Vec<(&str, &str)> = cluster.iter().filter_map(|g| Some((*g, chosen(g)?))).collect();
        let key = picked.iter().map(|(g, c)| format!("{g}={c}")).collect::<Vec<_>>().join("&");
        if picked.len() > 1 {
            if let Some(set) = record.get("combos").and_then(|c| c.get(&key)) {
                apply(Some(set));
                done.extend(cluster.iter().copied());
            }
        }
    }
    // A group whose choices take user scripts out (`switches`) goes last: what those scripts set
    // goes, whatever another choice of theirs set.
    let switches: Vec<&str> = file.get("switches").and_then(Value::as_array).unwrap_or(&[]).iter().filter_map(Value::as_str).collect();
    let (others, last): (Vec<&str>, Vec<&str>) = groups.entries().map(|(group, _)| group).partition(|g| !switches.contains(g));
    for group in others.into_iter().chain(last) {
        if done.contains(&group) {
            continue;
        }
        if let Some(c) = chosen(group) {
            apply(record.get("choices").and_then(|t| t.get(&format!("{group}={c}"))));
        }
    }
    Some(rules)
}

/// A class definition's value for a rule's property (its model for `geometryname`).
pub fn def_value(def: &Value, property: &str) -> Option<String> {
    if property == "geometryname" {
        return def.get("model").and_then(Value::as_str).map(str::to_ascii_lowercase);
    }
    let (_, value) = def.as_object()?.entries().find(|(k, _)| k.eq_ignore_ascii_case(property))?;
    value.as_str().map(str::to_string).or_else(|| value.as_f64().map(|n| n.to_string()))
}

fn same(rule: &str, own: Option<&str>) -> bool {
    let Some(own) = own else { return false };
    match (rule.trim().parse::<f64>(), own.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => (a - b).abs() < 1e-6,
        _ => rule.trim().eq_ignore_ascii_case(own.trim()),
    }
}

/// The look rules that change a class as its definition stands, from the last mod with any
/// rule for it (an earlier mod's look of the class gives way whole): none when one of them
/// cannot be drawn here (an unsupported change, another skeleton), and the class keeps what it
/// was prepared with.
pub fn for_class(mods: &[ModRules], class: &str, def: &Value) -> Vec<Rule> {
    let class = class.to_ascii_lowercase();
    // Current look rules are side-qualified. Older mods use the unqualified class ID.
    let legacy = class.rsplit_once('/').map(|(_, unit)| unit.to_owned());
    let Some((m, class)) = mods.iter().rev().find_map(|m| {
        std::iter::once(&class).chain(legacy.as_ref()).find_map(|key| {
            let ((first, _), _) = m.rules.range((key.clone(), String::new())..).next()?;
            (first == key).then_some((m, key.clone()))
        })
    }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ((_, property), (value, status, asset)) in m.rules.range((class.clone(), String::new())..).take_while(|((c, _), _)| *c == class) {
        if asset.is_none() && same(value, def_value(def, property).as_deref()) {
            continue;
        }
        match status {
            Status::Unsupported | Status::Skeleton => return Vec::new(),
            Status::Ignored | Status::Play => {}
            Status::Look => out.push(Rule {
                property: property.clone(),
                value: value.clone(),
                asset: asset.clone(),
                status: *status,
                dir: m.dir.clone(),
            }),
        }
    }
    out
}

/// A scale a rule gives: a finite number above zero, else none (the rule is ignored).
pub fn scale(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0)
}

/// A number in the one form the fingerprint and a look write it: the shortest that reads back.
pub fn number_text(value: f64) -> String {
    format!("{value}")
}

/// The definition key of a play property, as the battle reads it, and its value where a
/// definition has none.
fn play_key(property: &str) -> Option<(&'static str, f64)> {
    match property {
        "collisionrootscale" => Some(("CollisionRootScale", 1.0)),
        _ => None,
    }
}

/// The play rules a battle's mission takes: those of the mods composed as the server's
/// (`serverScope` in `mod-options.json`), for the server's choices of its own options (each
/// mod's `server`: those it chooses otherwise than the defaults, as the fingerprint reads them),
/// every other group at its default. A player's choice never brings, changes or takes away a
/// play rule.
#[derive(Debug, Default)]
pub struct PlayRules {
    /// Each mod's, by id, in the order composed.
    pub layers: Vec<(String, PlayLayer)>,
}

/// One mod's play rules: (class, property) to its value, a finite number above zero.
pub type PlayLayer = BTreeMap<(String, String), f64>;

// The reserved mission row is never a soldier class. It uses the same layer order,
// script switches and server-only composition as the class rules.
const NOTIFY_RADIUS: (&str, &str) = ("@mission", "aivehiclenotifyradius");

impl PlayRules {
    pub fn vehicle_notify_radius(&self) -> Option<f64> {
        let key = (NOTIFY_RADIUS.0.to_owned(), NOTIFY_RADIUS.1.to_owned());
        self.layers.iter().rev().find_map(|(_, layer)| layer.get(&key).copied())
    }

    pub fn read(files: &dyn Files, mission: &str) -> PlayRules {
        let Some(options) = options(files) else {
            return PlayRules::default();
        };
        let mut layers = Vec::new();
        for (id, entry) in composed(&options) {
            if !matches!(entry.get("serverScope"), Some(Value::Bool(true))) {
                continue;
            }
            let Some(file) = rules_file(files, id) else { continue };
            let server = entry.get("server");
            let choice = |group: &str| server.and_then(|c| c.get(group)).and_then(Value::as_str);
            let Some(rules) = compose(&file, mission, &choice, true, None) else { continue };
            let rules: PlayLayer = rules
                .into_iter()
                .filter_map(|(key, (value, _, _))| {
                    if (key.0.as_str(), key.1.as_str()) != NOTIFY_RADIUS {
                        play_key(&key.1)?;
                    }
                    Some((key, scale(&value)?))
                })
                .collect();
            if !rules.is_empty() {
                layers.push((id.to_string(), rules));
            }
        }
        PlayRules { layers }
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// The values the rules give `class` that differ from its definition's (a definition
    /// without the property has its default), the last mod's winning: (the definition key the
    /// battle reads, value).
    pub fn changes(&self, class: &str, def: &Value) -> Vec<(&'static str, f64)> {
        let class = class.to_ascii_lowercase();
        let mut merged: BTreeMap<&str, f64> = BTreeMap::new();
        for (_, rules) in &self.layers {
            for ((_, property), value) in rules.range((class.clone(), String::new())..).take_while(|((c, _), _)| *c == class) {
                merged.insert(property, *value);
            }
        }
        merged
            .into_iter()
            .filter_map(|(property, value)| {
                let (key, default) = play_key(property)?;
                let own = match def.get(key) {
                    None | Some(Value::Null) => Some(default),
                    Some(v) => v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())),
                };
                (own != Some(value)).then_some((key, value))
            })
            .collect()
    }

    /// The mods (by id) with a rule for a class and property one of the fingerprint's entries
    /// names ([`play_entries`]).
    pub fn contributors<'n>(&self, names: impl IntoIterator<Item = &'n str>) -> BTreeSet<String> {
        let names: BTreeSet<&str> = names.into_iter().collect();
        self.layers
            .iter()
            .filter(|(_, rules)| rules.keys().any(|(class, property)| names.contains(entry_name(class, property).as_str())))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn entry_name(class: &str, property: &str) -> String {
    format!("mod-play/{}/{}", class.to_ascii_lowercase(), property.to_ascii_lowercase())
}

/// What the 2005 fingerprint names of the play rules: for each class of `units` (each loaded
/// class of a battle's sides, with its definition) whose value one changes,
/// `mod-play/<class>/<property>` with the value as [`number_text`] writes it. None for a battle
/// whose rules change nothing it loads.
pub fn play_entries<'u>(play: &PlayRules, units: impl IntoIterator<Item = (&'u str, &'u Value)>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if play.is_empty() {
        return out;
    }
    if let Some(radius) = play.vehicle_notify_radius() {
        out.insert(entry_name(NOTIFY_RADIUS.0, NOTIFY_RADIUS.1), number_text(radius));
    }
    for (class, def) in units {
        for (key, value) in play.changes(class, def) {
            out.insert(entry_name(class, key), number_text(value));
        }
    }
    out
}

/// A class definition with its play rules in place (the definition itself when they change
/// nothing in it).
pub fn with_play(play: &PlayRules, class: &str, def: Value) -> Value {
    if play.is_empty() {
        return def;
    }
    let changes = play.changes(class, &def);
    let Some(object) = def.as_object().filter(|_| !changes.is_empty()) else {
        return def;
    };
    let mut object = object.clone();
    for (key, value) in changes {
        object.set(Rc::from(key), Value::Number(value));
    }
    Value::Object(Rc::new(object))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::MemFiles;

    const RULES: &str = r#"{"schema":1,
        "switch":{"group":"scripts","off":["off"]},
        "groups":{"armour":{"scope":"player-choice","default":"auto"},
                  "size":{"scope":"server-choice","default":"default"}},
        "clusters":[],
        "rules":[["scout","geometryname","scout_red","look"],
                 ["scout","overridetexture","red_coat","look"],
                 ["scout","geometryname","scout_blue","look"],
                 ["scout","overridetexture",null,null],
                 ["scout","collisionrootscale","1.2","play"],
                 ["guard","geometryaddon","pack","unsupported"],
                 ["guard","geometryname","guard_tall","look"],
                 ["scout","skeletonname","lanky","skeleton"]],
        "sets":[[0,1],[2,3],[4],[5,6],[7]],
        "missions":{"harbour_con":{"base":0,"choices":{"armour=blue":1,"size=big":2,"armour=packed":3,"armour=lanky":4}}},
        "actors":{"scout_red":"actors/scout_red.json"},"textures":{"red_coat":"textures/red_coat.png"}}"#;

    /// An options file of mods composed as the server's, in order: (id, every group's choices,
    /// those the server makes otherwise than the defaults).
    fn options_of(mods: &[(&str, &str, &str)]) -> String {
        let entries: Vec<String> = mods
            .iter()
            .map(|(id, choices, server)| format!(r#""{id}":{{"choices":{choices},"server":{server},"serverScope":true}}"#))
            .collect();
        let order: Vec<String> = mods.iter().map(|(id, ..)| format!("\"{id}\"")).collect();
        format!(r#"{{"schema":1,"order":[{}],"mods":{{{}}}}}"#, order.join(","), entries.join(","))
    }

    fn files_with(options: String, rules: &[(&str, &str)]) -> MemFiles {
        let mut files = MemFiles::default();
        files.files.insert("mod-options.json".into(), options.into_bytes().into());
        for (id, text) in rules {
            files.files.insert(format!("skins/{id}/rules.json"), text.as_bytes().to_vec().into());
        }
        files
    }

    #[test]
    fn notify_radius_uses_the_server_switch_and_participates_in_the_fingerprint() {
        let rules = r#"{"schema":1,"groups":{"slot":{"default":"on"}},"switches":["slot"],
          "rules":[["@mission","aivehiclenotifyradius","30","play"],["@mission","aivehiclenotifyradius",null,null]],
          "sets":[[0],[1]],"missions":{"space":{"base":0,"choices":{"slot=off":1}}}}"#;
        let off = r#"{"slot":"off"}"#;
        let load = |choices, server| files_with(options_of(&[("pack", choices, server)]), &[("pack", rules)]);
        let files = load(off, "{}");
        let play = PlayRules::read(&files, "space");
        assert_eq!(play.vehicle_notify_radius(), Some(30.0));
        let entries = play_entries(&play, []);
        assert_eq!(entries["mod-play/@mission/aivehiclenotifyradius"], "30");
        assert!(play.contributors(entries.keys().map(String::as_str)).contains("pack"));
        assert!(PlayRules::read(&files, "other").is_empty());
        assert!(PlayRules::read(&load("{}", off), "space").is_empty());
    }

    fn files(choices: &str, server: &str) -> MemFiles {
        files_with(options_of(&[("harbour-pack", choices, server)]), &[("harbour-pack", RULES)])
    }

    fn def(text: &str) -> Value {
        crate::json::parse_bytes(text.as_bytes()).unwrap()
    }

    fn looks(rules: &[Rule]) -> Vec<(&str, &str)> {
        rules.iter().map(|r| (r.property.as_str(), r.value.as_str())).collect()
    }

    fn entries(play: &PlayRules, units: &[(&str, &Value)]) -> Vec<(String, String)> {
        play_entries(play, units.iter().copied()).into_iter().collect()
    }

    #[test]
    fn change_skin_selects_the_matching_replay_before_manual_choices_and_script_switches() {
        let text = RULES.replace(r#""base":0"#, r#""base":0,"skinRequests":["Winter","Scout"]"#);
        let scout = def(r#"{"model":"scout"}"#);
        let requests = ["Winter".to_string(), "Scout".to_string()];
        let select = |choices: &str, requests: Option<&[String]>| {
            let files = files_with(options_of(&[("pack", choices, "{}")]), &[("pack", &text)]);
            let mods = read_for_setup(&files, "Harbour_con", requests);
            assert!(PlayRules::read(&files, "harbour_con").is_empty());
            for_class(&mods, "scout", &scout).into_iter().map(|r| r.value).collect::<Vec<_>>()
        };
        assert_eq!(select("{}", Some(&requests)), ["scout_red", "red_coat"]);
        assert_eq!(select("{}", None), ["scout_red", "red_coat"]);
        assert!(select("{}", Some(&[])).is_empty());
        assert!(select("{}", Some(&["Scout".into(), "Winter".into()])).is_empty());
        assert_eq!(select(r#"{"armour":"blue"}"#, Some(&requests)), ["scout_blue"]);
        assert!(select(r#"{"scripts":"off","armour":"blue"}"#, Some(&requests)).is_empty());
    }

    #[test]
    fn scoped_skin_variants_and_explicit_empty_combinations_keep_the_replay() {
        let text = r#"{"schema":1,"groups":{"a":{"default":"auto"},"b":{"default":"off"}},
            "clusters":[["a","b"]],
            "rules":[["ice__army/scout","geometryname","scout","look","coat1"],
                     ["ice__army/scout","geometryname","scout","look","coat2"],
                     ["ice__army/scout","overridetexture","blue","look","blue2"]],
            "sets":[[0],[1,2],[]],"missions":{"yard":{"base":0,"choices":{"a=blue":1},
                     "combos":{"a=blue&b=on":2}}}}"#;
        let scout = def(r#"{"model":"scout","OverrideTexture":"blue"}"#);
        let select = |choices| {
            let files = files_with(options_of(&[("pack", choices, "{}")]), &[("pack", text)]);
            let mods = read(&files, "yard");
            assert!(for_class(&mods, "army/scout", &scout).is_empty());
            for_class(&mods, "ice__army/scout", &scout).into_iter().map(|r| r.asset.unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(select("{}"), ["coat1"]);
        assert_eq!(select(r#"{"a":"blue"}"#), ["coat2", "blue2"]);
        assert_eq!(select(r#"{"a":"blue","b":"on"}"#), ["coat1"]);
        assert_eq!(select(r#"{"a":"blue","b":"unrecorded"}"#), ["coat2", "blue2"]);
    }

    #[test]
    fn the_defaults_choices_and_a_servers_play_compose_in_order() {
        let scout = def(r#"{"model":"scout","CollisionRootScale":1}"#);
        let mods = read(&files(r#"{"armour":"auto"}"#, "{}"), "Harbour_con");
        let rules = for_class(&mods, "Scout", &scout);
        assert_eq!(looks(&rules), [("geometryname", "scout_red"), ("overridetexture", "red_coat")]);
        assert_eq!(rules[0].dir, "skins/harbour-pack");

        // A choice replaces the body and takes the defaults' picture away; the look holds no play.
        let both = files(r#"{"armour":"blue","size":"big"}"#, r#"{"size":"big"}"#);
        assert_eq!(looks(&for_class(&read(&both, "harbour_con"), "scout", &scout)), [("geometryname", "scout_blue")]);
        let play = PlayRules::read(&both, "harbour_con");
        assert_eq!(with_play(&play, "scout", scout.clone()).get("CollisionRootScale").and_then(Value::as_f64), Some(1.2));
        // The fingerprint names the server's play choice, and nothing for the defaults.
        assert_eq!(entries(&play, &[("scout", &scout)]), [("mod-play/scout/collisionrootscale".to_string(), "1.2".to_string())]);
        assert!(PlayRules::read(&files(r#"{"armour":"blue"}"#, "{}"), "harbour_con").is_empty());
    }

    #[test]
    fn a_class_with_a_change_it_cannot_take_keeps_its_prepared_look() {
        let guard = def(r#"{"model":"guard"}"#);
        let mods = read(&files(r#"{"armour":"packed"}"#, "{}"), "harbour_con");
        assert!(for_class(&mods, "guard", &guard).is_empty());
        // Its own skeleton named again is no change; another one is.
        let scout = def(r#"{"model":"scout","SkeletonName":"lanky"}"#);
        let mods = read(&files(r#"{"armour":"lanky"}"#, "{}"), "harbour_con");
        assert_eq!(for_class(&mods, "scout", &scout).len(), 2);
        let scout = def(r#"{"model":"scout","SkeletonName":"stocky"}"#);
        assert!(for_class(&mods, "scout", &scout).is_empty());
    }

    #[test]
    fn nothing_without_the_files_the_script_switch_or_the_mission() {
        let scout = def(r#"{"model":"scout"}"#);
        assert!(read(&MemFiles::default(), "harbour_con").is_empty());
        assert!(PlayRules::read(&MemFiles::default(), "harbour_con").is_empty());
        assert!(rules_path("/mod-options.json") && rules_path("skins/harbour-pack/rules.json"));
        assert!(!rules_path("skinsy/rules.json") && !rules_path("sides/blue/units.json"));
        assert!(read(&files(r#"{"scripts":"off"}"#, "{}"), "harbour_con").is_empty());
        assert!(read(&files("{}", "{}"), "lighthouse_con").is_empty());
        // A player's choice brings no play rule.
        let text = RULES.replace(r#""size":{"scope":"server-choice""#, r#""size":{"scope":"player-choice""#);
        let rules = files_with(options_of(&[("harbour-pack", r#"{"size":"big"}"#, "{}")]), &[("harbour-pack", &text)]);
        assert!(PlayRules::read(&rules, "harbour_con").is_empty());
        assert!(with_play(&PlayRules::default(), "scout", scout.clone()).get("CollisionRootScale").is_none());
    }

    /// A choice taking a user script out goes after every other, though its group sorts first:
    /// what that script set goes, another script's rules stay.
    #[test]
    fn a_script_taken_out_takes_only_its_own_rules_last() {
        let text = r#"{"schema":1,
            "groups":{"aa-script":{"scope":"server-choice","default":"on"},
                      "zz-coat":{"scope":"player-choice","default":"red"}},
            "switches":["aa-script"],"clusters":[],
            "rules":[["scout","geometryname","scout_red","look"],["heavy","geometryname","heavy_grey","look"],
                     ["scout","geometryname",null,null],["scout","geometryname","scout_blue","look"]],
            "sets":[[0,1],[2],[3]],
            "missions":{"harbour_con":{"base":0,"choices":{"aa-script=off":1,"zz-coat=blue":2}}}}"#;
        let (scout, heavy) = (def(r#"{"model":"scout"}"#), def(r#"{"model":"heavy"}"#));
        let drawn = |choices: &str| {
            let files = files_with(options_of(&[("harbour-pack", choices, "{}")]), &[("harbour-pack", text)]);
            let rules = read(&files, "harbour_con");
            (looks(&for_class(&rules, "scout", &scout)).iter().map(|(_, v)| v.to_string()).collect::<Vec<_>>(),
             looks(&for_class(&rules, "heavy", &heavy)).iter().map(|(_, v)| v.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(drawn(r#"{"zz-coat":"blue"}"#), (vec!["scout_blue".to_string()], vec!["heavy_grey".to_string()]));
        assert_eq!(drawn(r#"{"aa-script":"off","zz-coat":"blue"}"#), (vec![], vec!["heavy_grey".to_string()]));
    }

    /// A player's choices never cancel, block or take away a server's play rule.
    #[test]
    fn a_players_choices_leave_the_servers_play_as_it_is() {
        // The defaults set the scout's size; one player choice takes it away (its replay sets
        // none), another sets a skeleton of its own, a third an addon; a server group and a
        // player group change the scout together.
        let text = r#"{"schema":1,
            "groups":{"armour":{"scope":"player-choice","default":"auto"},
                      "size":{"scope":"server-choice","default":"default"}},
            "clusters":[["armour","size"]],
            "rules":[["scout","collisionrootscale","1.2","play"],
                     ["scout","collisionrootscale",null,null],
                     ["scout","skeletonname","lanky","skeleton"],
                     ["scout","geometryaddon","pack","unsupported"],
                     ["scout","collisionrootscale","1.4","play"],
                     ["scout","geometryname","scout_blue","look"]],
            "sets":[[0],[1],[2],[3],[4],[1,5]],
            "missions":{"harbour_con":{"base":0,
                "choices":{"armour=bare":1,"armour=lanky":2,"armour=packed":3,"size=big":4},
                "combos":{"armour=bare&size=big":5}}}}"#;
        let scout = def(r#"{"model":"scout","SkeletonName":"stocky"}"#);
        let size = |choices: &str, server: &str| {
            let files = files_with(options_of(&[("harbour-pack", choices, server)]), &[("harbour-pack", text)]);
            let play = PlayRules::read(&files, "harbour_con");
            (play.changes("scout", &scout), entries(&play, &[("scout", &scout)]))
        };
        let defaults = size(r#"{"armour":"auto"}"#, "{}");
        assert_eq!(defaults.0, [("CollisionRootScale", 1.2)]);
        for armour in ["bare", "lanky", "packed"] {
            assert_eq!(size(&format!(r#"{{"armour":"{armour}"}}"#), "{}"), defaults, "{armour}");
        }
        // The server's choice beside a player's in one cluster: the server's alone plays.
        let server = size(r#"{"armour":"bare","size":"big"}"#, r#"{"size":"big"}"#);
        assert_eq!(server.0, [("CollisionRootScale", 1.4)]);
        assert_eq!(size(r#"{"armour":"auto","size":"big"}"#, r#"{"size":"big"}"#), server);
        // A player's own mod (not the server's) brings no play at all.
        let own = r#"{"schema":1,"order":["harbour-pack"],"mods":{"harbour-pack":{"choices":{}}}}"#.to_string();
        assert!(PlayRules::read(&files_with(own, &[("harbour-pack", text)]), "harbour_con").is_empty());
    }

    /// The mods compose in the order the overlay wrote, the later winning, whatever their ids.
    #[test]
    fn the_later_mod_in_the_composed_order_wins() {
        let rules = |size: &str, body: &str| {
            format!(
                r#"{{"schema":1,"groups":{{}},"clusters":[],
                "rules":[["scout","collisionrootscale","{size}","play"],["scout","geometryname","{body}","look"]],
                "sets":[[0,1]],"missions":{{"harbour_con":{{"base":0}}}}}}"#
            )
        };
        let (a, z) = (rules("1.1", "scout_a"), rules("1.3", "scout_z"));
        let scout = def(r#"{"model":"scout"}"#);
        for (order, size, body) in [(["zz-mod", "aa-mod"], 1.1, "scout_a"), (["aa-mod", "zz-mod"], 1.3, "scout_z")] {
            let options = options_of(&[(order[0], "{}", "{}"), (order[1], "{}", "{}")]);
            let files = files_with(options, &[("aa-mod", &a), ("zz-mod", &z)]);
            assert_eq!(PlayRules::read(&files, "harbour_con").changes("scout", &scout), [("CollisionRootScale", size)]);
            assert_eq!(looks(&for_class(&read(&files, "harbour_con"), "scout", &scout)), [("geometryname", body)]);
        }
        // A player's own looks go under the server's mod: the server's, composed later, are drawn.
        let options = r#"{"schema":1,"order":["zz-own","aa-mod"],
            "mods":{"zz-own":{"choices":{}},"aa-mod":{"choices":{},"serverScope":true}}}"#;
        let files = files_with(options.to_string(), &[("aa-mod", &a), ("zz-own", &z)]);
        assert_eq!(looks(&for_class(&read(&files, "harbour_con"), "scout", &scout)), [("geometryname", "scout_a")]);
        assert_eq!(PlayRules::read(&files, "harbour_con").changes("scout", &scout), [("CollisionRootScale", 1.1)]);
    }

    /// Only a change to a class the battle loads is named, in one form.
    #[test]
    fn the_fingerprint_names_only_changes_to_loaded_classes() {
        let text = r#"{"schema":1,"groups":{},"clusters":[],
            "rules":[["scout","collisionrootscale","1.20","play"],["heavy","collisionrootscale","1.0","play"],
                     ["absent","collisionrootscale","1.5","play"],["scout","geometryname","scout_blue","look"]],
            "sets":[[0,1,2,3]],"missions":{"harbour_con":{"base":0}}}"#;
        let files = files_with(options_of(&[("harbour-pack", "{}", "{}")]), &[("harbour-pack", text)]);
        let play = PlayRules::read(&files, "harbour_con");
        let (scout, heavy) = (def(r#"{"model":"scout"}"#), def(r#"{"model":"heavy"}"#));
        assert_eq!(
            entries(&play, &[("Scout", &scout), ("heavy", &heavy)]),
            [("mod-play/scout/collisionrootscale".to_string(), "1.2".to_string())]
        );
        assert_eq!(play.contributors(["mod-play/scout/collisionrootscale"]), BTreeSet::from(["harbour-pack".to_string()]));
        assert!(play.contributors(["mod-play/heavy/geometryname"]).is_empty());
        // A size equal to the class's own changes nothing in it.
        let sized = def(r#"{"model":"scout","CollisionRootScale":"1.2"}"#);
        assert!(entries(&play, &[("scout", &sized)]).is_empty());
        assert_eq!(with_play(&play, "scout", sized.clone()).get("CollisionRootScale").and_then(Value::as_str), Some("1.2"));
        // A pure looks mod names nothing.
        let looks_only = r#"{"schema":1,"groups":{},"clusters":[],"rules":[["scout","geometryname","scout_blue","look"]],
            "sets":[[0]],"missions":{"harbour_con":{"base":0}}}"#;
        let files = files_with(options_of(&[("harbour-pack", "{}", "{}")]), &[("harbour-pack", looks_only)]);
        assert!(entries(&PlayRules::read(&files, "harbour_con"), &[("scout", &scout)]).is_empty());
    }

    /// A body or picture outside the mod's folder is never named, and a scale that is not a
    /// finite number above zero is ignored.
    #[test]
    fn paths_stay_in_the_mods_folder_and_scales_are_numbers() {
        let table = def(
            r#"{"good":"actors/good.json","up":"../../x.json","abs":"/etc/x","drive":"c:/x.png","back":"actors\\x.json",
                "dot":"actors/./x.json","empty":"actors//x.json","pic":"textures/rep_coat.png"}"#,
        );
        assert_eq!(names(Some(&table)).into_keys().collect::<Vec<_>>(), ["good", "pic"]);
        for bad in ["NaN", "inf", "-inf", "0", "-1", "big", ""] {
            assert_eq!(scale(bad), None, "{bad}");
        }
        assert_eq!(scale(" 1.25 "), Some(1.25));
        let text = r#"{"schema":1,"groups":{},"clusters":[],
            "rules":[["scout","collisionrootscale","NaN","play"],["heavy","collisionrootscale","-2","play"]],
            "sets":[[0,1]],"missions":{"harbour_con":{"base":0}}}"#;
        let files = files_with(options_of(&[("harbour-pack", "{}", "{}")]), &[("harbour-pack", text)]);
        assert!(PlayRules::read(&files, "harbour_con").is_empty());
    }
}
