//! Every class of every side, every weapon it carries, under a set of actions: a
//! battle without a window per class, weapon and action, which records whether the
//! battle ended, panicked, refused a tick, could not publish the player's update,
//! recorded any simulation battle fault, or left the player's soldier with a
//! number that is not a number.
//!
//! `#[ignore]`: it reads prepared content, the 2005 game's from `BFE_SWBF2_CONTENT_DIR`
//! (or `BFE_SWBF2_PREPARED`) and the 2004 game's from `BFE_CONTENT_DIR`. When neither
//! is configured (public CI), the test states plainly that it ran nothing. When
//! configured, missing or unreadable game files, empty filters, bad shards, zero
//! executed runs, or any fault all fail the test.
//!
//! Optional:
//! - `SWEEP_SHARD=i/n`: this process takes every n-th class from the i-th (0 <= i < n).
//! - `SWEEP_ONLY=a,b`: only classes whose name contains one of these.
//! - `SWEEP_WEAPON=x`: only weapons whose name contains this.
//! - `SWEEP_ACTIONS=tap,hold`: only these actions (default: all of [`ACTIONS`]).
//! - `SWEEP_TICKS=600`: ticks each run lasts once the weapon is chosen.
//! - `SWEEP_BOTS=1`: bots on both sides (default: the player alone).
//! - `SWEEP_GAME=2004|2005`: one game only.
//! - `SWEEP_DIRECT=1`: the developer launch's direct spawn instead of the spawn screen.
//!
//! Each run prints one tab-separated row on standard output:
//! `SWEEP game side class mission weapon channel action result`, where the result is
//! `ok`, `refused: why` (the class cannot be played in any mission tried),
//! `ended at tick N: why` (the battle stopped), `panic: why`, `faults N: earliest reason`,
//! `world_faults N`, or `nan at tick N` (the player's soldier).
//!
//! `cargo test --release -p bfe-client --test client_suite -- weapon_sweep:: --ignored --nocapture`
use bfe_client::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use bfe_client::local::context::Native;
use bfe_client::local::launch::Prepared;
use bfe_client::local::runtime::Runtime;
use bfe_client::local::setup::{NativeSource, Source};
use bfe_client::local::thread::PublicationSlot;
use bfe_content::files::DirFiles;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_family::GameFamily;
use bfe_sim::abi::context::Context;
use bfe_sim::host::journal::Event;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options};
use std::collections::HashMap;
use std::ffi::OsString;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

/// What the player does with the chosen weapon, over and over.
pub const ACTIONS: [&str; 13] =
    ["tap", "hold", "charge", "reload", "spam", "switch", "jump", "roll", "crouch", "prone", "sprint", "zoom", "block"];

#[derive(Clone, Debug)]
struct Weapon {
    name: String,
    channel: u32,
    /// Its place among its channel's weapons (presses of "next" to reach it).
    index: u32,
}

#[derive(Clone, Debug)]
struct Class {
    game: GameFamily,
    side: String,
    name: String,
    weapons: Vec<Weapon>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SweepConfig {
    games: Vec<(GameFamily, PathBuf)>,
    shard: usize,
    shards: usize,
    only: Vec<String>,
    weapon_only: String,
    actions: Vec<String>,
    ticks: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConfigState {
    Unconfigured,
    Configured(SweepConfig),
}

fn game_name(game: GameFamily) -> &'static str {
    if game == GameFamily::Swbf2 { "2005" } else { "2004" }
}

fn parse_shard(raw: Option<&str>) -> Result<(usize, usize), String> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok((0, 1));
    };
    let Some((i_str, n_str)) = raw.split_once('/') else {
        return Err(format!("invalid SWEEP_SHARD {raw:?}: expected i/n"));
    };
    if n_str.contains('/') {
        return Err(format!("invalid SWEEP_SHARD {raw:?}: expected i/n"));
    }
    let shard: usize = i_str
        .parse()
        .map_err(|_| format!("invalid SWEEP_SHARD {raw:?}: shard index must be an unsigned integer"))?;
    let shards: usize = n_str
        .parse()
        .map_err(|_| format!("invalid SWEEP_SHARD {raw:?}: shard total must be a positive integer"))?;
    if shards == 0 || shard >= shards {
        return Err(format!("invalid SWEEP_SHARD {raw:?}: require 0 <= {shard} < {shards}"));
    }
    Ok((shard, shards))
}

fn parse_actions(raw: Option<&str>) -> Result<Vec<String>, String> {
    let Some(raw) = raw else {
        return Ok(ACTIONS.iter().map(|s| (*s).to_string()).collect());
    };
    let actions: Vec<String> = raw.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if actions.is_empty() {
        return Err("invalid SWEEP_ACTIONS: must name at least one action".into());
    }
    for action in &actions {
        if !ACTIONS.contains(&action.as_str()) {
            return Err(format!("invalid SWEEP_ACTIONS: unknown action {action:?}"));
        }
    }
    Ok(actions)
}

fn parse_ticks(raw: Option<&str>) -> Result<u32, String> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(600);
    };
    let ticks: u32 = raw.parse().map_err(|_| format!("invalid SWEEP_TICKS {raw:?}: expected positive integer"))?;
    if ticks == 0 {
        return Err("invalid SWEEP_TICKS: must be > 0".into());
    }
    Ok(ticks)
}

fn validate_game_root(game: GameFamily, root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err(format!("{} content path is configured but empty", game_name(game)));
    }
    if !root.is_dir() {
        return Err(format!("{} content directory is missing or unreadable: {}", game_name(game), root.display()));
    }
    let sides = root.join("sides");
    if !sides.is_dir() {
        return Err(format!("{} content directory lacks sides/: {}", game_name(game), sides.display()));
    }
    if game == GameFamily::Swbf1 {
        let maps = root.join("maps");
        if !maps.is_dir() {
            return Err(format!("2004 content directory lacks maps/: {}", maps.display()));
        }
        let has_map = std::fs::read_dir(&maps)
            .map_err(|e| format!("cannot read 2004 maps directory {}: {e}", maps.display()))?
            .flatten()
            .next()
            .is_some();
        if !has_map {
            return Err(format!("2004 maps directory is empty: {}", maps.display()));
        }
    } else {
        let missions_path = root.join("missions.json");
        let text = std::fs::read(&missions_path)
            .map_err(|e| format!("cannot read 2005 missions.json {}: {e}", missions_path.display()))?;
        let json: serde_json::Value = serde_json::from_slice(&text)
            .map_err(|e| format!("invalid JSON in 2005 missions.json {}: {e}", missions_path.display()))?;
        let playable = json["missions"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["plays"].as_bool() != Some(false) && m["id"].as_str().is_some_and(|id| id.starts_with("swbf2/")));
        if !playable {
            return Err(format!("2005 missions.json lists no playable missions: {}", missions_path.display()));
        }
    }
    Ok(())
}

fn load_config(mut get_env: impl FnMut(&str) -> Option<OsString>) -> Result<ConfigState, String> {
    let only_game = get_env("SWEEP_GAME")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !only_game.is_empty() && only_game != "2004" && only_game != "2005" {
        return Err(format!("invalid SWEEP_GAME {only_game:?}: expected 2004 or 2005"));
    }

    let raw_2004 = get_env("BFE_CONTENT_DIR");
    let raw_2005 = get_env("BFE_SWBF2_CONTENT_DIR").or_else(|| get_env("BFE_SWBF2_PREPARED"));
    if raw_2004.is_none() && raw_2005.is_none() {
        return Ok(ConfigState::Unconfigured);
    }

    let (shard, shards) = parse_shard(
        get_env("SWEEP_SHARD")
            .map(|v| v.to_string_lossy().into_owned())
            .as_deref(),
    )?;
    let actions = parse_actions(
        get_env("SWEEP_ACTIONS")
            .map(|v| v.to_string_lossy().into_owned())
            .as_deref(),
    )?;
    let ticks = parse_ticks(
        get_env("SWEEP_TICKS")
            .map(|v| v.to_string_lossy().into_owned())
            .as_deref(),
    )?;
    let only: Vec<String> = get_env("SWEEP_ONLY")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let weapon_only = get_env("SWEEP_WEAPON")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut games = Vec::new();
    for (game, name, raw) in [
        (GameFamily::Swbf1, "2004", raw_2004),
        (GameFamily::Swbf2, "2005", raw_2005),
    ] {
        if !only_game.is_empty() && only_game != name {
            continue;
        }
        if let Some(root) = raw {
            let path = PathBuf::from(root);
            validate_game_root(game, &path)?;
            games.push((game, path));
        }
    }
    if games.is_empty() {
        return Err(format!("SWEEP_GAME={only_game:?} matched no configured content directory"));
    }

    Ok(ConfigState::Configured(SweepConfig {
        games,
        shard,
        shards,
        only,
        weapon_only,
        actions,
        ticks,
    }))
}

/// The soldiers and heroes of every side in a prepared content folder.
fn classes(game: GameFamily, root: &Path) -> Result<Vec<Class>, String> {
    let sides_dir = root.join("sides");
    let entries = std::fs::read_dir(&sides_dir)
        .map_err(|e| format!("cannot read sides directory {}: {e}", sides_dir.display()))?;
    let mut sides: Vec<PathBuf> = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("error listing {}: {e}", sides_dir.display()))?
        .into_iter()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    sides.sort();

    let mut out = Vec::new();
    for dir in sides {
        let units_path = dir.join("units.json");
        if !units_path.exists() {
            continue;
        }
        let text = std::fs::read(&units_path)
            .map_err(|e| format!("cannot read {}: {e}", units_path.display()))?;
        let json: serde_json::Value = serde_json::from_slice(&text)
            .map_err(|e| format!("invalid JSON in {}: {e}", units_path.display()))?;
        let side = dir.file_name().unwrap().to_string_lossy().into_owned();
        let units = json.get("units").unwrap_or(&json);
        let Some(units) = units.as_object() else {
            return Err(format!("expected units object in {}", units_path.display()));
        };
        let mut names: Vec<&String> = units.keys().collect();
        names.sort();
        for name in names {
            if !(name.contains("_inf_") || name.contains("_hero_")) {
                continue;
            }
            let mut weapons = Vec::new();
            let mut counts = [0u32; 2];
            for weapon in units[name]["weapons"].as_array().into_iter().flatten() {
                let channel = weapon["channel"].as_f64().unwrap_or(0.0) as u32;
                let weapon_name = weapon["class"].as_str().or(weapon["weapon"].as_str()).unwrap_or("?").to_owned();
                // An award weapon replaces its ordinary one once earned; a fresh
                // soldier does not carry it, so "next" never reaches it.
                if weapon_name.contains("_award_") {
                    continue;
                }
                let index = counts[channel.min(1) as usize];
                counts[channel.min(1) as usize] += 1;
                weapons.push(Weapon { name: weapon_name, channel: channel.min(1), index });
            }
            out.push(Class { game, side: side.clone(), name: name.clone(), weapons });
        }
    }
    if out.is_empty() {
        return Err(format!("no playable soldier or hero classes found under {}", sides_dir.display()));
    }
    Ok(out)
}

/// The missions a class may be played in, ordered by likelihood.
fn candidates(game: GameFamily, root: &Path, class: &Class) -> Result<Vec<String>, String> {
    if game == GameFamily::Swbf1 {
        let maps_dir = root.join("maps");
        let entries = std::fs::read_dir(&maps_dir)
            .map_err(|e| format!("cannot read 2004 maps directory {}: {e}", maps_dir.display()))?;
        let mut maps: Vec<String> = entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("error reading 2004 maps directory {}: {e}", maps_dir.display()))?
            .into_iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        maps.sort();
        return Ok(maps);
    }
    let missions_path = root.join("missions.json");
    let text = std::fs::read(&missions_path)
        .map_err(|e| format!("cannot read {}: {e}", missions_path.display()))?;
    let json: serde_json::Value = serde_json::from_slice(&text)
        .map_err(|e| format!("invalid JSON in {}: {e}", missions_path.display()))?;
    let era = match class.side.as_str() {
        "rep" | "cis" => Some("cw"),
        "all" | "imp" => Some("gcw"),
        _ => None,
    };
    let hero = class.name.contains("_hero_");
    let marine = class.name.contains("_marine") || class.name.contains("_pilot");
    let mut ids: Vec<(u32, String)> = json["missions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["plays"].as_bool() != Some(false))
        .filter_map(|m| {
            let id = m["id"].as_str()?.strip_prefix("swbf2/")?.to_owned();
            let mut parts = id.split(':');
            let (_, mission_era, mode) = (parts.next()?, parts.next()?, parts.next()?);
            if era.is_some_and(|e| e != mission_era) && !(hero && mode == "eli") {
                return None;
            }
            let rank = match mode {
                "eli" if hero => 0,
                "hunt" if !hero && era.is_none() => 0,
                "ass" if marine => 1,
                "con" => 2,
                _ => 3,
            };
            Some((rank, id))
        })
        .collect();
    ids.sort();
    Ok(ids.into_iter().map(|(_, id)| id).collect())
}

struct Battle {
    context: Context,
    runtime: Runtime<Native>,
    slot: PublicationSlot,
}

fn bots() -> Bots {
    let on = std::env::var("SWEEP_BOTS").as_deref() == Ok("1");
    Bots::read(if on { "classic" } else { "off" }, "medium", "small")
}

fn direct() -> bool {
    std::env::var("SWEEP_DIRECT").as_deref() == Ok("1")
}

/// A mission and whether its run takes the direct spawn: `map:era:mode`, or that with
/// ` direct` after it for a class the spawn screen does not offer at the start (a 2005
/// class unlocked by points, such as the officers).
fn spawn_of(mission: &str) -> (&str, bool) {
    mission.strip_suffix(" direct").map_or((mission, direct()), |m| (m, true))
}

/// A battle with the class as the player's: on the spawn screen, as a player starts one
/// (or, with `SWEEP_DIRECT=1`, already on the field by the developer launch's direct spawn).
fn admit(class: &Class, root: &Path, mission: &str) -> Result<Battle, String> {
    let (mission, direct) = spawn_of(mission);
    // Hunt and Hero Assault can field soldiers from a different archive
    // (e.g. des for Jawas). Admission uses the mission era's team selectors.
    let teams = if mission.split(':').nth(1) == Some("cw") { ["rep", "cis"] } else { ["all", "imp"] };
    if class.game == GameFamily::Swbf2 && !teams.contains(&class.side.as_str()) {
        let [first, second] = teams;
        return admit_team(class, root, mission, direct, first).or_else(|why| {
            if why.contains("selected class is outside the mission roster") {
                admit_team(class, root, mission, direct, second)
            } else {
                Err(why)
            }
        });
    }
    admit_team(class, root, mission, direct, &class.side)
}

fn admit_team(class: &Class, root: &Path, mission: &str, direct: bool, side: &str) -> Result<Battle, String> {
    let context = Context::new();
    let mut options = Options {
        family: class.game,
        side: side.into(),
        unit: Some(class.name.clone()),
        seed: 7,
        bots: bots(),
        ..Options::default()
    };
    let (engine, admission) = if class.game == GameFamily::Swbf2 {
        let mut parts = mission.split(':');
        let (map, era, mode) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        options.map = map.into();
        options.mode = mode.into();
        let selection = MissionSelection { family: class.game, map: map.into(), era: era.into(), mode: mode.into(), seed: 7 };
        let preferences = MissionPreferences { direct_spawn: direct, ..Default::default() };
        let (mut prepared, _) = Prepared::developer_mission_in(context.clone(), root, &options, &selection, preferences)?;
        if !direct {
            prepared.engine.use_mission_spawn_screen();
        }
        (*prepared.engine, *prepared.admission)
    } else {
        options.map = mission.into();
        let files = DirFiles::from_resolved_root(root, class.game);
        let admitted = NativeSource { files: &files, options, spawn_screen: !direct }.admit(&context)?;
        (Native::new(context.clone(), &admitted)?, admitted)
    };
    let mut slot = PublicationSlot::new_preallocated();
    let runtime = Runtime::new_into_slot(engine, admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot)?;
    Ok(Battle { context, runtime, slot })
}

/// The class of the earliest soldier the battle fields after `seen` (the player's, with no bots).
fn spawned(context: &Context, seen: &mut usize) -> Option<String> {
    let mut class = None;
    let _ = context.world_host_journal(|journal| {
        for record in journal.since(*seen) {
            if let Event::Spawn { class_name, .. } = &record.event {
                class.get_or_insert(*class_name);
            }
        }
        *seen = journal.seq;
    });
    let id = class?;
    context.string(id).ok().map(|units| String::from_utf16_lossy(&units))
}

/// The input of one tick, `t` ticks after the weapon was chosen.
fn input(action: &str, channel: u32, t: u32, game: GameFamily) -> (u32, u32) {
    let (fire_held, fire, next) = if channel == 0 {
        (1 << ClientHeld::Primary as u32, 1 << ClientAction::FirePrimary as u32, 1 << ClientAction::NextPrimary as u32)
    } else {
        (1 << ClientHeld::Secondary as u32, 1 << ClientAction::FireSecondary as u32, 1 << ClientAction::NextSecondary as u32)
    };
    let tap = |period: u32| if t.is_multiple_of(period) { (fire_held, fire) } else { (0, 0) };
    let bit = |a: ClientAction| 1u32 << a as u32;
    let held = |h: ClientHeld| 1u32 << h as u32;
    match action {
        "tap" => tap(30),
        // Held from the start, pressed again every two seconds.
        "hold" => (fire_held, if t.is_multiple_of(120) { fire } else { 0 }),
        // Held for two seconds, released for half a second.
        "charge" => {
            let p = t % 150;
            (if p < 120 { fire_held } else { 0 }, if p == 0 { fire } else { 0 })
        }
        "reload" => {
            let p = t % 60;
            (if p < 4 { fire_held } else { 0 }, if p == 0 { fire } else if p == 30 { bit(ClientAction::Reload) } else { 0 })
        }
        // As fast as the button can go, held between presses: heat and an empty clip.
        "spam" => (fire_held, if t.is_multiple_of(4) { fire } else { 0 }),
        // Firing, and the next weapon of the channel chosen in the middle of it.
        "switch" => (fire_held, if t.is_multiple_of(90) { fire } else if t % 45 == 20 { next } else { 0 }),
        "jump" => {
            let p = t % 60;
            (if (5..20).contains(&p) { fire_held } else { 0 }, if p == 0 { bit(ClientAction::Jump) } else if p == 5 { fire } else { 0 })
        }
        "roll" => {
            let p = t % 90;
            let side = if p < 12 { held(ClientHeld::Left) } else { 0 };
            let firing = if (4..20).contains(&p) { fire_held } else { 0 };
            (side | firing, if p == 1 { bit(ClientAction::Roll) } else if p == 4 { fire } else { 0 })
        }
        "crouch" => {
            let (h, a) = tap(30);
            (h, a | if t == 0 { bit(ClientAction::Crouch) } else { 0 })
        }
        "prone" if game == GameFamily::Swbf1 => {
            let (h, a) = tap(30);
            (h, a | if t == 0 { bit(ClientAction::Prone) } else { 0 })
        }
        "sprint" => {
            let (h, a) = tap(30);
            (h | held(ClientHeld::Sprint) | held(ClientHeld::Forward), a)
        }
        "zoom" => {
            let (h, a) = tap(30);
            (h, a | if t == 0 { bit(ClientAction::Zoom) } else { 0 })
        }
        "block" => {
            let (h, a) = tap(30);
            (h | held(ClientHeld::Block), a)
        }
        _ => (0, 0),
    }
}

fn format_run_result(result: Option<String>, pub_faults: u32, earliest_pub: Option<&str>, world_faults: u32) -> String {
    let mut parts = Vec::new();
    if let Some(result) = result {
        parts.push(result);
    }
    if pub_faults > 0 {
        parts.push(format!("faults {pub_faults}: {}", earliest_pub.unwrap_or_default()));
    }
    if world_faults > 0 {
        parts.push(format!("world_faults {world_faults}"));
    }
    if parts.is_empty() {
        "ok".into()
    } else {
        parts.join("; ")
    }
}

fn is_failure(result: &str) -> bool {
    result.starts_with("ended")
        || result.starts_with("panic")
        || result.starts_with("nan")
        || result.starts_with("faults")
        || result.starts_with("world_faults")
        || result.contains("; faults ")
        || result.contains("; world_faults ")
}

/// One run: the class in the mission, the weapon chosen, the action for `ticks` ticks.
fn run(class: &Class, root: &Path, mission: &str, weapon: &Weapon, action: &str, ticks: u32) -> String {
    let mut battle = match admit(class, root, mission) {
        Ok(battle) => battle,
        Err(error) => return format!("refused: {error}"),
    };
    let direct = spawn_of(mission).1;
    let next = if weapon.channel == 0 { ClientAction::NextPrimary } else { ClientAction::NextSecondary };
    let (mut seen, mut alive_at, mut result) = (0usize, None::<u32>, None::<String>);
    let (mut tick, mut requested) = (0u32, false);
    while result.is_none() {
        tick += 1;
        if alive_at.is_none() {
            // Admission's own spawn (taken back for the spawn screen) is not the player's.
            let fielded = spawned(&battle.context, &mut seen).filter(|_| direct || requested);
            if let Some(name) = fielded {
                if name != class.name {
                    result = Some(format!("refused: fielded {name}"));
                    break;
                }
                alive_at = Some(tick);
            } else if !direct && tick % 60 == 2 {
                // The spawn screen's choice: this class, at whichever post the battle offers.
                let team = battle.runtime.own_team();
                if let Err(error) = battle.runtime.spawn_human(team, &class.name, "") {
                    result = Some(format!("refused: spawn: {error}"));
                    break;
                }
                requested = true;
            } else if tick > 1500 {
                result = Some("refused: the player was never fielded".into());
                break;
            }
        }
        let (mut held, mut actions) = (0u32, 0u32);
        let mut done = false;
        if let Some(at) = alive_at {
            // Choose the weapon: one press of "next" every 20 ticks, then act.
            let since = tick - at;
            let start = 30 + 20 * weapon.index;
            if since >= 30 && since < start && (since - 30).is_multiple_of(20) {
                actions |= 1 << next as u32;
            }
            if since >= start + 10 {
                let t = since - start - 10;
                (held, actions) = input(action, weapon.channel, t, class.game);
                done = t >= ticks;
            }
        }
        if done {
            break;
        }
        let rt = &mut battle.runtime;
        let next_tick = rt.tick() + 1.0;
        let command = ClientCommand {
            tick: next_tick,
            sequence: next_tick,
            generation: battle.slot.infantry.map_or(1.0, |s| s.generation),
            held,
            actions,
            look_count: 1,
            has_aspect: true,
            aspect: 16.0 / 9.0,
            has_mouse_scale: true,
            mouse_scale: 1.0,
            ..Default::default()
        };
        let flight = ClientFlightCommand { scale: 1.0, curve: 1.0, ..Default::default() };
        if let Err(error) = rt.submit(&command, &ClientLook::default(), &flight, rt.tick(), None, false) {
            result = Some(format!("ended at tick {tick}: input refused: {error}"));
            break;
        }
        if let Err(error) = rt.step_into_slot(&mut battle.slot) {
            result = Some(format!("ended at tick {tick}: {error}"));
            break;
        }
        let mut nan = false;
        let _ = battle.context.owned(|w| {
            w.visit_infantry(|_, human, health, position, yaw| {
                if human && !(health.is_finite() && yaw.is_finite() && position.iter().all(|n| n.is_finite())) {
                    nan = true;
                }
            })
        });
        if nan {
            result = Some(format!("nan at tick {tick}"));
        }
    }
    let (pub_faults, earliest_pub) = battle.runtime.publication_faults();
    let earliest_pub = earliest_pub.map(str::to_owned);
    // A world whose counter cannot be read fails the run: never a vacuous 0.
    let world_faults = match battle.runtime.battle_faults() {
        Ok(count) => count,
        Err(error) => {
            let unreadable = format!("world_faults unreadable: {error}");
            result = Some(match result {
                Some(earlier) => format!("{earlier}; {unreadable}"),
                None => unreadable,
            });
            0
        }
    };
    battle.runtime.close();
    let _ = battle.context.dispose();
    format_run_result(result, pub_faults, earliest_pub.as_deref(), world_faults)
}

fn row(class: &Class, mission: &str, weapon: &str, channel: u32, action: &str, result: &str) {
    println!(
        "SWEEP\t{}\t{}\t{}\t{mission}\t{weapon}\t{channel}\t{action}\t{}",
        game_name(class.game),
        class.side,
        class.name,
        result.replace(['\t', '\n'], " ")
    );
}

fn filter_classes(all: Vec<Class>, config: &SweepConfig) -> Vec<Class> {
    let mut out = Vec::new();
    let mut index = 0usize;
    for class in all {
        if !config.only.is_empty() && !config.only.iter().any(|o| class.name.contains(o.as_str())) {
            continue;
        }
        index += 1;
        if (index - 1) % config.shards != config.shard {
            continue;
        }
        out.push(class);
    }
    out
}

/// The configured games that ran no weapon-action at all: every game the run asked for must run
/// something. A game counts as asked for when a class of it was selected, or, with no class or
/// weapon filter, whenever its files are configured (the shards deal classes round the list, so
/// each one gets classes of both games).
fn games_without_runs(config: &SweepConfig, selected: &[Class], ran: &HashMap<GameFamily, usize>) -> Vec<&'static str> {
    let unfiltered = config.only.is_empty() && config.weapon_only.is_empty();
    config
        .games
        .iter()
        .map(|(game, _)| *game)
        .filter(|game| unfiltered || selected.iter().any(|class| class.game == *game))
        .filter(|game| ran.get(game).copied().unwrap_or(0) == 0)
        .map(game_name)
        .collect()
}

/// Every class's weapons under every action; the rows are the result. It fails if
/// game files are configured but missing/unreadable, if a filter matches nothing or
/// zero runs execute, on a bad shard value, or if any run ended, panicked, left a
/// NaN, or recorded any publication or simulation battle fault.
#[test]
#[ignore = "requires prepared content in BFE_SWBF2_CONTENT_DIR and/or BFE_CONTENT_DIR"]
fn every_class_every_weapon_every_action() {
    let config = match load_config(|key| std::env::var_os(key)) {
        Ok(ConfigState::Unconfigured) => {
            eprintln!("weapon_sweep: no game files configured (set BFE_CONTENT_DIR and/or BFE_SWBF2_CONTENT_DIR); ran nothing");
            return;
        }
        Ok(ConfigState::Configured(config)) => config,
        Err(error) => panic!("weapon_sweep configuration error: {error}"),
    };

    let mut all_classes = Vec::new();
    for (game, root) in &config.games {
        let game_classes = classes(*game, root)
            .unwrap_or_else(|e| panic!("weapon_sweep failed to load {} classes: {e}", game_name(*game)));
        all_classes.extend(game_classes);
    }
    let selected_classes = filter_classes(all_classes, &config);
    assert!(
        !selected_classes.is_empty(),
        "weapon_sweep: filters matched no classes (SWEEP_ONLY={:?}, SWEEP_SHARD={}/{})",
        config.only,
        config.shard,
        config.shards
    );

    let roots: HashMap<GameFamily, &Path> = config.games.iter().map(|(g, p)| (*g, p.as_path())).collect();
    let mut missions: HashMap<(GameFamily, String, String), String> = HashMap::new();
    let mut failures = Vec::new();
    let mut ran = 0usize;
    let mut ran_by_game: HashMap<GameFamily, usize> = HashMap::new();

    for class in &selected_classes {
        let root = roots[&class.game];
        let cache_key = (class.game, class.side.clone(), class.name.clone());
        // Pick the earliest mission that fields the class.
        let mission = match missions.get(&cache_key) {
            Some(mission) => mission.clone(),
            None => {
                let mut found = None;
                let mut why = String::from("no mission");
                // Through the spawn screen before direct spawn: a class the spawn screen
                // does not offer at the start runs by direct spawn, marked so in the table.
                let mut listed = candidates(class.game, root, class)
                    .unwrap_or_else(|e| panic!("weapon_sweep failed to list {} missions: {e}", game_name(class.game)));
                let mut unfielded = Vec::new();
                let mut at = 0;
                while at < listed.len() {
                    let candidate = listed[at].clone();
                    at += 1;
                    let probe = Weapon { name: String::new(), channel: 0, index: 0 };
                    let result = catch_unwind(AssertUnwindSafe(|| run(class, root, &candidate, &probe, "none", 1)))
                        .unwrap_or_else(|_| "panic".into());
                    if !result.starts_with("refused") {
                        found = Some(candidate);
                        break;
                    }
                    if result.contains("never fielded") && !candidate.ends_with(" direct") && !direct() {
                        unfielded.push(format!("{candidate} direct"));
                    }
                    why = result;
                    if at == listed.len() {
                        listed.append(&mut unfielded);
                    }
                }
                match found {
                    Some(mission) => {
                        missions.insert(cache_key, mission.clone());
                        mission
                    }
                    None => {
                        row(class, "-", "-", 0, "-", &why);
                        continue;
                    }
                }
            }
        };
        for weapon in &class.weapons {
            if !config.weapon_only.is_empty() && !weapon.name.contains(&config.weapon_only) {
                continue;
            }
            for action in &config.actions {
                if action == "prone" && class.game == GameFamily::Swbf2 {
                    continue;
                }
                ran += 1;
                *ran_by_game.entry(class.game).or_default() += 1;
                let result = catch_unwind(AssertUnwindSafe(|| run(class, root, &mission, weapon, action, config.ticks)))
                    .unwrap_or_else(|panic| {
                        let why = panic
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_default();
                        format!("panic: {why}")
                    });
                row(class, &mission, &weapon.name, weapon.channel, action, &result);
                if is_failure(&result) {
                    failures.push(format!("{} {} {action}: {result}", class.name, weapon.name));
                }
            }
        }
    }
    assert!(
        ran > 0,
        "weapon_sweep: zero weapon-action runs executed (SWEEP_ONLY={:?}, SWEEP_WEAPON={:?}, SWEEP_SHARD={}/{})",
        config.only,
        config.weapon_only,
        config.shard,
        config.shards
    );
    let idle = games_without_runs(&config, &selected_classes, &ran_by_game);
    assert!(idle.is_empty(), "weapon_sweep: configured game(s) {idle:?} ran no weapon-action (every class refused or none selected)");
    assert!(failures.is_empty(), "{} runs failed:\n{}", failures.len(), failures.join("\n"));
}

#[cfg(test)]
mod harness_honesty_tests {
    use super::*;

    fn env_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl FnMut(&str) -> Option<OsString> + 'a {
        move |key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| OsString::from(v))
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe_weapon_sweep_test_{}_{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unconfigured_environment_reports_unconfigured_cleanly() {
        let state = load_config(env_map(&[])).expect("unconfigured env must not error");
        assert_eq!(state, ConfigState::Unconfigured);
    }

    #[test]
    fn missing_empty_or_unreadable_configured_game_files_fail() {
        assert!(load_config(env_map(&[("BFE_CONTENT_DIR", "")])).is_err());
        assert!(load_config(env_map(&[("BFE_SWBF2_CONTENT_DIR", "")])).is_err());
        assert!(load_config(env_map(&[("BFE_CONTENT_DIR", "/nonexistent/path/bfe_missing_2004")])).is_err());
        assert!(load_config(env_map(&[("BFE_SWBF2_CONTENT_DIR", "/nonexistent/path/bfe_missing_2005")])).is_err());

        // Directory with sides/ but missing maps/ (2004) or missions.json (2005) must fail.
        let dir2004 = temp_dir("missing_maps");
        std::fs::create_dir_all(dir2004.join("sides")).unwrap();
        assert!(validate_game_root(GameFamily::Swbf1, &dir2004).is_err());
        let _ = std::fs::remove_dir_all(&dir2004);

        let dir2005 = temp_dir("missing_missions");
        std::fs::create_dir_all(dir2005.join("sides")).unwrap();
        assert!(validate_game_root(GameFamily::Swbf2, &dir2005).is_err());
        std::fs::write(dir2005.join("missions.json"), "{invalid json").unwrap();
        assert!(validate_game_root(GameFamily::Swbf2, &dir2005).is_err());
        std::fs::write(dir2005.join("missions.json"), r#"{"missions":[]}"#).unwrap();
        assert!(validate_game_root(GameFamily::Swbf2, &dir2005).is_err());
        let _ = std::fs::remove_dir_all(&dir2005);

        // Corrupt units.json or empty sides/ must fail in classes().
        let dir_corrupt = temp_dir("corrupt_units");
        std::fs::create_dir_all(dir_corrupt.join("sides/all")).unwrap();
        assert!(classes(GameFamily::Swbf2, &dir_corrupt).is_err());
        std::fs::write(dir_corrupt.join("sides/all/units.json"), "{not json").unwrap();
        assert!(classes(GameFamily::Swbf2, &dir_corrupt).is_err());
        let _ = std::fs::remove_dir_all(&dir_corrupt);
    }

    #[test]
    fn hero_assault_can_field_classes_from_the_other_era() {
        let dir = temp_dir("hero_assault");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("missions.json"), r#"{"missions":[
            {"id":"swbf2/tat2:gcw:con"}, {"id":"swbf2/tat2:gcw:eli"}, {"id":"swbf2/tat2:cw:con"}
        ]}"#).unwrap();
        let mut unit = Class { game: GameFamily::Swbf2, side: "cis".into(), name: "cis_hero_countdooku".into(), weapons: vec![] };
        assert_eq!(candidates(unit.game, &dir, &unit).unwrap(), ["tat2:gcw:eli", "tat2:cw:con"]);
        unit.name = "cis_inf_rifleman".into();
        assert_eq!(candidates(unit.game, &dir, &unit).unwrap(), ["tat2:cw:con"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_shard_game_action_and_tick_values_fail() {
        for bad in ["0/0", "1/0", "4/4", "5/4", "abc", "1/", "/4", "-1/4", "0/1/2"] {
            assert!(parse_shard(Some(bad)).is_err(), "expected shard {bad:?} to fail");
        }
        assert_eq!(parse_shard(None).unwrap(), (0, 1));
        assert_eq!(parse_shard(Some("")).unwrap(), (0, 1));
        assert_eq!(parse_shard(Some("0/1")).unwrap(), (0, 1));
        assert_eq!(parse_shard(Some("3/4")).unwrap(), (3, 4));

        assert!(parse_actions(Some("")).is_err());
        assert!(parse_actions(Some("tap,not_an_action")).is_err());
        assert_eq!(parse_actions(Some("tap,hold")).unwrap(), vec!["tap", "hold"]);

        assert!(parse_ticks(Some("0")).is_err());
        assert!(parse_ticks(Some("abc")).is_err());
        assert_eq!(parse_ticks(Some("120")).unwrap(), 120);

        let dir = temp_dir("game_filter");
        std::fs::create_dir_all(dir.join("sides")).unwrap();
        std::fs::write(dir.join("missions.json"), r#"{"missions":[{"id":"swbf2/tat2:gcw:con","plays":true}]}"#).unwrap();
        let dir_str = dir.to_string_lossy().into_owned();
        assert!(load_config(env_map(&[("BFE_SWBF2_CONTENT_DIR", &dir_str), ("SWEEP_GAME", "2004")])).is_err());
        assert!(load_config(env_map(&[("BFE_SWBF2_CONTENT_DIR", &dir_str), ("SWEEP_GAME", "2099")])).is_err());
        assert!(load_config(env_map(&[("BFE_SWBF2_CONTENT_DIR", &dir_str), ("SWEEP_SHARD", "0/0")])).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_matching_nothing_yields_empty_selection_and_faults_are_failures() {
        let sample = vec![Class {
            game: GameFamily::Swbf2,
            side: "all".into(),
            name: "all_inf_sniper".into(),
            weapons: vec![Weapon { name: "all_weap_inf_sniper_rifle".into(), channel: 0, index: 0 }],
        }];
        let cfg = SweepConfig {
            games: Vec::new(),
            shard: 0,
            shards: 1,
            only: vec!["nonexistent_class".into()],
            weapon_only: String::new(),
            actions: vec!["tap".into()],
            ticks: 60,
        };
        assert!(filter_classes(sample, &cfg).is_empty());

        // Every fault and failure form must be classified as a failure.
        for bad in [
            "ended at tick 70: Invalid unit presentation number",
            "panic: index out of bounds",
            "nan at tick 12",
            "faults 1: invalid weapon state number",
            "faults 59: invalid weapon state number",
            "world_faults 1",
            "faults 2: bad; world_faults 1",
            "ended at tick 10: bad; world_faults 1",
            "world_faults unreadable: context poisoned",
            "nan at tick 3; world_faults unreadable: context poisoned",
        ] {
            assert!(is_failure(bad), "must treat {bad:?} as a failure");
        }
        assert!(!is_failure("ok"));
        assert!(!is_failure("refused: invalid player class"));
        assert_eq!(format_run_result(None, 0, None, 0), "ok");
        assert_eq!(format_run_result(None, 3, Some("bad"), 0), "faults 3: bad");
        assert_eq!(format_run_result(None, 0, None, 2), "world_faults 2");
        assert_eq!(format_run_result(None, 1, Some("bad"), 2), "faults 1: bad; world_faults 2");
    }

    #[test]
    fn a_configured_game_that_ran_nothing_fails_the_sweep() {
        let class = |game, name: &str| Class { game, side: "all".into(), name: name.into(), weapons: Vec::new() };
        let selected = vec![class(GameFamily::Swbf1, "all_inf_soldier"), class(GameFamily::Swbf2, "all_inf_rifleman")];
        let mut cfg = SweepConfig {
            games: vec![(GameFamily::Swbf1, PathBuf::from("a")), (GameFamily::Swbf2, PathBuf::from("b"))],
            shard: 0,
            shards: 1,
            only: Vec::new(),
            weapon_only: String::new(),
            actions: vec!["tap".into()],
            ticks: 60,
        };
        let ran = |pairs: &[(GameFamily, usize)]| pairs.iter().copied().collect::<HashMap<_, _>>();
        // Both games ran: nothing idle.
        assert!(games_without_runs(&cfg, &selected, &ran(&[(GameFamily::Swbf1, 13), (GameFamily::Swbf2, 12)])).is_empty());
        // 2004 ran but every 2005 class was refused: the sweep must fail on 2005.
        assert_eq!(games_without_runs(&cfg, &selected, &ran(&[(GameFamily::Swbf1, 13)])), vec!["2005"]);
        // Unfiltered, a configured game with no selected class at all still counts.
        assert_eq!(games_without_runs(&cfg, &selected[..1], &ran(&[(GameFamily::Swbf1, 13)])), vec!["2005"]);
        // A class filter that selects only 2004 classes asks nothing of 2005.
        cfg.only = vec!["all_inf_soldier".into()];
        assert!(games_without_runs(&cfg, &selected[..1], &ran(&[(GameFamily::Swbf1, 13)])).is_empty());
    }
}

/// The caster spends ammunition on release. Its bolt must reach the client even
/// on a miss, when no target can produce a hit or a damage effect of its own.
#[test]
#[ignore = "requires prepared Battlefront II content"]
fn hoth_arc_caster_publishes_a_bolt_on_release() {
    check_arc_caster("imp_inf_dark_trooper", "hot1:gcw:con direct");
}

#[test]
#[ignore = "requires prepared Battlefront II content"]
fn jawa_arc_caster_publishes_a_bolt_on_release() {
    check_arc_caster("tat_inf_jawa", "tat2:gcw:hunt direct");
}

fn check_arc_caster(name: &str, mission: &str) {
    use bfe_sim::host::journal::Presentation;
    let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let class = classes(GameFamily::Swbf2, &root).unwrap().into_iter()
        .find(|c| c.name == name).unwrap();
    let mut battle = admit(&class, &root, mission).unwrap();
    let mut seen = 0;
    let mut shots = Vec::new();
    let mut bolts = Vec::new();
    let mut names = Vec::new();
    for t in 0u32..360 {
        let (held, actions) = t.checked_sub(60).map_or((0, 0), |t| input("charge", 0, t, class.game));
        step_command(&mut battle, held, actions);
        battle.context.world_host_journal(|journal| {
            for record in journal.since(seen) {
                match record.event {
                    Event::Shot { source, .. } => shots.push((t, source)),
                    Event::Presentation(Presentation::Lightning { owner, channel: Some(0.), from, to, charge, name }) => {
                        assert!(charge > 0. && from != to);
                        bolts.push((t, owner));
                        names.push(name);
                    }
                    _ => {}
                }
            }
            seen = journal.seq;
        }).unwrap();
    }
    eprintln!("Caster shots {shots:?}, bolts {bolts:?}");
    assert_eq!(shots.len(), 2);
    assert_eq!(bolts, shots);
    for effect in names {
        assert_eq!(String::from_utf16(&battle.context.string(effect).unwrap()).unwrap(), "com_sfx_lightning");
    }
    assert_eq!(battle.runtime.publication_faults().0, 0);
}

/// The commander carries one Rally charge. The screen and the power must spend
/// the same round on release, after the initial salvo delay.
#[test]
#[ignore = "requires prepared Battlefront II content"]
fn commander_rally_consumes_the_visible_charge() {
    let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let class = classes(GameFamily::Swbf2, &root).unwrap().into_iter()
        .find(|c| c.name == "rep_inf_ep3_officer").unwrap();
    let mut battle = admit(&class, &root, "kam1:cw:con direct").unwrap();
    let mut changes = Vec::new();
    for t in 0u32..180 {
        let (held, actions) = if t == 60 { input("tap", 1, 0, class.game) } else { (0, 0) };
        step_command(&mut battle, held, actions);
        battle.context.owned(|world| world.visit_screen_soldiers(|s| {
            if s.human && s.alive {
                let weapon = s.slots[1].unwrap();
                if changes.last().is_none_or(|&(_, rounds)| rounds != weapon.rounds) {
                    eprintln!("Tick {t} {} {:?} reserve {:?}", weapon.name, weapon.rounds, weapon.reserve);
                    changes.push((t, weapon.rounds));
                }
            }
        })).unwrap();
    }
    assert!(matches!(changes.as_slice(), [(0..=59, Some(1)), (83..=85, Some(0))]), "{changes:?}");
    assert_eq!(battle.runtime.publication_faults().0, 0);
}

fn step_command(battle: &mut Battle, held: u32, actions: u32) {
    let tick = battle.runtime.tick() + 1.;
    let command = ClientCommand {
        tick,
        sequence: tick,
        generation: battle.slot.infantry.map_or(1., |s| s.generation),
        held, actions, look_count: 1, has_aspect: true, aspect: 16. / 9.,
        has_mouse_scale: true, mouse_scale: 1., ..Default::default()
    };
    let flight = ClientFlightCommand { scale: 1., curve: 1., ..Default::default() };
    battle.runtime.submit(&command, &ClientLook::default(), &flight, tick - 1., None, false).unwrap();
    battle.runtime.step_into_slot(&mut battle.slot).unwrap();
}

/// PC Kamino Conquest, Clone Trooper. The rifle stopped consuming rounds
/// during a jump even with fire already held. An airborne tap was discarded,
/// and a held burst continued after landing without a second press.
#[test]
#[ignore = "requires prepared Battlefront II content"]
fn kamino_clone_rifle_pauses_a_burst_and_discards_an_airborne_tap() {
    let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let class = classes(GameFamily::Swbf2, &root).unwrap().into_iter()
        .find(|c| c.name == "rep_inf_ep3_rifleman").unwrap();
    let mut battle = admit(&class, &root, "kam1:cw:con direct").unwrap();
    let mut last = None;
    let mut floor = 0.;
    let mut jumps = 0;
    let mut above = false;
    let mut before = false;
    let mut after = false;
    for t in 0..300 {
        let mut actions = 0;
        if t == 60 || t == 210 { actions |= 1 << ClientAction::Jump as u32; }
        if t == 30 || t == 217 { actions |= 1 << ClientAction::FirePrimary as u32; }
        let held = if (30..145).contains(&t) || (217..225).contains(&t) { 1 << ClientHeld::Primary as u32 } else { 0 };
        step_command(&mut battle, held, actions);
        let mut sample = None;
        battle.context.owned(|world| world.visit_screen_soldiers(|s| {
            if s.human && s.alive {
                sample = Some((s.position[1], s.slots[0].unwrap().rounds.unwrap()));
            }
        })).unwrap();
        let (height, rounds) = sample.unwrap();
        if t < 60 { floor = height; }
        let in_air = height > floor + 0.01;
        if in_air && !above { jumps += 1; }
        if t == 217 || t == 224 { assert!(in_air, "tap must be airborne"); }
        if last.is_some_and(|r| rounds < r) {
            assert!(!in_air && t < 210, "shot at tick {t}, height {height}, rounds {rounds}");
            before |= t < 60;
            after |= jumps == 1;
        }
        last = Some(rounds);
        above = in_air;
    }
    assert_eq!(jumps, 2);
    assert!(before && after && !above);
    assert_eq!(battle.runtime.publication_faults().0, 0);
}
