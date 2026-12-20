//! Battle switches from the composed 2005 interface. Only Rules can affect play.
use super::{composed, options, Files, Value, OPTIONS_FILE};

const INTERFACE: &str = "common/interface_scripts.json";

fn switch(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(on) => Some(*on),
        Value::String(s) if s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("true") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("off") || s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn enabled(doc: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let allowed = doc.get("enabled").and_then(Value::as_array);
    composed(doc).into_iter().filter_map(move |(id, entry)| {
        (!matches!(doc.get("enabled"), Some(Value::Bool(false)))
            && !matches!(entry.get("enabled"), Some(Value::Bool(false)))
            && allowed.is_none_or(|ids| ids.iter().any(|v| v.as_str() == Some(id))))
        .then_some((id, entry))
    })
}

/// The fingerprint and admission use the same enabled, server-owned layers.
pub fn server_layers(doc: &Value) -> impl Iterator<Item = (&str, &Value)> {
    enabled(doc).filter(|(_, entry)| matches!(entry.get("serverScope"), Some(Value::Bool(true))))
}

fn choice(entry: &Value, group: &str, key: &str) -> Option<bool> {
    entry.get(group)?.get(key).and_then(switch)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    pub ai_heroes: bool,
    pub award_weapons: bool,
}

impl Default for Rules {
    fn default() -> Self {
        // Stock permits bots to receive an award when the battle's Hero page enables it.
        Self { ai_heroes: true, award_weapons: true }
    }
}

impl Rules {
    /// The host's overrides, then an offline preference, then the detected defaults.
    /// A composition already includes each active group's resolved default in choices.
    /// Never let an unscoped player's layer supply the authority's fallback file.
    pub fn read(files: &dyn Files, local_disable_weapons: Option<bool>) -> Self {
        let mut rules = Self::default();
        let mut weapons = local_disable_weapons.map(|off| !off);
        if let Some(doc) = options(files) {
            for (_, entry) in server_layers(&doc) {
                let server = |key| choice(entry, "server", key);
                let selected = |key| choice(entry, "choices", key);
                if let Some(on) = server("ai-heroes").or_else(|| selected("ai-heroes")) {
                    rules.ai_heroes = on;
                }
                if let Some(on) = server("award-weapons") {
                    weapons = Some(on);
                } else if let Some(on) = selected("award-weapons") {
                    weapons = Some(local_disable_weapons.map_or(on, |off| !off));
                }
            }
        } else if let Some(doc) = files.read(INTERFACE).and_then(|raw| crate::json::parse_bytes(&raw).ok()) {
            rules.ai_heroes = choice(&doc, "defaults", "aiHero").unwrap_or(true);
            weapons = weapons.or_else(|| choice(&doc, "defaults", "awardWeapons"));
        }
        rules.award_weapons = weapons.unwrap_or(true);
        rules
    }

    /// A later layer can reset another's switch to stock. Keep its provider
    /// when advertising which mods can be omitted without changing gameplay.
    pub fn contributors(files: &dyn Files) -> std::collections::BTreeSet<String> {
        let Some(doc) = options(files) else { return Default::default() };
        let mut keep = std::collections::BTreeSet::new();
        for key in ["ai-heroes", "award-weapons"] {
            let mut last = None;
            let mut changed = false;
            for (id, entry) in server_layers(&doc) {
                if let Some(on) = choice(entry, "server", key).or_else(|| choice(entry, "choices", key)) {
                    last = Some(id);
                    changed |= !on;
                }
            }
            if let Some(id) = last.filter(|_| changed) {
                keep.insert(id.to_owned());
            }
        }
        keep
    }

    /// Only non-stock gameplay goes into the fingerprint and admission journal.
    pub fn changes(self) -> Option<[u8; 2]> {
        (self != Self::default()).then_some([u8::from(self.ai_heroes), u8::from(self.award_weapons)])
    }
}

/// Per-player options from the local content root, even in a network match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub hero_vo: bool,
    pub custom_map_color: bool,
    pub award_effects: bool,
}

impl Presentation {
    pub fn read(files: &dyn Files) -> Self {
        Self::from_json(files.read(OPTIONS_FILE).as_deref(), files.read(INTERFACE).as_deref())
    }

    pub fn from_json(mods: Option<&[u8]>, interface: Option<&[u8]>) -> Self {
        let parse = |bytes| crate::json::parse_bytes(bytes).ok();
        let doc = mods.and_then(parse);
        let defaults = interface.and_then(parse);
        let layers = doc.as_ref().into_iter().flat_map(enabled).collect::<Vec<_>>();
        let setting = |id, key, stock| {
            doc.as_ref().filter(|d| !matches!(d.get("enabled"), Some(Value::Bool(false))))
                .and_then(|d| choice(d, "choices", id))
                .or_else(|| layers.iter().rev().find_map(|(_, entry)| choice(entry, "choices", id)))
                .or_else(|| defaults.as_ref().and_then(|d| choice(d, "defaults", key)))
                .unwrap_or(stock)
        };
        Self {
            hero_vo: setting("hero-voice-over", "heroVo", true),
            custom_map_color: setting("custom-map-color", "customColor", false),
            award_effects: setting("award-effects", "awardEffects", true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::MemFiles;

    #[test]
    fn battle_options_defaults_choices_order_and_scope() {
        let mut files = MemFiles::default();
        assert_eq!(Rules::read(&files, None), Rules::default());
        assert_eq!(Presentation::read(&files), Presentation { hero_vo: true, award_effects: true, custom_map_color: false });
        files.insert(INTERFACE, br#"{"defaults":{"aiHero":false,"awardWeapons":false,
            "heroVo":false,"customColor":true,"awardEffects":false}}"#.to_vec());
        assert_eq!(Rules::read(&files, None), Rules { ai_heroes: false, award_weapons: false });
        assert!(Rules::read(&files, Some(false)).award_weapons);
        assert_eq!(Presentation::read(&files), Presentation { hero_vo: false, award_effects: false, custom_map_color: true });

        files.insert(OPTIONS_FILE, br#"{"order":["z","a","player","disabled","inactive"],
            "enabled":["z","a","player","disabled"],"mods":{
            "z":{"serverScope":true,"choices":{"ai-heroes":"off","award-weapons":"on","custom-map-color":"on"}},
            "a":{"serverScope":true,"server":{"award-weapons":"off"},"choices":{"ai-heroes":"on","award-weapons":"off"}},
            "player":{"choices":{"ai-heroes":"off","award-weapons":"on","hero-voice-over":"on","custom-map-color":"off","award-effects":"on"}},
            "disabled":{"serverScope":true,"enabled":false,"choices":{"ai-heroes":"off","hero-voice-over":"off"}},
            "inactive":{"serverScope":true,"choices":{"award-weapons":"on","custom-map-color":"on"}}}}"#.to_vec());
        assert_eq!(Rules::read(&files, Some(false)), Rules { ai_heroes: true, award_weapons: false });
        assert_eq!(Rules::contributors(&files), ["a".to_owned()].into());
        assert_eq!(Presentation::read(&files), Presentation { hero_vo: true, award_effects: true, custom_map_color: false });

        files.insert(OPTIONS_FILE, br#"{"mods":{"mine":{"choices":{"ai-heroes":"off","award-weapons":"off"}}}}"#.to_vec());
        assert_eq!(Rules::read(&files, None), Rules::default(), "no server layer");
    }
}
