//! Behaviour rows: what data alone cannot give, measured by a scripted soldier
//! in our simulation (`rust/bfe-client/tests/client_suite/swbf2_parity_behaviour.rs`
//! prints one `BEHAVIOUR {json}` line per measurement) and set beside the same
//! thing measured in the original game. The original's numbers below were
//! read from 60 fps captures of the 2005 game played with keyboard and mouse:
//! ground speeds and distances from the player's marker on the in-game map
//! (calibrated against fixed command posts), times from frame counts, energy
//! from the width of the energy bar. Each carries the uncertainty of that
//! reading, which is the row's tolerance.

/// One measurement of the original game.
pub struct Reference {
    pub game: &'static str,
    /// The map it was measured on.
    pub map: &'static str,
    pub key: &'static str,
    pub value: f64,
    pub tolerance: f64,
    pub unit: &'static str,
    pub how: &'static str,
}

const MARKER: &str = "player marker on the in-game map over time";

/// The original game's measured behaviour (a Republic clone rifleman).
pub const REFERENCE: &[Reference] = &[
    Reference { game: "2005", map: "tat2", key: "run forward", value: 6.6, tolerance: 0.9, unit: "m/s", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "back off", value: 4.7, tolerance: 0.8, unit: "m/s", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "strafe left", value: 5.1, tolerance: 1.1, unit: "m/s", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "strafe right", value: 5.0, tolerance: 1.6, unit: "m/s", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "crouched forward", value: 4.8, tolerance: 0.7, unit: "m/s", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "sprint", value: 10.2, tolerance: 1.5, unit: "m/s", how: MARKER },
    Reference {
        game: "2005",
        map: "tat2",
        key: "sprint key to first energy spent",
        value: 0.38,
        tolerance: 0.05,
        unit: "s",
        how: "frames from the sprint key to the first narrower energy bar (the bar shows a roll's cost 0.05 s after its key)",
    },
    Reference {
        game: "2005",
        map: "tat2",
        key: "sprint drain",
        value: 16.66,
        tolerance: 0.15,
        unit: "%/s",
        how: "slope of the energy bar's width over a full sprint",
    },
    Reference {
        game: "2005",
        map: "tat2",
        key: "standing jump airtime",
        value: 0.87,
        tolerance: 0.03,
        unit: "s",
        how: "frames from the backdrop leaving its resting place to its return",
    },
    Reference { game: "2005", map: "tat2", key: "running jump, first 0.95 s", value: 7.8, tolerance: 1.5, unit: "m", how: MARKER },
    Reference { game: "2005", map: "geo1", key: "sprinting jump, first 1.00 s", value: 11.98, tolerance: 2.1, unit: "m", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "forward roll", value: 9.3, tolerance: 1.5, unit: "m", how: MARKER },
    Reference { game: "2005", map: "tat2", key: "side roll right", value: 8.5, tolerance: 1.5, unit: "m", how: MARKER },
    Reference {
        game: "2005",
        map: "tat2",
        key: "roll cost",
        value: 20.85,
        tolerance: 0.25,
        unit: "%",
        how: "pixels the energy bar lost at the roll, of its full width",
    },
    Reference {
        game: "2005",
        map: "tat2",
        key: "empty to full",
        value: 8.03,
        tolerance: 0.05,
        unit: "s",
        how: "frames from the empty energy bar to the full one, keys released",
    },
];

/// One measurement of ours.
#[derive(Clone, Debug, PartialEq)]
pub struct Ours {
    pub game: String,
    pub map: String,
    pub key: String,
    pub value: f64,
    pub unit: String,
    pub how: String,
}

/// Reads the `BEHAVIOUR {json}` lines of a test's output (other lines are skipped).
pub fn read(text: &str) -> Vec<Ours> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("BEHAVIOUR "))
        .filter_map(|j| serde_json::from_str::<serde_json::Value>(j).ok())
        .filter_map(|v| {
            let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::to_string);
            Some(Ours { game: s("game")?, map: s("map")?, key: s("key")?, value: v.get("value")?.as_f64()?, unit: s("unit")?, how: s("how")? })
        })
        .collect()
}

/// A behaviour row: the original's measurement and ours on the same map.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub game: String,
    pub map: String,
    pub key: String,
    pub unit: String,
    pub ours: Option<f64>,
    pub ours_how: String,
    pub original: f64,
    pub tolerance: f64,
    pub original_how: String,
    pub verdict: crate::Verdict,
}

/// Each reference with our measurement of the same thing on the same map:
/// equal within the reference's tolerance, differs outside it, "not
/// modelled" when ours has no such measurement.
pub fn join(ours: &[Ours]) -> Vec<Row> {
    REFERENCE
        .iter()
        .map(|r| {
            let mine = ours.iter().find(|o| o.game == r.game && o.map == r.map && o.key == r.key);
            let verdict = match mine {
                Some(m) if (m.value - r.value).abs() <= r.tolerance + 1e-9 => crate::Verdict::Equal,
                Some(_) => crate::Verdict::Differs,
                None => crate::Verdict::NotModelled,
            };
            Row {
                game: r.game.into(),
                map: r.map.into(),
                key: r.key.into(),
                unit: r.unit.into(),
                ours: mine.map(|m| m.value),
                ours_how: mine.map(|m| m.how.clone()).unwrap_or_default(),
                original: r.value,
                tolerance: r.tolerance,
                original_how: r.how.into(),
                verdict,
            }
        })
        .collect()
}
