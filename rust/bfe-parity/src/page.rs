//! The public parity page (`docs/parity.md`): totals per game and area, the
//! known differences and the values the data leaves to the engine, rendered
//! from parity rows. The page carries the digest of the harness that made it
//! ([`harness_digest`]), which a test without game data checks, so a change
//! to what is measured cannot land with a page that no longer describes it.

use crate::data::Family;
use crate::{Row, Verdict};
use std::collections::BTreeMap;
use std::fmt::Write;

/// The files whose text decides what the harness measures and how. A
/// change to any of them changes [`harness_digest`].
pub const HARNESS_FILES: [&str; 6] =
    ["sim/src/parity.rs", "bfe-parity/src/main.rs", "bfe-parity/src/lib.rs", "bfe-parity/src/data.rs", "bfe-parity/src/page.rs", "bfe-parity/src/behaviour.rs"];

/// The marker line that carries the digest in the page.
pub const DIGEST_MARK: &str = "<!-- harness digest: ";

/// A digest of the harness files' text (line endings ignored): 32-bit
/// FNV-1a over each file's name and text, as 8 hex digits.
pub fn harness_digest(read: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut hash = 0x811c_9dc5_u32;
    let mut mix = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u32::from(*b);
            hash = hash.wrapping_mul(0x0100_0193);
        }
    };
    for file in HARNESS_FILES {
        let text = read(file).ok_or_else(|| format!("cannot read {file}"))?;
        mix(file.as_bytes());
        mix(text.replace("\r\n", "\n").as_bytes());
    }
    Ok(format!("{hash:08x}"))
}

/// The digest a page names, if it names one.
pub fn page_digest(page: &str) -> Option<&str> {
    let start = page.find(DIGEST_MARK)? + DIGEST_MARK.len();
    let rest = &page[start..];
    Some(rest[..rest.find(' ')?].trim())
}

/// A number as the page shows it.
pub fn show(v: Option<f64>) -> String {
    match v {
        None => "none".into(),
        Some(x) if x.is_nan() => "not a number".into(),
        Some(x) if x.is_infinite() => if x > 0.0 { "no limit".into() } else { "minus no limit".into() },
        Some(x) => {
            let text = format!("{x:.4}");
            let text = text.trim_end_matches('0').trim_end_matches('.');
            if text == "-0" { "0".into() } else { text.into() }
        }
    }
}

/// Text for a table cell: a `|` would end the cell.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

fn area_title(area: &str) -> &str {
    match area {
        "weapon" => "Weapons",
        "ordnance" => "Rounds",
        "explosion" => "Blasts",
        "soldier" => "Unit classes",
        "movement" => "Soldier movement",
        "vehicle" => "Vehicles",
        "space craft" => "Space craft",
        "turret" => "Space turrets",
        "ground turret" => "Ground turrets",
        "seat" => "Vehicle seats",
        "mounted turret" => "Mounted turrets",
        "pad" => "Vehicle pads",
        "post" => "Command posts",
        "team" => "Mode rules",
        other => other,
    }
}

#[derive(Default)]
struct Count {
    rows: u32,
    equal: u32,
    differs: u32,
    unmodelled: u32,
    unsourced: u32,
}

impl Count {
    fn add(&mut self, v: Verdict) {
        self.rows += 1;
        match v {
            Verdict::Equal => self.equal += 1,
            Verdict::Differs => self.differs += 1,
            Verdict::NotModelled => self.unmodelled += 1,
            Verdict::NoSource => self.unsourced += 1,
        }
    }

    fn share(&self) -> String {
        let compared = self.equal + self.differs + self.unmodelled;
        if compared == 0 {
            return "none compared".into();
        }
        format!("{:.1}%", f64::from(self.equal) * 100.0 / f64::from(compared))
    }
}

fn subjects(list: &[String]) -> String {
    const SHOWN: usize = 6;
    let mut s = list.iter().take(SHOWN).map(|x| format!("`{x}`")).collect::<Vec<_>>().join(", ");
    if list.len() > SHOWN {
        let _ = write!(s, " and {} more", list.len() - SHOWN);
    }
    s
}

/// What is known about a difference, by game, area and field: the cause in
/// plain words, or what is still to be measured.
const WHY: &[(Option<Family>, &str, &str, &str)] = &[
    (Some(Family::Swbf1), "weapon", "LockOnRange", "Our code turns a vehicle's missile into a guided launcher with fixed lock numbers (150 m, 1 s), whatever its class states."),
    (Some(Family::Swbf1), "weapon", "LockTime", "As above: the vehicle missile's fixed lock numbers."),
    (Some(Family::Swbf2), "ordnance", "Gravity", "These bullet and beam classes fly straight here. Their authored gravity has no dedicated flight measurement."),
    (Some(Family::Swbf2), "vehicle", "TurnRate", "Our flight floors a flyer's TurnRate at 1.5, so the snowspeeder's 0.8 turns at 1.5."),
    (Some(Family::Swbf2), "vehicle", "BoostSpeed", "A ground vehicle's boost (Shift: BoostSpeed while its EnergyBar lasts) is not modelled yet."),
    (Some(Family::Swbf2), "vehicle", "EnergyBar", "As above: a ground vehicle has no boost energy yet."),
    (Some(Family::Swbf2), "vehicle", "EnergyAutoRestore", "A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning."),
    (Some(Family::Swbf2), "vehicle", "EnergyBoostDrain", "A ground vehicle has no boost energy yet; the snowspeeder's flight power takes fixed class tuning."),
    (Some(Family::Swbf2), "vehicle", "BoostAcceleration", "Not read: no ground boost yet."),
    (Some(Family::Swbf2), "vehicle", "HitLocation", "A hull's weak spot (the damage multiplier its HitLocation names) is not modelled yet."),
    (Some(Family::Swbf2), "vehicle", "MaxStrafeSpeed", "Our walkers turn with A and D; the class gives a sideways speed. Whether the 2005 walker steps sideways is not yet measured."),
    (None, "seat", "YawLimitMin", "A driver's view turns all the way round; the class limits how far it may turn from the hull."),
    (None, "seat", "YawLimitMax", "As above."),
    (None, "vehicle", "MaxSpeed", "Our walkers move at their walk animation's pace, not at MaxSpeed. Which one the original uses is not yet measured."),
    (None, "vehicle", "Acceleraton", "Our code multiplies an animal's acceleration by its walk pace."),
];

fn why(family: Family, area: &str, key: &str) -> &'static str {
    WHY.iter()
        .find(|(f, a, k, _)| f.is_none_or(|f| f == family) && *a == area && *k == key)
        .map_or("", |(_, _, _, text)| text)
}

/// What the page says about where its numbers came from.
pub struct Context<'a> {
    pub digest: &'a str,
    /// The behaviour rows (empty when no measurements were given).
    pub behaviour: &'a [crate::behaviour::Row],
    /// The battles read per game: maps for 2004, missions for 2005.
    pub battles: &'a [(Family, Vec<String>)],
}

/// The page, in Markdown.
pub fn render(rows: &[Row], context: &Context) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Parity with the original games\n");
    let _ = writeln!(
        out,
        "This page compares the numbers Battlefront Eternal's simulation plays by with the values the original games' \
         own data states. A harness sets battles up headless from a player's prepared game files, reads each number \
         from the live world at the point where the code uses it (after the reading rule that code applies, such as a \
         default for a missing field), and sets it beside the value in the game's data. Nothing on this page is tuned \
         by hand: one command writes it on a machine with the game files (see [docs/parity-harness.md](parity-harness.md)).\n"
    );
    let _ = writeln!(out, "Verdicts: **equal** (within one part in ten thousand; a time less than one 60 Hz step apart; a zoom of 0 or 1, which both mean none), **differs**, **not modelled** (the data states a gameplay value the simulation never reads) and **no source** (the data states nothing, so the simulation uses its own default, which still needs a cited behaviour to count).\n");
    for (family, list) in context.battles {
        let _ = writeln!(out, "Battles read for the {} game: {}.\n", family.year(), list.iter().map(|b| format!("`{b}`")).collect::<Vec<_>>().join(", "));
    }

    let mut totals: BTreeMap<(Family, String), Count> = BTreeMap::new();
    let mut games: BTreeMap<Family, Count> = BTreeMap::new();
    for r in rows {
        totals.entry((r.family, r.area.clone())).or_default().add(r.verdict);
        games.entry(r.family).or_default().add(r.verdict);
    }
    let _ = writeln!(out, "## Totals\n");
    let _ = writeln!(out, "| Game | Area | Numbers | Equal | Differs | Not modelled | No source | Equal of compared |");
    let _ = writeln!(out, "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |");
    for (family, count) in &games {
        let _ = writeln!(
            out,
            "| {} | **all** | {} | {} | {} | {} | {} | {} |",
            family.year(), count.rows, count.equal, count.differs, count.unmodelled, count.unsourced, count.share()
        );
        for ((f, area), c) in totals.iter().filter(|((f, _), _)| f == family) {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                f.year(), area_title(area), c.rows, c.equal, c.differs, c.unmodelled, c.unsourced, c.share()
            );
        }
    }
    let _ = writeln!(out);

    type Group = (Family, String, String, String, String, String);
    let mut differences: BTreeMap<Group, Vec<String>> = BTreeMap::new();
    let mut defaults: BTreeMap<(Family, String, String, String, String), Vec<String>> = BTreeMap::new();
    for r in rows {
        match r.verdict {
            Verdict::Differs | Verdict::NotModelled => differences
                .entry((r.family, r.area.clone(), r.key.clone(), show(r.data), show(r.live), r.rule.clone()))
                .or_default()
                .push(r.subject.clone()),
            Verdict::NoSource => defaults
                .entry((r.family, r.area.clone(), r.key.clone(), show(r.live), r.rule.clone()))
                .or_default()
                .push(r.subject.clone()),
            Verdict::Equal => {}
        }
    }
    if rows.iter().any(|r| r.family == Family::Swbf2 && r.area == "ordnance" && r.key == "Gravity" && r.rule == "flies straight") {
        let _ = writeln!(out, "In the original 2005 game, rifle and sniper bolts hit the reticle centre at about 180 to 200 metres. The bolt comparison uses zero effective gravity and keeps the authored gravity in the data table.\n");
    }
    let _ = writeln!(out, "## Known differences\n");
    if differences.is_empty() {
        let _ = writeln!(out, "None found.\n");
    } else {
        let _ = writeln!(out, "Each line is one field with one pair of values; the classes it applies to follow.\n");
        let _ = writeln!(out, "| Game | Area | Field | Game data | Ours | How our code reads it | Classes | Why |");
        let _ = writeln!(out, "| --- | --- | --- | ---: | ---: | --- | --- | --- |");
        for ((family, area, key, data, live, rule), list) in &differences {
            let _ = writeln!(
                out,
                "| {} | {} | `{key}` | {data} | {live} | {} | {} | {} |",
                family.year(),
                area_title(area),
                cell(rule),
                subjects(list),
                why(*family, area, key)
            );
        }
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "## Values the data leaves to the engine\n");
    if defaults.is_empty() {
        let _ = writeln!(out, "None.\n");
    } else {
        let _ = writeln!(out, "The data states nothing for these fields, so the code's default applies. Each default needs a source: the original game's own default, shown by a measured behaviour.\n");
        let _ = writeln!(out, "| Game | Area | Field | Ours | How our code reads it | Classes |");
        let _ = writeln!(out, "| --- | --- | --- | ---: | --- | ---: |");
        for ((family, area, key, live, rule), list) in &defaults {
            let _ = writeln!(out, "| {} | {} | `{key}` | {live} | {} | {} |", family.year(), area_title(area), cell(rule), list.len());
        }
        let _ = writeln!(out);
    }
    if !context.behaviour.is_empty() {
        let b = context.behaviour;
        let equal = b.iter().filter(|r| r.verdict == Verdict::Equal).count();
        let _ = writeln!(out, "## Behaviour\n");
        let _ = writeln!(
            out,
            "What the data alone cannot give, measured twice: by a scripted soldier in our simulation, holding the keys a \
             player would, and in the original game from 60 fps captures of play with keyboard and mouse (a Republic clone \
             rifleman in both). A row is equal when ours falls within the original measurement's uncertainty. {equal} of {} \
             rows are equal.\n",
            b.len()
        );
        let _ = writeln!(out, "| Game | Map | Measured | Ours | Original | Tolerance | Verdict | How ours | How the original |");
        let _ = writeln!(out, "| --- | --- | --- | ---: | ---: | ---: | --- | --- | --- |");
        for r in b {
            let verdict = if r.verdict == Verdict::NotModelled { "not measured" } else { r.verdict.as_str() };
            let _ = writeln!(
                out,
                "| {} | `{}` | {} ({}) | {} | {} | {} | {verdict} | {} | {} |",
                r.game,
                r.map,
                r.key,
                r.unit,
                show(r.ours),
                show(Some(r.original)),
                show(Some(r.tolerance)),
                cell(&r.ours_how),
                cell(&r.original_how)
            );
        }
        let _ = writeln!(out);
    }
    let _ = writeln!(out, "{DIGEST_MARK}{} -->", context.digest);
    out
}
