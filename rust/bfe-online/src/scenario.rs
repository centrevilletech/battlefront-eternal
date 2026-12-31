//! Optional playlist variants. The updater and older servers still read a rotation of strings.
//! Store each battle's variants in occurrence order, including an unedited repeat as null.
use crate::gameplay_rules::Overrides;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TITLE_LENGTH: usize = 40;
pub const LABEL_LENGTH: usize = 28;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Scenario {
    pub id: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heroes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctf_score: Option<u32>,
    /// This entry's own choice of the host's optional gameplay rules.
    #[serde(default, skip_serializing_if = "Overrides::is_empty")]
    pub gameplay_rules: Overrides,
}

/// Treat a blank title as a request for the default map name. Leave joiners inside
/// a word or an emoji intact.
pub fn display_title(text: &str) -> String {
    let trimmed = text.trim_matches(|c: char| {
        c.is_whitespace()
            || crate::text::is_hidden_control(c)
            || matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
    });
    crate::text::display_text(trimmed, TITLE_LENGTH)
}

impl Scenario {
    /// Check a single saved edit before showing it or applying it to a battle.
    pub fn validate_for(&self, battle: &str) -> Result<(), String> {
        if self.id == 0 {
            return Err("rotationScenarios IDs must be positive numbers".into());
        }
        let entry = bfe_family::swbf2::Entry::parse_complete(battle);
        let mode = entry.as_ref().map(|e| e.mode.as_str());
        if self.heroes.is_some() && !matches!(mode, Some("con" | "conquest")) {
            return Err(format!(
                "rotationScenarios heroes requires Battlefront II Conquest ({battle})"
            ));
        }
        if let Some(score) = self.ctf_score {
            if !matches!(mode, Some("ctf" | "1flag")) || !(1..=20).contains(&score) {
                return Err(format!(
                    "rotationScenarios ctfScore requires Battlefront II CTF and a score from 1 to 20 ({battle})"
                ));
            }
        }
        if self.display_name.chars().count() > TITLE_LENGTH
            || self.label.chars().count() > LABEL_LENGTH
            || self
                .display_name
                .chars()
                .chain(self.label.chars())
                .any(crate::text::is_hidden_control)
        {
            return Err(format!("rotationScenarios {battle} needs single-line displayName (up to {TITLE_LENGTH} characters) and label (up to {LABEL_LENGTH})"));
        }
        Ok(())
    }

    /// Controls and direction overrides cannot push the game, era or rules out of view.
    pub fn for_display(&self) -> Self {
        Self {
            display_name: display_title(&self.display_name),
            label: crate::text::display_text(&self.label, LABEL_LENGTH),
            ..self.clone()
        }
    }
}

/// Optional display metadata on a match announcement. Rules come from the actual query.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Labels {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl Labels {
    pub fn from_scenario(scenario: Option<&Scenario>) -> Self {
        let Some(scenario) = scenario else {
            return Self::default();
        };
        let clean = scenario.for_display();
        Self {
            display_name: clean.display_name,
            label: clean.label,
        }
    }
}

pub type Scenarios = BTreeMap<String, Vec<Option<Scenario>>>;

/// Save only battles that have at least one custom entry.
pub fn group<'a>(entries: impl IntoIterator<Item = (&'a String, Option<&'a Scenario>)>) -> Scenarios {
    let mut grouped = Scenarios::new();
    for (battle, entry) in entries {
        grouped.entry(battle.clone()).or_default().push(entry.cloned());
    }
    grouped.retain(|_, entries| entries.iter().any(Option::is_some));
    grouped
}

/// The schedule moves stable IDs. The corresponding names and overrides stay together,
/// including when several slots name the same mission. Empty for a legacy rotation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundScenarios {
    order: Vec<Option<u32>>,
    by_id: BTreeMap<u32, Scenario>,
}

impl BoundScenarios {
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub fn get(&self, slot: usize) -> Option<&Scenario> {
        self.by_id.get(self.order.get(slot)?.as_ref()?)
    }

    pub fn grouped(&self, rotation: &[String]) -> Scenarios {
        group(
            rotation
                .iter()
                .zip(self.order.iter().map(|id| self.by_id.get(id.as_ref()?))),
        )
    }

    pub fn swap(&mut self, first: usize, second: usize) {
        if !self.is_empty() {
            self.order.swap(first, second);
        }
    }

    /// A temporary map uses the global rules, even if the same mission has named variants.
    pub fn prepend_plain(&mut self, limit: usize) {
        if !self.is_empty() {
            self.order.insert(0, None);
            self.order.truncate(limit);
        }
    }

    pub fn rotate_left(&mut self, index: usize) {
        if !self.is_empty() {
            self.order.rotate_left(index);
        }
    }
}

/// Restore a slot's own data before any shuffle or rotation. Refuse ambiguous edits instead
/// of guessing which of several identical battle strings should receive a rule.
pub fn bind(rotation: &[String], grouped: &Scenarios) -> Result<BoundScenarios, String> {
    if grouped.is_empty() {
        return Ok(BoundScenarios::default());
    }
    let mut order = vec![None; rotation.len()];
    let mut by_id = BTreeMap::new();
    for (battle, variants) in grouped {
        let indices = rotation.iter().enumerate().filter(|(_, b)| *b == battle);
        if variants.is_empty() || variants.len() != indices.clone().count() {
            return Err(format!(
                "rotationScenarios needs one item per occurrence of {battle} in rotation"
            ));
        }
        for ((index, _), variant) in indices.zip(variants) {
            let Some(variant) = variant else { continue };
            variant.validate_for(battle)?;
            if by_id.insert(variant.id, variant.clone()).is_some() {
                return Err("rotationScenarios IDs must be unique positive numbers".into());
            }
            order[index] = Some(variant.id);
        }
    }
    if by_id.is_empty() {
        return Ok(BoundScenarios::default());
    }
    Ok(BoundScenarios { order, by_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_names_follow_the_battle_and_identical_entries_keep_their_order() {
        let mut rotation = ["swbf2/yard:cw:con", "swbf2/yard:cw:con", "swbf1/field:all:conquest"].map(String::from);
        let custom = Scenario {
            id: 3,
            label: "Dawn".into(),
            heroes: Some(false),
            ..Scenario::default()
        };
        let grouped = group(rotation.iter().zip([None, Some(&custom), None]));
        assert_eq!(grouped.len(), 1);
        rotation.rotate_right(1);
        let bound = bind(&rotation, &grouped).unwrap();
        assert_eq!(bound.get(0), None);
        assert_eq!(bound.get(1), None);
        assert_eq!(bound.get(2), Some(&custom));
        assert_eq!(bound.grouped(&rotation), grouped);
        assert!(bind(&rotation[..2], &grouped).is_err());
        let repeated = group(rotation.iter().zip([None, Some(&custom), Some(&custom)]));
        assert!(bind(&rotation, &repeated).is_err());
    }

    #[test]
    fn scenario_rules_require_the_right_game_mode_and_bounds() {
        let valid = |battle: &str, variant: Scenario| {
            let rotation = [battle.to_string()];
            bind(&rotation, &group(rotation.iter().zip([Some(&variant)]))).is_ok()
        };
        let capture = Scenario {
            id: 1,
            ctf_score: Some(5),
            ..Scenario::default()
        };
        assert!(valid("swbf2/yard:k:1flag", capture.clone()));
        assert!(!valid(
            "swbf2/yard:k:ctf",
            Scenario {
                ctf_score: Some(0),
                ..capture.clone()
            }
        ));
        assert!(!valid(
            "swbf2/yard:k:ctf",
            Scenario {
                ctf_score: Some(21),
                ..capture.clone()
            }
        ));
        assert!(!valid("swbf2/yard:k:con", capture));
        let mut first = Scenario {
            id: 1,
            heroes: Some(true),
            ..Scenario::default()
        };
        assert!(!valid("swbf1/yard:all:conquest", first.clone()));
        first.label = "Late\n\u{202e}shift".into();
        assert!(!valid("swbf2/yard:cw:con", first.clone()));
        assert_eq!(first.for_display().label, "Late shift");
        first.display_name = " \u{200b} \u{200d}\u{feff} ".into();
        assert_eq!(first.for_display().display_name, "");
        assert_eq!(display_title("A\u{200d}B"), "A\u{200d}B");
        first.display_name = "🐝".repeat(50);
        assert_eq!(first.for_display().display_name.chars().count(), TITLE_LENGTH);
    }
}
