//! The actor or occupied seat selects one set of Battlefront II controls.
use std::collections::BTreeMap;

/// The action of the key that shows the stats line.
const STATS: &str = "presses.stats";

pub type BindingMap = BTreeMap<String, Vec<String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ControlContext {
    Infantry,
    Vehicle,
    Starfighter,
    Jedi,
    Turret,
}

impl ControlContext {
    pub const ALL: [Self; 5] = [Self::Infantry, Self::Vehicle, Self::Starfighter, Self::Jedi, Self::Turret];

    pub(crate) fn bindable(code: &str) -> bool {
        super::INPUT_CODES.contains(&code) && !matches!(code, "Escape" | "Backspace" | "F11" | "F12")
    }

    pub fn defaults(self) -> BindingMap {
        super::swbf2::controls(self.tab())
            .iter()
            .filter_map(|control| {
                Some((control.row.action?.to_owned(), control.keys.iter().map(|key| (*key).to_owned()).collect()))
            })
            .collect()
    }

    pub fn bindings(self, settings: &crate::Settings) -> BindingMap {
        let mut result = self.defaults();
        if let Some(overrides) = settings.swbf2_bindings.get(&self) {
            for (action, keys) in &mut result {
                if let Some(codes) = overrides.get(action) {
                    *keys = codes.iter().filter(|code| Self::bindable(code)).cloned().collect();
                }
            }
            // The stats key came after the others: a player may already use its default for something else.
            if !overrides.contains_key(STATS) {
                let used: Vec<String> = result.iter().filter(|(action, _)| *action != STATS).flat_map(|(_, keys)| keys.clone()).collect();
                if let Some(keys) = result.get_mut(STATS) {
                    keys.retain(|key| !used.contains(key));
                }
            }
        }
        result
    }

    /// Keep only effective overrides for supported actions on a marked native record.
    pub fn saved_overrides(self, mut overrides: BindingMap) -> BindingMap {
        let defaults = self.defaults();
        overrides.retain(|action, codes| {
            codes.retain(|code| Self::bindable(code));
            defaults.get(action).is_some_and(|default| default != codes)
        });
        overrides
    }

    pub fn rebind(self, settings: &mut crate::Settings, action: &str, code: Option<&str>) {
        let defaults = self.defaults();
        if !defaults.contains_key(action) || code.is_some_and(|key| !Self::bindable(key)) {
            return;
        }
        let mut bindings = self.bindings(settings);
        if let Some(code) = code {
            for keys in bindings.values_mut() {
                keys.retain(|key| key != code);
            }
        }
        bindings.insert(action.to_owned(), code.into_iter().map(str::to_owned).collect());
        bindings.retain(|action, keys| defaults.get(action) != Some(keys));
        settings.set_swbf2_bindings(self, bindings);
    }

    pub fn tab(self) -> &'static str {
        match self {
            Self::Infantry => "infantry",
            Self::Vehicle => "vehicle",
            Self::Starfighter => "starfighter",
            Self::Jedi => "jedi",
            Self::Turret => "turret",
        }
    }

    pub fn from_tab(tab: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|context| context.tab() == tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_the_player_already_uses_does_not_also_show_the_stats() {
        let mut settings = crate::Settings::default();
        let context = ControlContext::Infantry;
        assert_eq!(context.bindings(&settings)[STATS], ["Backquote"]);
        let other = context.defaults().into_keys().find(|action| action != STATS).unwrap();
        settings.set_swbf2_bindings(context, BindingMap::from([(other.clone(), vec!["Backquote".to_owned()])]));
        let bindings = context.bindings(&settings);
        assert_eq!(bindings[&other], ["Backquote"]);
        assert!(bindings[STATS].is_empty());
        assert_eq!(ControlContext::Vehicle.bindings(&settings)[STATS], ["Backquote"]);
    }
}
