//! Which battle a map plays and which side and class load first: ports of
//! (battlesOf, pickMission, selectMission, selectAIMission)
//! and src/spawn-screen/policy.js (spawnPolicy), which decide what a battle
//! fetches. Pure functions of map.json and the battle's query, as there.

use crate::js::to_number;
use crate::value::{Object, Value};
use std::rc::Rc;

/// A query string read as URLSearchParams reads it: `get` is the first
/// value for a name ("" when absent, as `params.get(name) || ""`).
#[derive(Clone, Debug, Default)]
pub struct Query {
    pairs: Vec<(String, String)>,
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = |c: u8| (c as char).to_digit(16);
                match (b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
                    (Some(h), Some(l)) => {
                        out.push((h * 16 + l) as u8);
                        i += 2;
                    }
                    _ => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Query {
    pub fn parse(text: &str) -> Query {
        let text = text.strip_prefix('?').unwrap_or(text);
        let pairs = text
            .split('&')
            .filter(|part| !part.is_empty())
            .map(|part| match part.split_once('=') {
                Some((k, v)) => (percent_decode(k), percent_decode(v)),
                None => (percent_decode(part), String::new()),
            })
            .collect();
        Query { pairs }
    }

    /// `params.get(name) || ""`.
    pub fn get(&self, name: &str) -> &str {
        self.pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }
}

pub const ERAS: [&str; 2] = ["cw", "gcw"];
pub const DEFAULT_ERA: &str = "cw";
pub const DEFAULT_UNIT: &str = "rep_inf_jet_trooper";

/// The era an army fights in, or None for a local side.
pub fn era_of_side(side: &str) -> Option<&'static str> {
    match side {
        "rep" | "cis" => Some("cw"),
        "all" | "imp" => Some("gcw"),
        _ => None,
    }
}

/// UTF-16 code unit order.
pub fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

#[derive(Clone, Debug)]
pub struct BattleInfo {
    pub name: String,
    pub era: Option<Value>,
    pub historical: bool,
    pub sides: Value,
    pub playable: bool,
}

/// `battlesOf(world)`: the battles map.json holds, in name order.
pub fn battles_of(world: &Value) -> Vec<BattleInfo> {
    let mut out: Vec<BattleInfo> = Vec::new();
    if let Some(missions) = world.get("missions").and_then(Value::as_object) {
        for (name, battle) in missions.entries() {
            let mission = battle.get("mission");
            let era = mission.and_then(|m| m.get("era")).filter(|e| e.truthy()).cloned();
            let historical = mission.and_then(|m| m.get("historical")).map(Value::truthy).unwrap_or(false);
            let sides = mission.and_then(|m| m.get("sides")).filter(|s| s.truthy()).cloned().unwrap_or_else(|| Value::Array(Rc::new(Vec::new())));
            let playable = !mission.and_then(|m| m.get("world")).map(Value::truthy).unwrap_or(false);
            out.push(BattleInfo { name: name.to_string(), era, historical, sides, playable });
        }
    }
    // Distinct keys: any stable sort gives the comparator's order.
    out.sort_by(|a, b| utf16_cmp(&a.name, &b.name));
    out
}

fn era_is(era: &Option<Value>, name: &str) -> bool {
    matches!(era, Some(Value::String(s)) if &**s == name)
}

fn includes_str(list: &Value, item: &str) -> bool {
    list.as_array().map(|a| a.iter().any(|v| v.as_str() == Some(item))).unwrap_or(false)
}

/// `pickMission(world, query)`.
pub fn pick_mission(world: &Value, query: &Query) -> Option<String> {
    if world.get("missions").map(Value::truthy) != Some(true) {
        return world.get("mission").and_then(|m| m.get("name")).and_then(Value::as_str).map(str::to_string);
    }
    // reader(): String(query.get(key) || "").toLowerCase()
    let get = |key: &str| query.get(key).to_lowercase();
    let playable: Vec<BattleInfo> = battles_of(world).into_iter().filter(|b| b.playable).collect();
    let wanted = get("mission");
    if let Some(named) = playable.iter().find(|b| b.name == wanted) {
        return Some(named.name.clone());
    }
    let regular: Vec<&BattleInfo> = playable.iter().filter(|b| !b.historical).collect();
    let mut ordered: Vec<&BattleInfo> = regular.iter().copied().filter(|b| era_is(&b.era, DEFAULT_ERA)).collect();
    ordered.extend(regular.iter().copied().filter(|b| !era_is(&b.era, DEFAULT_ERA)));
    let of_era = |era: &str| ordered.iter().find(|b| era_is(&b.era, era)).map(|b| b.name.clone());
    let era = get("era");
    if ERAS.contains(&era.as_str()) {
        if let Some(name) = of_era(&era) {
            return Some(name);
        }
    }
    let side = get("side");
    let by_side = match era_of_side(&side) {
        Some(side_era) => of_era(side_era),
        None => ordered.iter().find(|b| includes_str(&b.sides, &side)).map(|b| b.name.clone()),
    };
    by_side.or_else(|| ordered.first().map(|b| b.name.clone()))
}

/// `selectMission(world, query)`: map.json as the battle plays it, a new
/// object with the picked battle's mission, spawnScreen and vehicles in
/// their places. The parts are shared with map.json's own, as the spread
/// shares them.
pub fn select_mission(world: &Value, query: &Query) -> Value {
    if world.get("missions").map(Value::truthy) != Some(true) {
        return world.clone();
    }
    let name = pick_mission(world, query);
    let battle = name.as_deref().and_then(|n| world.get("missions").and_then(|m| m.get(n))).filter(|b| b.truthy());
    let part = |key: &str| battle.and_then(|b| b.get(key)).filter(|v| v.truthy()).cloned().unwrap_or(Value::Null);
    let mut object: Object = world.as_object().cloned().unwrap_or_default();
    object.set(Rc::from("mission"), trim_pools(part("mission")));
    object.set(Rc::from("spawnScreen"), part("spawnScreen"));
    object.set(Rc::from("vehicles"), part("vehicles"));
    Value::Object(Rc::new(object))
}

/// The mines and pickups a battle can hold at once, as the game online carries them.
pub const ITEM_PLACES: f64 = 256.0;

/// A mod written for a patched game may set item pools past what a battle can carry (EGM asks
/// for 500 mines and 300 pickups). Each of the two then keeps at most half the places; a
/// mission that fits plays as authored.
fn trim_pools(mission: Value) -> Value {
    let Some(pools) = mission.get("pools").and_then(Value::as_object) else { return mission };
    let size = |name: &str, usual: f64| pools.get(name).map_or(usual, |v| to_number(Some(v)));
    if size("mine", 50.0) + size("powerupitem", 25.0) <= ITEM_PLACES {
        return mission;
    }
    let mut trimmed = pools.clone();
    for name in ["mine", "powerupitem"] {
        if size(name, 0.0) > ITEM_PLACES / 2.0 {
            trimmed.set(Rc::from(name), Value::Number(ITEM_PLACES / 2.0));
        }
    }
    let mut out = mission.as_object().cloned().unwrap_or_default();
    out.set(Rc::from("pools"), Value::Object(Rc::new(trimmed)));
    Value::Object(Rc::new(out))
}

/// A mod may replace an army and leave out classes a map it does not touch still lists. Those
/// classes leave the two armies' rosters, so nobody is offered or given one, where the battle was
/// refused for them; a team with none left is kept as authored, to be refused by name. Locals
/// without their class have always played, so they stay as authored.
pub fn fielded_classes(world: Value, has: impl Fn(&str) -> bool) -> Value {
    let Some(teams) = world.get("mission").and_then(|m| m.get("teams")).and_then(Value::as_object) else { return world };
    let mut kept_teams = teams.clone();
    let mut changed = false;
    for (key, team) in teams.entries() {
        let classes = team.get("classes").and_then(Value::as_array).unwrap_or(&[]);
        let held = |entry: &&Value| class_name_of(entry).and_then(Value::as_str).is_none_or(&has);
        let kept: Vec<Value> = classes.iter().filter(held).cloned().collect();
        if !matches!(key, "1" | "2") || kept.is_empty() || kept.len() == classes.len() {
            continue;
        }
        let mut team = team.as_object().cloned().unwrap_or_default();
        team.set(Rc::from("classes"), Value::Array(Rc::new(kept)));
        kept_teams.set(Rc::from(key), Value::Object(Rc::new(team)));
        changed = true;
    }
    if !changed {
        return world;
    }
    let mut mission = world.get("mission").and_then(Value::as_object).cloned().unwrap_or_default();
    mission.set(Rc::from("teams"), Value::Object(Rc::new(kept_teams)));
    let mut out = world.as_object().cloned().unwrap_or_default();
    out.set(Rc::from("mission"), Value::Object(Rc::new(mission)));
    Value::Object(Rc::new(out))
}

/// `selectAIMission(data, mission)`.
pub fn select_ai_mission(data: Option<&Value>, mission: Option<&Value>) -> Option<Value> {
    let data = data?;
    let object = match data.as_object() {
        Some(o) => o,
        None => return Some(data.clone()),
    };
    let name = match mission {
        Some(Value::String(s)) => Some(s.to_string()),
        Some(m) => m.get("name").and_then(Value::as_str).map(str::to_string),
        None => None,
    };
    let scripts = data.get("scripts").and_then(Value::as_object);
    let held = match (&name, scripts) {
        (Some(n), Some(s)) => !n.is_empty() && s.has(n),
        _ => false,
    };
    let mut out = object.clone();
    out.set(Rc::from("mission"), if held { Value::str(name.as_deref().unwrap_or("")) } else { Value::Null });
    let mut variants: Vec<String> = Vec::new();
    if held {
        let n = name.as_deref().unwrap_or("");
        variants = scripts.map(|s| s.keys().filter(|k| *k != n && k.starts_with(n)).map(str::to_string).collect()).unwrap_or_default();
        variants.sort_by(|a, b| utf16_cmp(a, b));
    }
    out.set(Rc::from("variants"), Value::Array(Rc::new(variants.iter().map(|s| Value::str(s)).collect())));
    Some(Value::Object(Rc::new(out)))
}

/// `teamList(mission)`: the teams in number order, [number, team].
fn team_list(mission: Option<&Value>) -> Vec<(f64, Value)> {
    let empty = Value::Object(Rc::new(Object::new()));
    let teams = mission.and_then(|m| m.get("teams")).filter(|t| t.truthy()).unwrap_or(&empty);
    let mut list: Vec<(f64, Value)> = match teams.as_object() {
        Some(o) => o
            .entries()
            .map(|(k, v)| (to_number(Some(&Value::str(k))), if v.truthy() { v.clone() } else { Value::Object(Rc::new(Object::new())) }))
            .collect(),
        None => Vec::new(),
    };
    // Number(key) can be NaN. JavaScript treats a NaN comparator result
    // as +0; the resulting comparisons need not form a total order.
    jsrt::sort::js_sort(&mut list, &mut |a, b| a.0 - b.0);
    list
}

fn class_name_of(entry: &Value) -> Option<&Value> {
    entry.at(0)
}

/// `playableClasses(team)`: the roster without its hero.
pub fn playable_classes(team: Option<&Value>) -> Vec<String> {
    let hero = team.and_then(|t| t.get("hero"));
    let classes = team.and_then(|t| t.get("classes")).and_then(Value::as_array).unwrap_or(&[]);
    classes
        .iter()
        .filter_map(class_name_of)
        .filter(|name| name.truthy() && !hero.map(|h| h.same(name)).unwrap_or(false))
        .filter_map(|name| name.as_str().map(str::to_string))
        .collect()
}

/// `teamOfClass(mission, className)`.
pub fn team_of_class(mission: Option<&Value>, class_name: &str) -> f64 {
    for (team, value) in team_list(mission) {
        let hero = value.get("hero").and_then(Value::as_str) == Some(class_name);
        let listed = value
            .get("classes")
            .and_then(Value::as_array)
            .map(|c| c.iter().any(|e| class_name_of(e).and_then(Value::as_str) == Some(class_name)))
            .unwrap_or(false);
        if hero || listed {
            return team;
        }
    }
    1.0
}

/// `sideOfClass(mission, className, fallback)`.
pub fn side_of_class(mission: Option<&Value>, class_name: &str, fallback: &str) -> String {
    let prefix = class_name.split('_').next().unwrap_or("").to_lowercase();
    let listed = match mission.and_then(|m| m.get("sides")).filter(|s| s.truthy()) {
        Some(sides) => includes_str(sides, &prefix),
        None => ["rep", "cis", "imp", "all"].contains(&prefix.as_str()),
    };
    if listed {
        prefix
    } else {
        fallback.to_string()
    }
}

/// The content loader's projection of spawnPolicy. It does not consume
/// the runtime screen's derived `auto` choice.
#[derive(Clone, Debug)]
pub struct Policy {
    pub screen: bool,
    pub side: String,
    pub class_name: String,
    pub team: f64,
    pub post: Option<String>,
}

/// `spawnPolicy(query, mission)`.
pub fn spawn_policy(query: &Query, mission: Option<&Value>) -> Policy {
    let network = !query.get("network").is_empty();
    let side = query.get("side").to_lowercase();
    let unit = if network { "" } else { query.get("unit") };
    let post = if network { None } else { Some(query.get("spawn")).filter(|s| !s.is_empty()).map(str::to_string) };
    let forced = query.get("spawnscreen");
    let screen = match forced {
        "1" => true,
        "0" => false,
        _ => network || !(!side.is_empty() || !unit.is_empty() || post.is_some()),
    };
    let mut class_name = unit.to_string();
    if class_name.is_empty() && !side.is_empty() {
        let first = |name: &str| {
            let prefix = format!("{name}_");
            team_list(mission).into_iter().find_map(|(_, team)| {
                playable_classes(Some(&team)).into_iter().find(|n| n.to_lowercase().starts_with(&prefix))
            })
        };
        class_name = first(&side).or_else(|| {
            let faction = bfe_family::swbf1::variant_faction(&side)?;
            let sides = mission?.get("sides")?;
            if !includes_str(sides, &side) || includes_str(sides, faction) { return None; }
            first(faction)
        }).unwrap_or_default();
    }
    if class_name.is_empty() && screen {
        let number = team_of_class(mission, DEFAULT_UNIT);
        let key = crate::js::number_to_string(number);
        let team = mission.and_then(|m| m.get("teams")).and_then(|t| t.get(&key));
        class_name = playable_classes(team).into_iter().next().unwrap_or_default();
    }
    if class_name.is_empty() {
        class_name = DEFAULT_UNIT.to_string();
    }
    let team = team_of_class(mission, &class_name);
    let side_name = if class_name.to_lowercase().starts_with(&format!("{side}_")) {
        side.clone()
    } else {
        let own = side_of_class(mission, &class_name, "");
        if !own.is_empty() {
            own
        } else if !side.is_empty() {
            side.clone()
        } else {
            side_of_class(mission, &class_name, "rep")
        }
    };
    Policy { screen, side: side_name, class_name, team, post }
}

#[test]
fn a_variant_archive_uses_its_roster_before_the_stock_default() {
    let battle = crate::json::parse(r#"{"sides":["rep2","cis_s7"],"teams":{
        "1":{"classes":[["cis_inf_droid",10]]},
        "2":{"classes":[["rep_hero",1],["rep_inf_clone_41",12]],"hero":"rep_hero"}
    }}"#).unwrap();
    for suffix in ["", "&network=1"] {
        let choice = spawn_policy(&Query::parse(&format!("?side=rep2{suffix}")), Some(&battle));
        assert_eq!(choice.team, 2.);
        assert_eq!(choice.class_name, "rep_inf_clone_41");
        assert_eq!(choice.side, "rep2");
    }
    let choice = spawn_policy(&Query::parse("?side=cis_s7"), Some(&battle));
    assert_eq!(choice.class_name, "cis_inf_droid");
    assert_eq!(choice.side, "cis_s7");
    assert_eq!(spawn_policy(&Query::parse("?side=rep9"), Some(&battle)).class_name, DEFAULT_UNIT);
}

#[test]
fn item_pools_past_what_a_battle_can_carry_are_trimmed() {
    let pools = |text: &str| {
        let world = crate::json::parse(&format!(r#"{{"missions":{{"m1c":{{"mission":{{"map":"m1c","pools":{text}}}}}}}}}"#)).unwrap();
        let mission = select_mission(&world, &Query::parse("?mission=m1c")).get("mission").cloned().unwrap();
        assert_eq!(mission.get("map").and_then(Value::as_str), Some("m1c"));
        ["mine", "powerupitem", "bullet"].map(|name| mission.get("pools").and_then(|p| p.get(name)).map(|v| to_number(Some(v))))
    };
    assert_eq!(pools(r#"{"mine":500,"powerupitem":300,"bullet":900}"#), [Some(128.), Some(128.), Some(900.)]);
    assert_eq!(pools(r#"{"mine":250}"#), [Some(128.), None, None]);
    assert_eq!(pools(r#"{"mine":200,"powerupitem":56}"#), [Some(200.), Some(56.), None], "a full table plays as authored");
}

#[test]
fn a_class_nobody_has_leaves_the_armies_and_never_the_locals() {
    let listed = |classes: &str| {
        let world = crate::json::parse(&format!(r#"{{"mission":{{"teams":{{"1":{{"classes":[{classes}]}},"3":{{"classes":[{classes}]}}}}}}}}"#)).unwrap();
        let out = fielded_classes(world, |name| name != "gone");
        ["1", "3"].map(|team| {
            let team = out.get("mission").and_then(|m| m.get("teams")).and_then(|t| t.get(team));
            team.and_then(|t| t.get("classes")).and_then(Value::as_array).unwrap()
                .iter().map(|c| class_name_of(c).and_then(Value::as_str).unwrap().to_string()).collect::<Vec<_>>()
        })
    };
    assert_eq!(listed(r#"["gone",10],["b",4]"#), [vec!["b"], vec!["gone", "b"]]);
    assert_eq!(listed(r#"["b",10],["gone",4]"#), [vec!["b"], vec!["b", "gone"]]);
    assert_eq!(listed(r#"["gone",10]"#), [vec!["gone"], vec!["gone"]], "an army with none left is refused by name");
}
