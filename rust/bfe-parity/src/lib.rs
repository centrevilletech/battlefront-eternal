//! Parity tables: for each number the running simulation uses, the value the
//! player's own game data states, with a verdict. The `bfe-parity` binary
//! (`src/main.rs`) sets battles up from a prepared content folder and reads
//! the live world (`bfe_sim::parity`); this library joins those numbers with
//! the data ([`data`]), writes the machine-readable table and renders the
//! public page ([`page`]). It reads no game data of its own and its tests
//! run on invented records.
#![forbid(unsafe_code)]

pub mod behaviour;
pub mod constants;
pub mod data;
pub mod page;

use data::{Family, Kind, Records};
use serde_json::{json, Value};

/// One number the live world uses (what `bfe_sim::parity::LiveValue` holds).
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub area: String,
    pub subject: String,
    pub key: String,
    pub value: f64,
    pub rule: String,
}

/// How a live number compares with the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// The data states a value and the simulation uses it, within tolerance
    /// ([`plays_same`]).
    Equal,
    /// The data states a value and the simulation uses another.
    Differs,
    /// The data states a gameplay value the simulation has no use for.
    NotModelled,
    /// The data states nothing; the simulation uses its own default, which
    /// needs a cited source (a measured behaviour) to count.
    NoSource,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Equal => "equal",
            Verdict::Differs => "differs",
            Verdict::NotModelled => "not modelled",
            Verdict::NoSource => "no source",
        }
    }
}

/// One row of a parity table.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub family: Family,
    /// Where the number was read: a map, or a 2005 mission (`map:era:mode`).
    pub battle: String,
    pub area: String,
    pub subject: String,
    pub key: String,
    pub data: Option<f64>,
    pub live: Option<f64>,
    pub rule: String,
    /// The file of the content folder the data value is in.
    pub file: String,
    pub verdict: Verdict,
}

/// Equal within one part in ten thousand (the game stores 32-bit floats,
/// written as text), or both not a number.
pub fn same(a: f64, b: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    if a.is_infinite() || b.is_infinite() {
        return a == b;
    }
    (a - b).abs() <= 1e-4_f64.max(a.abs().max(b.abs()) * 1e-4)
}

/// Fields that are lengths of time. The simulation steps 60 times a second,
/// so two times less than one step apart play the same.
pub const DURATIONS: [&str; 14] = [
    "ReloadTime",
    "ShotDelay",
    "SalvoDelay",
    "InitialSalvoDelay",
    "MaxPressedTime",
    "LockTime",
    "SprintAccelerateTime",
    "TimeRequiredToEject",
    "TimeTilReboard",
    "SpawnTime",
    "RespawnTime",
    "DecayTime",
    "ExpireTimeEnemy",
    "ExpireTimeField",
];

/// Whether a live number plays as the data's value: [`same`], or for a
/// [`DURATIONS`] field less than one 60 Hz step apart, or for a zoom field
/// 0 and 1 (both mean no magnification).
pub fn plays_same(key: &str, data: f64, live: f64) -> bool {
    if same(data, live) {
        return true;
    }
    if DURATIONS.contains(&key) && (data - live).abs() < 1.0 / 60.0 {
        return true;
    }
    matches!(key, "ZoomMin" | "ZoomMax") && [data, live].iter().all(|v| *v == 0.0 || *v == 1.0)
}

/// The rule the live world gives a field it reads nowhere (as
/// `bfe_sim::parity::UNREAD`): such a row is "not modelled" when the data
/// states a value other than zero, and is left out otherwise.
pub const UNREAD: &str = "read nowhere";

/// Joins a battle's live numbers with the data. A subject the data has no
/// record of (a class built by the engine itself) is left out.
pub fn join(family: Family, battle: &str, live: &[Live], records: &Records) -> Vec<Row> {
    let mut rows = Vec::new();
    for l in live {
        let Some(kind) = Kind::of_area(&l.area) else { continue };
        let Some(record) = records.get(kind, &l.subject) else { continue };
        let data = data::value(record, family, &l.area, &l.key);
        // Keep the authored number in the row and compare its effective value.
        let effective = |value| match (family, l.area.as_str(), l.key.as_str()) {
            (Family::Swbf2, "ordnance", "Gravity") if record.base == "bolt" => 0.0,
            // A remote Space gun represents a complete circle in atan2's
            // range. Check the ordered source pair before comparing each end.
            (Family::Swbf2, "turret", "YawLimits min" | "YawLimits max")
                if record.text("PilotType").is_some_and(|s| s.eq_ignore_ascii_case("remote"))
                    && record.text("YawLimits").and_then(data::pair).is_some_and(|[lo, hi]| hi - lo >= 360.0) =>
            {
                if l.key == "YawLimits min" { -180.0 } else { 180.0 }
            }
            _ => value,
        };
        let (verdict, live) = if l.rule == UNREAD {
            match data {
                Some(d) if d != 0.0 => (Verdict::NotModelled, None),
                _ => continue,
            }
        } else {
            let verdict = match data {
                Some(d) if plays_same(&l.key, effective(d), l.value) => Verdict::Equal,
                Some(_) => Verdict::Differs,
                None => Verdict::NoSource,
            };
            (verdict, Some(l.value))
        };
        rows.push(Row {
            family,
            battle: battle.into(),
            area: l.area.clone(),
            subject: l.subject.clone(),
            key: l.key.clone(),
            data,
            live,
            rule: l.rule.clone(),
            file: record.file.clone(),
            verdict,
        });
    }
    rows
}

/// Keeps the first row of each (family, area, subject, key): a class read
/// in several battles counts once, in the first battle that loaded it.
pub fn dedup(rows: &mut Vec<Row>) {
    let mut seen = std::collections::BTreeSet::new();
    rows.retain(|r| seen.insert((r.family, r.area.clone(), r.subject.clone(), r.key.clone())));
}

fn num(v: Option<f64>) -> Value {
    match v {
        Some(x) if x.is_finite() => json!(x),
        Some(x) if x.is_nan() => json!("NaN"),
        Some(x) if x > 0.0 => json!("Infinity"),
        Some(_) => json!("-Infinity"),
        None => Value::Null,
    }
}

/// The machine-readable table: one object per row.
pub fn to_json(rows: &[Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "game": r.family.year(),
                    "battle": r.battle,
                    "area": r.area,
                    "subject": r.subject,
                    "key": r.key,
                    "data": num(r.data),
                    "live": num(r.live),
                    "rule": r.rule,
                    "file": r.file,
                    "verdict": r.verdict.as_str(),
                })
            })
            .collect(),
    )
}

fn parse_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s == "NaN" => Some(f64::NAN),
        Value::String(s) if s == "Infinity" => Some(f64::INFINITY),
        Value::String(s) if s == "-Infinity" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// Reads a table written by [`to_json`].
pub fn from_json(value: &Value) -> Result<Vec<Row>, String> {
    let items = value.as_array().ok_or("a parity table is a list")?;
    items
        .iter()
        .map(|o| {
            let s = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("row without {k}"));
            let family = match s("game")?.as_str() {
                "2004" => Family::Swbf1,
                "2005" => Family::Swbf2,
                other => return Err(format!("unknown game {other}")),
            };
            let verdict = match s("verdict")?.as_str() {
                "equal" => Verdict::Equal,
                "differs" => Verdict::Differs,
                "not modelled" => Verdict::NotModelled,
                "no source" => Verdict::NoSource,
                other => return Err(format!("unknown verdict {other}")),
            };
            Ok(Row {
                family,
                battle: s("battle")?,
                area: s("area")?,
                subject: s("subject")?,
                key: s("key")?,
                data: o.get("data").and_then(parse_num),
                live: o.get("live").and_then(parse_num),
                rule: s("rule")?,
                file: s("file")?,
                verdict,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
