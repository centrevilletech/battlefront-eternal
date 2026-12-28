//! Battle shortcuts apply to every seat of the selected game. The stats line
//! already has per-seat bindings, so edit those in place, without migrating them.
use super::{bindable, flight_bindings, player_bindings, BindingMap, ControlContext};
use crate::Settings;
use bfe_family::GameFamily;

pub const TAB: &str = "utility";
pub const SCREENSHOT: &str = "screenshot";
pub const PAUSE: &str = "pause";
pub const STATS: &str = "presses.stats";
const SETTING: &str = "utilityBindings";

fn names(family: GameFamily) -> [&'static str; 2] {
    match family {
        GameFamily::Swbf1 => [SCREENSHOT, PAUSE],
        GameFamily::Swbf2 => ["screenshotSwbf2", "pauseSwbf2"],
    }
}

fn keyboard(action: &str, code: &str) -> bool {
    if code == "F12" {
        return action == SCREENSHOT;
    }
    // Leave spectator mode, menu navigation, chat and raw vehicle controls alone.
    bindable(code)
        && !code.starts_with("Mouse")
        && !code.starts_with("Wheel")
        && !matches!(
            code,
            "F6" | "Backspace"
                | "Space"
                | "Enter"
                | "NumpadEnter"
                | "ArrowUp"
                | "ArrowDown"
                | "ArrowLeft"
                | "ArrowRight"
                | "NumpadDivide"
                | "NumpadMultiply"
                | "ShiftLeft"
                | "ShiftRight"
                | "ControlLeft"
                | "ControlRight"
                | "AltLeft"
                | "AltRight"
        )
}

fn occupied(settings: &Settings, family: GameFamily, action: &str, code: &str) -> bool {
    // The 2004 input reader accepts F12 in a hand-edited profile, even though
    // the controls page filters it out of both binding maps as reserved.
    if code == "F12" {
        let assigned = |map: &str, action: &str| {
            settings
                .get_bindings_ref(map)
                .and_then(|saved| saved.get(action))
                .is_some_and(|keys| keys.iter().any(|key| key == code))
        };
        return family == GameFamily::Swbf1
            && (super::DEFAULT_FLAT_BINDINGS
                .iter()
                .any(|(id, _)| assigned("keyBindings", id))
                || super::FLIGHT_BINDINGS
                    .iter()
                    .any(|entry| assigned("flightBindings", entry.id)));
    }
    let used = |bindings: BindingMap| {
        bindings
            .iter()
            .any(|(id, keys)| id != action && keys.iter().any(|key| key == code))
    };
    match family {
        GameFamily::Swbf1 => {
            used(player_bindings(settings.get_bindings_ref("keyBindings")))
                || used(flight_bindings(settings.get_bindings_ref("flightBindings")))
        }
        GameFamily::Swbf2 => ControlContext::ALL
            .into_iter()
            .any(|seat| used(seat.bindings(settings))),
    }
}

/// Resolve on a settings change only. A legacy or hand-edited profile never
/// loses a game action to a shortcut. Escape always remains available.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub screenshot: Option<String>,
    pub pause: Option<String>,
}

impl Keys {
    pub fn read(settings: &Settings, family: GameFamily) -> Self {
        let [shot, pause] = names(family);
        let saved = settings.get_bindings_ref(SETTING);
        let resolve = |name: &str, action, default| match saved
            .and_then(|map| map.get(name))
            .map(Vec::as_slice)
        {
            Some([]) => None,
            Some([key]) if keyboard(action, key) && !occupied(settings, family, action, key) => {
                Some(key.clone())
            }
            _ => default,
        };
        let default = (!occupied(settings, family, SCREENSHOT, "F12")).then(|| "F12".into());
        let screenshot = resolve(shot, SCREENSHOT, default);
        let pause = resolve(pause, PAUSE, None).filter(|key| Some(key) != screenshot.as_ref());
        Self { screenshot, pause }
    }

    pub(crate) fn uses(&self, code: &str) -> bool {
        self.screenshot.as_deref() == Some(code) || self.pause.as_deref() == Some(code)
    }
}

pub(crate) fn stats(settings: &Settings, family: GameFamily) -> Option<Vec<String>> {
    match family {
        GameFamily::Swbf1 => {
            player_bindings(settings.get_bindings_ref("keyBindings")).remove(STATS)
        }
        GameFamily::Swbf2 => {
            let mut seats = ControlContext::ALL
                .into_iter()
                .map(|seat| seat.bindings(settings).remove(STATS));
            let first = seats.next()?;
            seats.all(|keys| keys == first).then_some(first).flatten()
        }
    }
}

/// The 2004 stats key and the flight table are saved separately, but both
/// are active in flight. Each must respect the other's effective bindings.
pub(crate) fn conflicts(
    settings: &Settings,
    family: GameFamily,
    tab: &str,
    action: &str,
    code: &str,
) -> bool {
    if Keys::read(settings, family).uses(code) {
        return true;
    }
    if family != GameFamily::Swbf1 {
        return false;
    }
    if tab == "starfighter" {
        return stats(settings, family).is_some_and(|keys| keys.iter().any(|key| key == code));
    }
    action == STATS
        && flight_bindings(settings.get_bindings_ref("flightBindings"))
            .values()
            .flatten()
            .any(|key| key == code)
}

fn set_stats(settings: &mut Settings, family: GameFamily, code: Option<&str>) {
    // A reset removes just this override. If another action owns Backquote,
    // the normal binding resolver will leave stats unbound in that seat.
    let update = |bindings: &mut BindingMap| {
        if code == Some("Backquote") {
            bindings.remove(STATS);
        } else {
            bindings.insert(STATS.into(), code.into_iter().map(str::to_owned).collect());
        }
    };
    match family {
        GameFamily::Swbf1 => {
            let mut map = settings
                .get_bindings_ref("keyBindings")
                .cloned()
                .unwrap_or_default();
            update(&mut map);
            if settings.get_bindings_ref("keyBindings") != Some(&map) {
                settings.complete = true;
                settings.set("keyBindings", map);
            }
        }
        GameFamily::Swbf2 => {
            for context in ControlContext::ALL {
                let mut map = settings
                    .swbf2_bindings
                    .get(&context)
                    .cloned()
                    .unwrap_or_default();
                update(&mut map);
                settings.set_swbf2_bindings(context, map);
            }
        }
    }
}

fn save(settings: &mut Settings, map: BindingMap) {
    if settings.get_bindings_ref(SETTING) != Some(&map) {
        settings.complete = true;
        settings.set(SETTING, map);
    }
}

pub(crate) fn reset(settings: &mut Settings, family: GameFamily) {
    let mut map = settings
        .get_bindings_ref(SETTING)
        .cloned()
        .unwrap_or_default();
    for name in names(family) {
        map.remove(name);
    }
    save(settings, map);
    let taken = family == GameFamily::Swbf1 && occupied(settings, family, STATS, "Backquote");
    set_stats(settings, family, (!taken).then_some("Backquote"));
}

pub(crate) fn assign(
    settings: &mut Settings,
    family: GameFamily,
    action: &str,
    code: Option<&str>,
) -> Result<(), &'static str> {
    if let Some(code) = code {
        if !keyboard(action, code) {
            return Err("CHOOSE ANOTHER KEY.");
        }
        let keys = Keys::read(settings, family);
        if (action != SCREENSHOT && keys.screenshot.as_deref() == Some(code))
            || (action != PAUSE && keys.pause.as_deref() == Some(code))
            || occupied(settings, family, action, code)
        {
            return Err("KEY IN USE. CHOOSE ANOTHER KEY.");
        }
    }
    if action == STATS {
        set_stats(settings, family, code);
    } else {
        let [shot, pause] = names(family);
        let mut map = settings
            .get_bindings_ref(SETTING)
            .cloned()
            .unwrap_or_default();
        let name = if action == SCREENSHOT { shot } else { pause };
        if (action == SCREENSHOT && code == Some("F12")) || (action == PAUSE && code.is_none()) {
            map.remove(name);
        } else {
            map.insert(name.into(), code.into_iter().map(str::to_owned).collect());
        }
        save(settings, map);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_legacy_actions_cannot_own_utility_defaults() {
        let family = GameFamily::Swbf1;
        let mut settings = Settings::new();
        let stale = BindingMap::from([(
            "obsoleteAction".into(),
            vec!["Backquote".into(), "F12".into()],
        )]);
        settings.set("keyBindings", stale.clone());
        assert_eq!(stats(&settings, family).unwrap(), ["Backquote"]);
        assert_eq!(
            Keys::read(&settings, family).screenshot.as_deref(),
            Some("F12")
        );
        assign(&mut settings, family, STATS, Some("F5")).unwrap();
        assign(&mut settings, family, STATS, Some("Backquote")).unwrap();
        assert_eq!(stats(&settings, family).unwrap(), ["Backquote"]);
        assert_eq!(settings.get_bindings_ref("keyBindings"), Some(&stale));
    }

    #[test]
    fn the_default_does_not_mask_a_legacy_f12_binding() {
        let mut settings = Settings::new();
        settings.set(
            "flightBindings",
            BindingMap::from([("takeoff".into(), vec!["F12".into()])]),
        );
        assert_eq!(Keys::read(&settings, GameFamily::Swbf1).screenshot, None);
        assert!(assign(&mut settings, GameFamily::Swbf1, SCREENSHOT, Some("F12")).is_err());
        assert_eq!(
            Keys::read(&settings, GameFamily::Swbf2)
                .screenshot
                .as_deref(),
            Some("F12")
        );
    }

    #[test]
    fn malformed_or_stale_overrides_cannot_steal_controls_or_pause_on_capture() {
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let [shot, pause] = names(family);
            let mut settings = Settings::new();
            for code in ["KeyW", "Escape", "KeyT", "F6", "F11", "Mouse0", "bogus"] {
                settings.set(
                    SETTING,
                    BindingMap::from([
                        (shot.into(), vec![code.into()]),
                        (pause.into(), vec![code.into()]),
                    ]),
                );
                let keys = Keys::read(&settings, family);
                assert_eq!(keys.screenshot.as_deref(), Some("F12"));
                assert_eq!(keys.pause, None);
            }
            settings.set(
                SETTING,
                BindingMap::from([
                    (shot.into(), vec!["F7".into()]),
                    (pause.into(), vec!["F7".into()]),
                ]),
            );
            let keys = Keys::read(&settings, family);
            assert_eq!(keys.screenshot.as_deref(), Some("F7"));
            assert_eq!(keys.pause, None);
        }
    }
}
