//! `bfe-parity`: sets battles up headless from a player's prepared game files,
//! reads the numbers the live world uses (`bfe_sim::parity`) and writes the
//! parity table (JSON) and the public page (`docs/parity.md`).
//!
//! ```text
//! bfe-parity [--swbf1 DIR] [--maps all|nab2:rep,...] [--swbf2 DIR] [--missions all|tat2:gcw:eli,...]
//!            [--behaviour MEASURED.txt] [--json OUT.json] [--page OUT.md] [--unmatched]
//! bfe-parity --from TABLE.json[,TABLE.json] --page OUT.md
//! bfe-parity --constants RUST_DIR
//! ```
//!
//! `--swbf1` is a prepared 2004 content folder (default: `BFE_CONTENT_DIR`),
//! `--swbf2` a prepared 2005 one, its `swbf2/.content` folder (default:
//! `BFE_SWBF2_CONTENT`). `--maps all` (the default) reads every 2004 map once
//! per era it has (a Republic and an Alliance battle); `--missions all` (the
//! default) every 2005 mission the folder offers. `--behaviour` names the output of the behaviour test
//! (`swbf2_parity_behaviour`), whose measurements the page sets beside the original game's. Every battle is set up with no bots,
//! every class it loads is given one body, and nothing is stepped: the
//! numbers are those the battle starts with. A battle is never written to.
#![forbid(unsafe_code)]

use bfe_family::GameFamily;
use bfe_parity::data::{self, Family};
use bfe_parity::{join, Live, Row};
use bfe_sim::world::admit::mission::{admit_developer_mission, MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options};
use bfe_sim::world::owner::World;
use std::path::{Path, PathBuf};

const HARNESS: [(&str, &str); 6] = [
    ("sim/src/parity.rs", include_str!("../../sim/src/parity.rs")),
    ("bfe-parity/src/main.rs", include_str!("main.rs")),
    ("bfe-parity/src/lib.rs", include_str!("lib.rs")),
    ("bfe-parity/src/data.rs", include_str!("data.rs")),
    ("bfe-parity/src/page.rs", include_str!("page.rs")),
    ("bfe-parity/src/behaviour.rs", include_str!("behaviour.rs")),
];

fn digest() -> String {
    bfe_parity::page::harness_digest(|file| HARNESS.iter().find(|(f, _)| *f == file).map(|(_, t)| (*t).to_string()))
        .expect("every harness file is built in")
}

/// The live numbers of a set-up battle, with every soldier class of the data
/// that the battle loads given a body first.
fn live_of(world: &mut World, prefix: &str, records: &data::Records) -> Vec<Live> {
    let soldiers = records.units_of(&["soldier", "walkerdroid"]);
    let refused = bfe_sim::parity::spawn_classes(world, &soldiers);
    eprintln!("{prefix}: {} of {} soldier classes of the data loaded", soldiers.len() - refused.len(), soldiers.len());
    bfe_sim::parity::live(world)
        .into_iter()
        .map(|v| {
            let subject = if matches!(v.area, "post" | "team" | "pad" | "turret" | "ground turret") { format!("{prefix}/{}", v.subject) } else { v.subject };
            Live { area: v.area.into(), subject, key: v.key, value: v.value, rule: v.rule.into() }
        })
        .collect()
}

/// Names, per area, the live subjects the data has no record of (with
/// `--unmatched`): classes the engine builds itself, or a naming gap.
fn report_unmatched(battle: &str, live: &[Live], records: &data::Records) {
    if !std::env::args().any(|a| a == "--unmatched") {
        return;
    }
    let mut by: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for l in live {
        let Some(kind) = data::Kind::of_area(&l.area) else { continue };
        if records.get(kind, &l.subject).is_none() {
            let list = by.entry(l.area.as_str()).or_default();
            if !list.contains(&l.subject.as_str()) {
                list.push(&l.subject);
            }
        }
    }
    for (area, list) in by {
        eprintln!("{battle}: {} {area} subjects without data: {}", list.len(), list.join(" "));
    }
}

fn swbf1_battle(root: &Path, map: &str, side: &str) -> Result<Vec<Row>, String> {
    let files = bfe_content::files::DirFiles::new(root, GameFamily::Swbf1);
    let options = Options { map: map.into(), side: side.into(), seed: 1, bots: Bots::read("off", "medium", "full"), ..Default::default() };
    let mut world = World::new();
    bfe_sim::world::admit::admit(&mut world, &files, &options).map_err(|e| format!("{map}: {e:?}"))?;
    let label = format!("{map}:{side}");
    let records = data::swbf1(root, map, side);
    let live = live_of(&mut world, &label, &records);
    report_unmatched(&label, &live, &records);
    Ok(join(Family::Swbf1, &label, &live, &records))
}

fn swbf2_battle(root: &Path, sides: &data::Records, spec: &str) -> Result<Vec<Row>, String> {
    let parts: Vec<&str> = spec.split(':').collect();
    let [map, era, mode] = parts[..] else { return Err(format!("{spec}: a mission is map:era:mode")) };
    let side = if era == "cw" { "rep" } else { "all" };
    let files = bfe_content::files::DirFiles::from_resolved_root(root, GameFamily::Swbf2);
    let selection = MissionSelection { family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: mode.into(), seed: 1 };
    let options = Options {
        family: GameFamily::Swbf2,
        map: map.into(),
        side: side.into(),
        mode: mode.into(),
        seed: 1,
        heroes: true,
        bots: Bots::read("classic", "medium", "full"),
        ..Default::default()
    };
    let preferences = MissionPreferences { bots_per_team: Some(0), ..Default::default() };
    let mut world = World::new();
    admit_developer_mission(&mut world, &files, &options, &selection, preferences).map_err(|e| format!("{spec}: {e:?}"))?;
    let mut records = sides.clone();
    // The mission's script: the map, the era's letter and the mode (`tat2g_eli`).
    let script = format!("{map}{}_{mode}", if era == "cw" { 'c' } else { 'g' });
    data::swbf2_map(&mut records, root, map, &script);
    let mut live = live_of(&mut world, map, &records);
    if let Some(view) = world.mission_view() {
        use bfe_sim::battle::rules::events::Reinforcements;
        for (&team, setup) in &view.host.setup.teams {
            let Some(requested) = setup.initial_reinforcements else { continue };
            let expected = match requested { Reinforcements::Finite(n) => f64::from(n), Reinforcements::Unlimited => -1.0 };
            let subject = format!("{spec}/team{team}");
            records.insert(data::Kind::Team, &subject, data::Record {
                fields: vec![("reinforcements".into(), expected.to_string())], file: script.clone(), base: String::new(),
            });
            if let Some(tickets) = view.battle.reinforcements.at(f64::from(team)) {
                live.push(Live { area: "team".into(), subject, key: "reinforcements".into(), value: tickets, rule: "opening mission tickets".into() });
            }
        }
    }
    report_unmatched(spec, &live, &records);
    Ok(join(Family::Swbf2, spec, &live, &records))
}

/// The constant inventory (`bfe_parity::constants`) of a workspace folder:
/// per crate, per module of the simulation, and the files with the most
/// numbers that carry no note of where they came from.
fn inventory(rust: &Path) {
    use bfe_parity::constants::{scan, Counts};
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if path.is_dir() {
                if !matches!(name.as_str(), "tests" | "gen" | "gen_test" | "benches" | "examples" | "target") {
                    walk(&path, out);
                }
            } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }
    let mut crates: Vec<PathBuf> = std::fs::read_dir(rust).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.join("src").is_dir()).collect()).unwrap_or_default();
    crates.sort();
    let mut by_crate: Vec<(String, Counts)> = Vec::new();
    let mut by_module: std::collections::BTreeMap<String, Counts> = std::collections::BTreeMap::new();
    let mut by_file: Vec<(String, Counts)> = Vec::new();
    for krate in crates {
        let name = krate.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut files = Vec::new();
        walk(&krate.join("src"), &mut files);
        let mut total = Counts::default();
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let counts = Counts::of(&scan(&text));
            total.add(&counts);
            let relative = file.strip_prefix(rust).unwrap_or(&file).to_string_lossy().replace('\\', "/");
            if name == "sim" {
                let module = relative.trim_start_matches("sim/src/").split('/').next().unwrap_or("").trim_end_matches(".rs").to_string();
                by_module.entry(module).or_default().add(&counts);
            }
            by_file.push((relative, counts));
        }
        by_crate.push((name, total));
    }
    let row = |name: &str, c: &Counts| {
        println!(
            "| {name} | {} | {} | {} | {} | {} | {} | {} | {} |",
            c.named_sourced, c.named_noted, c.named_bare, c.provisional, c.data_defaults, c.inline_noted, c.inline_bare, c.unsourced()
        )
    };
    let head = |first: &str| {
        println!("| {first} | named, sourced | named, noted | named, bare | provisional | data defaults | inline, noted | inline, bare | without a note |");
        println!("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |");
    };
    println!("## By crate\n");
    head("Crate");
    for (name, c) in by_crate.iter().filter(|(_, c)| *c != Counts::default()) {
        row(name, c);
    }
    println!("\n## The simulation by module\n");
    head("Module");
    for (name, c) in &by_module {
        row(name, c);
    }
    by_file.sort_by(|a, b| b.1.unsourced().cmp(&a.1.unsourced()).then(a.0.cmp(&b.0)));
    println!("\n## Files with the most numbers without a note\n");
    head("File");
    for (name, c) in by_file.iter().take(25) {
        row(name, c);
    }
}

/// Every 2004 map of a prepared folder, once per era its missions field: a
/// Republic battle (`map:rep`) and an Alliance battle (`map:all`).
fn swbf1_battles(root: &Path) -> Vec<String> {
    let mut maps: Vec<String> = std::fs::read_dir(root.join("maps"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    maps.sort();
    let mut out = Vec::new();
    for map in maps {
        let Ok(bytes) = std::fs::read(root.join(format!("maps/{map}/map.json"))) else { continue };
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        let fields = |side: &str| {
            doc["missions"].as_object().into_iter().flatten().any(|(_, m)| {
                m["mission"]["sides"].as_array().is_some_and(|s| s.iter().any(|x| x.as_str() == Some(side)))
            })
        };
        for side in ["rep", "all"] {
            if fields(side) {
                out.push(format!("{map}:{side}"));
            }
        }
    }
    out
}

/// The 2005 missions a prepared folder offers (`missions.json`: prepared and playable).
fn offered_missions(root: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(root.join("missions.json")) else { return Vec::new() };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return Vec::new() };
    doc["missions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["prepared"].as_bool() != Some(false) && m["plays"].as_bool() != Some(false))
        .filter_map(|m| Some(format!("{}:{}:{}", m["map"].as_str()?, m["era"].as_str()?, m["mode"].as_str()?)))
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let mut rows: Vec<Row> = Vec::new();
    let mut battles: Vec<(Family, Vec<String>)> = Vec::new();
    let mut failed = false;

    if let Some(rust) = arg("--constants") {
        inventory(Path::new(&rust));
        return;
    }
    if let Some(from) = arg("--from") {
        for file in from.split(',') {
            let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}"));
            let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
            let table = bfe_parity::from_json(&value).unwrap_or_else(|e| panic!("{file}: {e}"));
            for family in [Family::Swbf1, Family::Swbf2] {
                let mut list: Vec<String> = table.iter().filter(|r| r.family == family).map(|r| r.battle.clone()).collect();
                list.dedup();
                if !list.is_empty() {
                    battles.push((family, list));
                }
            }
            rows.extend(table);
        }
    }
    let folder = |flag: &str, var: &str| arg(flag).or_else(|| std::env::var(var).ok()).filter(|s| !s.is_empty()).map(PathBuf::from);
    if let Some(root) = folder("--swbf1", "BFE_CONTENT_DIR") {
        let maps = match arg("--maps").as_deref() {
            None | Some("all") => swbf1_battles(&root),
            Some(list) => list.split(',').map(str::to_string).collect(),
        };
        let mut done = Vec::new();
        for spec in &maps {
            let (map, side) = spec.split_once(':').unwrap_or((spec.as_str(), "rep"));
            match swbf1_battle(&root, map, side) {
                Ok(r) => {
                    eprintln!("2004 {map}:{side}: {} numbers", r.len());
                    rows.extend(r);
                    done.push(format!("{map}:{side}"));
                }
                Err(e) => {
                    eprintln!("2004 {map}: refused: {e}");
                    failed = true;
                }
            }
        }
        battles.push((Family::Swbf1, done));
    }
    if let Some(root) = folder("--swbf2", "BFE_SWBF2_CONTENT") {
        let missions = match arg("--missions").as_deref() {
            None | Some("all") => offered_missions(&root),
            Some(list) => list.split(',').map(str::to_string).collect(),
        };
        let sides = data::swbf2_sides(&root);
        let mut done = Vec::new();
        for spec in &missions {
            match swbf2_battle(&root, &sides, spec) {
                Ok(r) => {
                    eprintln!("2005 {spec}: {} numbers", r.len());
                    rows.extend(r);
                    done.push(spec.clone());
                }
                Err(e) => {
                    eprintln!("2005 {spec}: refused: {e}");
                    failed = true;
                }
            }
        }
        battles.push((Family::Swbf2, done));
    }

    bfe_parity::dedup(&mut rows);
    rows.sort_by(|a, b| (a.family, &a.area, &a.subject, &a.key).cmp(&(b.family, &b.area, &b.subject, &b.key)));
    if let Some(out) = arg("--json") {
        let text = serde_json::to_string_pretty(&bfe_parity::to_json(&rows)).expect("a table is JSON");
        std::fs::write(&out, text + "\n").unwrap_or_else(|e| panic!("{out}: {e}"));
    }
    if let Some(out) = arg("--page") {
        let digest = digest();
        let behaviour = match arg("--behaviour") {
            Some(file) => {
                let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
                bfe_parity::behaviour::join(&bfe_parity::behaviour::read(&text))
            }
            None => Vec::new(),
        };
        let page = bfe_parity::page::render(&rows, &bfe_parity::page::Context { digest: &digest, behaviour: &behaviour, battles: &battles });
        std::fs::write(&out, page).unwrap_or_else(|e| panic!("{out}: {e}"));
    }
    let mut counts = std::collections::BTreeMap::new();
    for r in &rows {
        *counts.entry((r.family.year(), r.area.as_str(), r.verdict.as_str())).or_insert(0u32) += 1;
    }
    for ((game, area, verdict), n) in counts {
        println!("summary {game} {area} {verdict} {n}");
    }
    if failed {
        std::process::exit(1);
    }
}
