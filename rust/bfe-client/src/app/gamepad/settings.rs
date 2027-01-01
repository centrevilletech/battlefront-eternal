//! This device profile is only written after an explicit change in Controller Options.
use super::{Face, Key};
use crate::input::controller::{binding, Tuning, MAX_MOVEMENT_THRESHOLD};
use bfe_family::GameFamily;
use bfe_interface::hotkeys::ControlContext;
use bfe_interface::option_pages::{PadButton, PadEvent, PadPage, PadRow};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "controller-settings.json";
/// Layout schema version for saved controller profiles.
/// Version 1 (or omitted): original 2005 Infantry layout (LB=NextPrimary, RB=NextSecondary, West=Lock, Down=Reload).
/// Version 2: aligned 2005 Infantry layout (RB=NextPrimary, LB=NextSecondary, West=Reload, Down=Lock).
const CURRENT_LAYOUT_VERSION: u8 = 2;

fn legacy_layout_version() -> u8 {
    1
}

pub(super) fn directory(user_data: &Path, name: &str) -> std::path::PathBuf {
    if name == bfe_shell::profile::DEFAULT_PLAYER_NAME || name.is_empty() {
        return user_data.to_owned();
    }
    use sha2::{Digest, Sha256};
    user_data.join("controllers").join(format!("{:x}", Sha256::digest(name.as_bytes())))
}

type Layout = [Key; 15];

fn migrate_v1_swbf2_infantry(layout: &mut Layout) {
    for key in layout.iter_mut() {
        *key = match *key {
            Key::West => Key::Down,
            Key::Down => Key::West,
            Key::Lb => Key::Rb,
            Key::Rb => Key::Lb,
            other => other,
        };
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Profile {
    #[serde(default = "legacy_layout_version")]
    pub layout_version: u8,
    pub tuning: Tuning,
    layouts: BTreeMap<GameFamily, BTreeMap<String, Layout>>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            layout_version: CURRENT_LAYOUT_VERSION,
            tuning: Tuning::default(),
            layouts: BTreeMap::new(),
        }
    }
}

impl Profile {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let mut profile: Self = std::fs::read(path)
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default();
        profile.tuning.dead_zone = profile.tuning.dead_zone.min(50);
        profile.tuning.curve = profile.tuning.curve.clamp(10, 30);
        profile.tuning.acceleration = profile.tuning.acceleration.min(100);
        profile.tuning.sensitivity = profile.tuning.sensitivity.clamp(20, 220);
        for layouts in profile.layouts.values_mut() {
            layouts.retain(|tab, row| {
                ControlContext::from_tab(tab).is_some()
                    && Key::BINDABLE.iter().all(|k| row.contains(k))
            });
        }
        if profile.layout_version < CURRENT_LAYOUT_VERSION {
            if let Some(swbf2) = profile.layouts.get_mut(&GameFamily::Swbf2) {
                if let Some(row) = swbf2.get_mut("infantry") {
                    if *row == Key::BINDABLE {
                        swbf2.remove("infantry");
                    } else {
                        migrate_v1_swbf2_infantry(row);
                    }
                }
                if swbf2.is_empty() {
                    profile.layouts.remove(&GameFamily::Swbf2);
                }
            }
            profile.layout_version = CURRENT_LAYOUT_VERSION;
        }
        profile
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        bfe_desktop::settings::write_atomic(dir, FILE, &bytes, |v| {
            serde_json::from_slice::<Self>(v).is_ok()
        })
        .map_err(|e| format!("Controller settings could not be saved ({e})"))
    }

    fn layout(&self, game: GameFamily, context: ControlContext) -> Layout {
        self.layouts
            .get(&game)
            .and_then(|v| v.get(context.tab()))
            .copied()
            .unwrap_or(Key::BINDABLE)
    }

    pub fn logical(&self, game: GameFamily, seat: ControlContext, physical: Key) -> Key {
        let idx = Key::BINDABLE.iter().position(|&k| k == physical);
        idx.map_or(physical, |i| self.layout(game, seat)[i])
    }

    pub fn caption(
        &self,
        game: GameFamily,
        seat: ControlContext,
        logical: Key,
        face: Face,
    ) -> &'static str {
        let layout = self.layout(game, seat);
        let physical = layout
            .iter()
            .position(|&k| k == logical)
            .map_or(logical, |i| Key::BINDABLE[i]);
        glyph(physical, face)
    }
}

pub(super) fn glyph(key: Key, face: Face) -> &'static str {
    use Key::*;
    let [a, b, x, y] = face.names();
    match key {
        South => a,
        East => b,
        West => x,
        North => y,
        Lt | Rt | Lb | Rb => {
            let shoulders = match face {
                Face::PlayStation => ["L2", "R2", "L1", "R1"],
                Face::Nintendo => ["ZL", "ZR", "L", "R"],
                _ => ["LT", "RT", "LB", "RB"],
            };
            shoulders[match key {
                Lt => 0,
                Rt => 1,
                Lb => 2,
                _ => 3,
            }]
        }
        Ls => crate::app::text_language::caption("L stick"),
        Rs => crate::app::text_language::caption("R stick"),
        Up => "↑",
        Down => "↓",
        Left => "←",
        Right => "→",
        Back => match face {
            Face::PlayStation => "Share",
            Face::Nintendo => "−",
            _ => "Back",
        },
        Start => match face {
            Face::PlayStation => "Options",
            Face::Nintendo => "+",
            _ => "Start",
        },
    }
}

/// PLAYSTATION CONTROLLER (Direct or Standard) only does something on Windows.
const PLAYSTATION_PATH_ROW: bool = cfg!(windows);

/// The tuning rows of CONTROLLER OPTIONS: (id, label, value text, slider position).
fn rows(t: Tuning, face: Option<Face>) -> Vec<PadRow> {
    rows_with(t, face, PLAYSTATION_PATH_ROW)
}

fn rows_with(t: Tuning, face: Option<Face>, playstation_path: bool) -> Vec<PadRow> {
    let on = |b| if b { "ON" } else { "OFF" }.to_string();
    let slider = |id: &str, label: &str, value: String, at: f64| PadRow {
        id: id.into(),
        label: label.into(),
        value,
        slider: Some(at.clamp(0., 1.)),
        note: "",
    };
    let choice = |id: &str, label: &str, value: String| PadRow { id: id.into(), label: label.into(), value, slider: None, note: "" };
    let confirm = match (face.unwrap_or(Face::Xbox), t.swap_confirm) {
        (Face::Generic, false) => "BOTTOM".into(),
        (Face::Generic, true) => "RIGHT".into(),
        (f, false) => say!("{button} (BOTTOM)", button = f.names()[0]),
        (f, true) => say!("{button} (RIGHT)", button = f.names()[1]),
    };
    let path = if t.playstation_direct { "DIRECT" } else { "STANDARD" };
    let playstation = playstation_path.then(|| choice("pad.playstationDirect", "PLAYSTATION CONTROLLER", path.into()));
    let mut rows = vec![
        slider("pad.deadZone", "STICK DEAD ZONE", format!("{}%", t.dead_zone), f64::from(t.dead_zone) / 50.),
        PadRow {
            note: "RAISE TO IGNORE SMALL LEFT STICK MOVEMENTS ON FOOT",
            ..slider(
                "pad.movementThreshold",
                "MOVEMENT THRESHOLD",
                format!("{}%", t.movement_threshold),
                f64::from(t.movement_threshold) / f64::from(MAX_MOVEMENT_THRESHOLD),
            )
        },
        slider("pad.sensitivity", "LOOK SENSITIVITY", format!("{}%", t.sensitivity), f64::from(t.sensitivity - 20) / 200.),
        slider("pad.curve", "LOOK RESPONSE CURVE", format!("{:.1}", f64::from(t.curve) / 10.), f64::from(t.curve - 10) / 20.),
        slider("pad.acceleration", "LOOK ACCELERATION", format!("{}%", t.acceleration), f64::from(t.acceleration) / 100.),
        choice("pad.invert", "INVERT LOOK", on(t.invert)),
        choice("pad.vibration", "VIBRATION", t.vibration.label().into()),
        choice("pad.assist", "AIM ASSIST", on(t.assist)),
        choice("pad.swapConfirm", "MENU CONFIRM", confirm),
    ];
    rows.extend(playstation);
    rows
}

/// The 2005 control hints worded for a game pad, in the game's hint order and its bracket
/// style, naming the buttons the player's layout gives each action on this pad.
pub(super) fn hint_texts(profile: &Profile, face: Face, craft_entry: Option<&str>) -> Vec<String> {
    use crate::input::controller::{default_key, Binding::*};
    use crate::generated_input::{ClientAction as Action, ClientFlightAction as FlightAction};
    use ControlContext::{Infantry, Jedi, Starfighter, Vehicle};
    let game = GameFamily::Swbf2;
    let key = |seat, action| default_key(game, seat, action).map_or("?", |k| profile.caption(game, seat, k, face));
    let jump = key(Infantry, Press(Action::Jump));
    let lock = key(Starfighter, Flight(FlightAction::TargetLock));
    let land = key(Starfighter, Flight(FlightAction::Takeoff));
    vec![
        say!("Jetpack: [{jump}] twice to activate, [{jump}] again to deactivate.", jump),
        say!("Sprint: push forward and click [{key}].", key = key(Infantry, Sprint)),
        say!("[{fire}] or [{second}] to fire and [{next}] or [{other}] to switch weapons.", fire = key(Infantry, Fire(0)), second = key(Infantry, Fire(1)), next = key(Infantry, Press(Action::NextPrimary)), other = key(Infantry, Press(Action::NextSecondary))),
        say!("[{key}] to target an enemy; hold down to deselect.", key = key(Infantry, Lock)),
        say!("Activate boost: push forward and click [{key}].", key = key(Vehicle, Boost)),
        match craft_entry.filter(|text| !text.is_empty()) {
            Some(pattern) => bfe_battle_ui::battle2::tips::bind(pattern, &[key(Infantry, Press(Action::Use)).to_owned()]),
            None => say!("Enter/Exit vehicle: [{key}]", key = key(Infantry, Press(Action::Use))),
        },
        say!("Enter/Exit turret: [{key}]", key = key(Infantry, Press(Action::Use))),
        say!("Take off / land: [{key}]", key = land),
        say!("Switch seats in vehicle: [{key}]", key = key(Vehicle, Press(Action::NextPrimary))),
        say!("Lightsaber attack: [{key}]", key = key(Jedi, Fire(0))),
        say!("Lightsaber block: tap [{key}].", key = key(Jedi, Block)),
        say!("Force jump: [{key}] twice.", key = key(Jedi, Press(Action::Jump))),
        say!("Force powers: [{key}]", key = key(Jedi, Fire(1))),
        crate::app::text_language::caption("Use the left stick to climb, dive and turn; the right stick sets the speed.").into(),
        say!("Primary fire: [{key}]", key = key(Starfighter, Fire(0))),
        say!("Secondary fire: [{key}]", key = key(Starfighter, Fire(1))),
        say!("Evasive maneuvers: [{key}] with a left stick direction.", key = key(Starfighter, Flight(FlightAction::Trick))),
        say!("Activate thrusters: click [{key}].", key = key(Starfighter, Boost)),
        say!("Lock-on to or switch targets: [{key}].", key = lock),
        say!("Clear targets: hold down [{key}].", key = lock),
        say!("Press [{key}] to land.", key = land),
    ]
}

/// The connected pad in words, for the pages' first row and heading: its own name when it
/// gives one, else its button layout. Windows also shows XINPUT or, for a
/// PlayStation controller, DIRECT or STANDARD.
pub(super) fn device(face: Option<Face>, name: &str, path: Option<&str>) -> String {
    let words = device_words(face, name);
    match path {
        Some(path) if face.is_some() => format!("{words}, {}", crate::app::text_language::caption(path)),
        _ => words,
    }
}

fn device_words(face: Option<Face>, name: &str) -> String {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    if face.is_some() && !name.is_empty() {
        return name.to_uppercase();
    }
    crate::app::text_language::caption(match face {
        None => "NONE CONNECTED",
        Some(Face::Xbox) => "XBOX LAYOUT",
        Some(Face::PlayStation) => "PLAYSTATION LAYOUT",
        Some(Face::Nintendo) => "NINTENDO LAYOUT",
        Some(Face::Generic) => "CONNECTED",
    }).into()
}

/// What the two Options pages show for `family`'s seat `tab`, named for `face` (the pad's
/// own name: `name`, how it is read: `path`).
pub(super) fn page(profile: &Profile, family: GameFamily, tab: &str, face: Option<Face>, name: &str, path: Option<&str>) -> PadPage {
    let seat = ControlContext::from_tab(tab).unwrap_or(ControlContext::Infantry);
    let names = face.unwrap_or(Face::Xbox);
    let buttons = Key::BINDABLE
        .iter()
        .map(|&key| PadButton {
            glyph: glyph(key, names).into(),
            action: binding(family, seat, profile.logical(family, seat, key)).label_in(family).to_uppercase(),
        })
        .collect();
    PadPage { device: device(face, name, path), rows: rows(profile.tuning, face), buttons }
}

/// One change from the Options pages. Saves and returns true when the profile changed; a
/// failed save leaves the profile as it was and returns the error to show.
pub(super) fn apply(profile: &mut Profile, event: &PadEvent, dir: &Path) -> Result<bool, String> {
    let mut next = profile.clone();
    let t = &mut next.tuning;
    let step = |v: u8, by: i32, lo: u8, hi: u8| (i32::from(v) + by).clamp(i32::from(lo), i32::from(hi)) as u8;
    let at = |ratio: f64, lo: u8, hi: u8| (f64::from(lo) + ratio.clamp(0., 1.) * f64::from(hi - lo)).round() as u8;
    match event {
        PadEvent::Step { id, dir } => match id.as_str() {
            "pad.deadZone" => t.dead_zone = step(t.dead_zone, *dir, 0, 50),
            "pad.movementThreshold" => t.movement_threshold = step(t.movement_threshold, *dir, 0, MAX_MOVEMENT_THRESHOLD),
            "pad.sensitivity" => t.sensitivity = step(t.sensitivity, dir * 5, 20, 220),
            "pad.curve" => t.curve = step(t.curve, *dir, 10, 30),
            "pad.acceleration" => t.acceleration = step(t.acceleration, dir * 5, 0, 100),
            "pad.invert" => t.invert = !t.invert,
            "pad.vibration" => t.vibration = t.vibration.step(*dir),
            "pad.assist" => t.assist = !t.assist,
            "pad.swapConfirm" => t.swap_confirm = !t.swap_confirm,
            "pad.playstationDirect" => t.playstation_direct = !t.playstation_direct,
            _ => {}
        },
        PadEvent::Ratio { id, ratio } => match id.as_str() {
            "pad.deadZone" => t.dead_zone = at(*ratio, 0, 50),
            "pad.movementThreshold" => t.movement_threshold = at(*ratio, 0, MAX_MOVEMENT_THRESHOLD),
            "pad.sensitivity" => t.sensitivity = at(*ratio, 20, 220),
            "pad.curve" => t.curve = at(*ratio, 10, 30),
            "pad.acceleration" => t.acceleration = at(*ratio, 0, 100),
            _ => {}
        },
        PadEvent::ResetSettings => *t = Tuning::default(),
        PadEvent::ResetLayout { family, tab } => {
            if let Some(layouts) = next.layouts.get_mut(family) {
                layouts.remove(tab.as_str());
                if layouts.is_empty() {
                    next.layouts.remove(family);
                }
            }
        }
        PadEvent::Rebind { .. } => {}
    }
    save_if_changed(profile, next, dir)
}

/// Gives the action of button row `row` in `family`'s seat `seat` to the button `pressed`:
/// the two buttons swap, so every action stays reachable. Pressing the row's own button
/// changes nothing.
pub(super) fn rebind(profile: &mut Profile, family: GameFamily, seat: ControlContext, row: usize, pressed: Key, dir: &Path) -> Result<bool, String> {
    let mut next = profile.clone();
    if let Some(from) = Key::BINDABLE.iter().position(|&k| k == pressed).filter(|&i| i != row && row < Key::BINDABLE.len()) {
        let mut layout = next.layout(family, seat);
        layout.swap(row, from);
        next.layouts.entry(family).or_default().insert(seat.tab().into(), layout);
    }
    save_if_changed(profile, next, dir)
}

fn save_if_changed(profile: &mut Profile, next: Profile, dir: &Path) -> Result<bool, String> {
    if next == *profile {
        return Ok(false);
    }
    next.save(dir)?;
    *profile = next;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_threshold_slider_has_help_in_each_menu_language() {
        use bfe_interface::{widgets::Widget, OptionsController, Settings};
        let mut ctrl = OptionsController::new(Settings::new(), Default::default());
        ctrl.pad.page = page(&Profile::default(), GameFamily::Swbf2, "infantry", Some(Face::PlayStation), "", None);
        let screen = ctrl.controller_screen();
        let Some(Widget::Options(rows)) = screen.widget("rows") else { panic!("controller options") };
        let row = rows.items.iter().find(|r| r.id == "pad.movementThreshold").unwrap();
        assert_eq!((row.label.as_str(), row.value_text.as_str(), row.ratio), ("MOVEMENT THRESHOLD", "10%", 0.2));
        assert!(row.note.contains("LEFT STICK") && row.note.contains("ON FOOT"));
        for catalogue in [include_str!("../catalogue-de.json"), include_str!("../catalogue-fr.json")] {
            let entries: BTreeMap<String, String> = serde_json::from_str(catalogue).unwrap();
            for text in [&row.label, &row.note] {
                assert!(!entries[text].is_empty());
                assert_ne!(&entries[text], text);
            }
        }
    }

    #[test]
    fn every_pilot_button_is_named_in_each_menu_language() {
        let page = page(&Profile::default(), GameFamily::Swbf2, ControlContext::Starfighter.tab(), None, "", None);
        assert!(page.buttons.iter().any(|b| b.action == "CHANGE VIEW"));
        for catalogue in [include_str!("../catalogue-de.json"), include_str!("../catalogue-fr.json")] {
            let entries: BTreeMap<String, String> = serde_json::from_str(catalogue).unwrap();
            for button in &page.buttons {
                assert!(entries.contains_key(&button.action), "{}", button.action);
            }
        }
    }

    #[test]
    fn movement_threshold_survives_restart_and_reset_preserves_both_games_layouts() {
        let dir = std::env::temp_dir().join(format!("bfe-pad-movement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE);
        let mut layout = Key::BINDABLE;
        layout.swap(0, 1);
        let old = serde_json::json!({
            "layout_version": 2,
            "tuning": {"dead_zone": 24, "sensitivity": 145, "invert": true},
            "layouts": {"swbf1": {"infantry": layout}, "swbf2": {"infantry": layout}}
        });
        let bytes = serde_json::to_vec_pretty(&old).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        let mut profile = Profile::load(&dir);
        let original = profile.tuning;
        let step = |dir| PadEvent::Step { id: "pad.movementThreshold".into(), dir };
        let slider = |ratio| PadEvent::Ratio { id: "pad.movementThreshold".into(), ratio };
        assert_eq!(original.movement_threshold, 10);
        assert_eq!(apply(&mut profile, &slider(0.2), &dir), Ok(false));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert_eq!(apply(&mut profile, &step(1), &dir), Ok(true));
        assert_eq!(Profile::load(&dir).tuning, Tuning { movement_threshold: 11, ..original });
        for (ratio, expected, dir_step) in [(-0.1, 0, -1), (1.1, 50, 1)] {
            assert_eq!(apply(&mut profile, &slider(ratio), &dir), Ok(true));
            profile = Profile::load(&dir);
            assert_eq!(profile.tuning, Tuning { movement_threshold: expected, ..original });
            assert_eq!(apply(&mut profile, &step(dir_step), &dir), Ok(false));
        }
        let raised = profile.clone();
        assert_eq!(apply(&mut profile, &PadEvent::ResetSettings, &dir), Ok(true));
        let reset = Profile::load(&dir);
        assert_eq!(reset.tuning, Tuning::default());
        assert!(!std::fs::read_to_string(&file).unwrap().contains("movement_threshold"));
        for game in [GameFamily::Swbf1, GameFamily::Swbf2] {
            for p in [&raised, &reset] {
                assert_eq!(p.logical(game, ControlContext::Infantry, Key::South), Key::East);
            }
        }
        for (value, expected) in [("-1", 0), ("999", 50), ("null", 10)] {
            let mut bad = old.clone();
            bad["tuning"]["movement_threshold"] = serde_json::from_str(value).unwrap();
            std::fs::write(&file, bad.to_string()).unwrap();
            let loaded = Profile::load(&dir);
            assert_eq!(loaded.tuning, Tuning { movement_threshold: expected, ..original });
            assert_eq!(loaded.layouts, reset.layouts);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Invented profile folder: browsing and pressing a row's own button write nothing; a
    // rebind swaps two buttons, survives a reload and leaves the released player file alone;
    // the pages' steps, slider drags and resets change only the controller file.
    #[test]
    fn only_a_change_writes_the_profile_and_rebinds_and_tuning_survive_reload() {
        let dir = std::env::temp_dir().join(format!("bfe-pad-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let released = dir.join("player-settings.json");
        assert_eq!(directory(&dir, bfe_shell::profile::DEFAULT_PLAYER_NAME), dir);
        let other = directory(&dir, "../Pilot");
        assert!(other.starts_with(dir.join("controllers")));
        assert_ne!(other, directory(&dir, "Pilot"));
        assert!(!other.exists());
        let bytes = b"{ \"legacy\": 1 }\n";
        std::fs::write(&released, bytes).unwrap();
        let mut profile = Profile::load(&dir);
        let (game, seat) = (GameFamily::Swbf2, ControlContext::Infantry);
        let shown = page(&profile, game, "infantry", Some(Face::Xbox), "", None);
        assert_eq!(shown.device, "XBOX LAYOUT");
        let named = page(&profile, game, "infantry", Some(Face::PlayStation), " DualSense  Wireless Controller ", None);
        assert_eq!(named.device, "DUALSENSE WIRELESS CONTROLLER");
        let direct = page(&profile, game, "infantry", Some(Face::PlayStation), "DualSense Wireless Controller", Some("DIRECT"));
        assert_eq!(direct.device, "DUALSENSE WIRELESS CONTROLLER, DIRECT");
        assert_eq!(device(Some(Face::Xbox), "Flydigi Vader 5 Pro", Some("XINPUT")), "FLYDIGI VADER 5 PRO, XINPUT");
        assert_eq!(page(&profile, game, "infantry", None, "stale", Some("DIRECT")).device, "NONE CONNECTED");
        assert_eq!((shown.buttons[0].glyph.as_str(), shown.buttons[0].action.as_str()), ("A", "JUMP"));
        assert_eq!(rebind(&mut profile, game, seat, 1, Key::East, &dir), Ok(false));
        assert!(!dir.join(FILE).exists());
        assert_eq!(rebind(&mut profile, game, seat, 1, Key::South, &dir), Ok(true));
        assert_eq!(apply(&mut profile, &PadEvent::Step { id: "pad.curve".into(), dir: 1 }, &dir), Ok(true));
        assert_eq!(apply(&mut profile, &PadEvent::Ratio { id: "pad.deadZone".into(), ratio: 0.5 }, &dir), Ok(true));
        let saved = Profile::load(&dir);
        assert_eq!(saved.logical(game, seat, Key::East), Key::South);
        assert_eq!(saved.caption(game, seat, Key::South, Face::Xbox), "B");
        assert_eq!((saved.tuning.curve, saved.tuning.dead_zone), (21, 25));
        assert_eq!(saved.logical(game, ControlContext::Jedi, Key::East), Key::East);
        let reset = PadEvent::ResetLayout { family: game, tab: "infantry".into() };
        assert_eq!(apply(&mut profile, &reset, &dir), Ok(true));
        assert_eq!(apply(&mut profile, &PadEvent::ResetSettings, &dir), Ok(true));
        assert!(Profile::load(&dir) == Profile::default());
        assert_eq!(std::fs::read(released).unwrap(), bytes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // One pad wording for each of the 2005 game's 21 hints, every button named, following
    // the pad's own names and a rebind (invented profile, no file).
    #[test]
    fn pad_hints_follow_the_display_language_without_a_mission_table() {
        crate::app::text_language::in_german(|| {
            assert_eq!(device(None, "", None), "KEIN CONTROLLER VERBUNDEN");
            assert_eq!(device(Some(Face::Xbox), "", None), "XBOX-BELEGUNG");
            assert_eq!(device(Some(Face::PlayStation), "SPACE", Some("DIRECT")), "SPACE, DIREKT");
            let hints = hint_texts(&Profile::default(), Face::Xbox, None);
            assert!(hints[1].contains("[L-Stick]"), "{}", hints[1]);
            assert_eq!(hints[5], "Ein-/Aussteigen: [Y]");
            assert!(hints[13].starts_with("Mit dem linken Stick"));
        });
    }

    #[test]
    fn every_2005_hint_names_the_pads_buttons_and_follows_a_rebind() {
        let mut profile = Profile::default();
        let xbox = hint_texts(&profile, Face::Xbox, None);
        assert_eq!(xbox.len(), 21);
        assert!(xbox.iter().all(|t| !t.is_empty() && !t.contains('?')), "{xbox:?}");
        assert_eq!(xbox[0], "Jetpack: [A] twice to activate, [A] again to deactivate.");
        assert_eq!(xbox[7], "Take off / land: [A]");
        assert_eq!(hint_texts(&profile, Face::PlayStation, None)[5], "Enter/Exit vehicle: [△]");
        let seat = ControlContext::Infantry;
        let mut layout = profile.layout(GameFamily::Swbf2, seat);
        layout.swap(0, 2);
        profile.layouts.entry(GameFamily::Swbf2).or_default().insert(seat.tab().into(), layout);
        assert_eq!(hint_texts(&profile, Face::Xbox, None)[0], "Jetpack: [X] twice to activate, [X] again to deactivate.");
    }

    #[test]
    fn craft_entry_hint_binds_the_pad_button_in_the_missions_language() {
        use bfe_battle_ui::battle2::tips::slot::ENTER_VEHICLE;
        let mut profile = Profile::default();
        let seat = ControlContext::Infantry;
        let mut layout = profile.layout(GameFamily::Swbf2, seat);
        for button in &mut layout {
            *button = match *button { Key::North => Key::West, Key::West => Key::North, other => other };
        }
        profile.layouts.entry(GameFamily::Swbf2).or_default().insert(seat.tab().into(), layout);
        for (pattern, expected) in [("Board [E]", "Board [X]"), ("Einsteigen", "Einsteigen [X]"), ("Monter [E]", "Monter [X]")] {
            assert_eq!(hint_texts(&profile, Face::Xbox, Some(pattern))[ENTER_VEHICLE], expected);
        }
    }

    // PLAYSTATION CONTROLLER: Direct by default (also for a file written before the row
    // existed), a step switches to Standard and back, saved; the row shows only where it
    // does something (Windows).
    #[test]
    fn playstation_controller_row_switches_direct_and_standard() {
        let dir = std::env::temp_dir().join(format!("bfe-pad-ps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), br#"{"tuning":{"dead_zone":20}}"#).unwrap();
        let mut profile = Profile::load(&dir);
        assert!(profile.tuning.playstation_direct);
        let value = |p: &Profile, shown| {
            rows_with(p.tuning, Some(Face::PlayStation), shown).iter().find(|r| r.id == "pad.playstationDirect").map(|r| r.value.clone())
        };
        assert_eq!(value(&profile, true).as_deref(), Some("DIRECT"));
        assert_eq!(value(&profile, false), None);
        let step = PadEvent::Step { id: "pad.playstationDirect".into(), dir: 1 };
        assert_eq!(apply(&mut profile, &step, &dir), Ok(true));
        assert!(!Profile::load(&dir).tuning.playstation_direct);
        assert_eq!(value(&profile, true).as_deref(), Some("STANDARD"));
        assert_eq!(apply(&mut profile, &step, &dir), Ok(true));
        assert!(Profile::load(&dir).tuning.playstation_direct);
        assert_eq!(rows(profile.tuning, None).iter().any(|r| r.id == "pad.playstationDirect"), cfg!(windows));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn vibration_row_cycles_four_levels_and_loads_legacy_bool_files() {
        use crate::input::controller::VibrationLevel;
        let dir = std::env::temp_dir().join(format!("bfe-pad-vib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE), br#"{"tuning":{"vibration":false}}"#).unwrap();
        let mut profile = Profile::load(&dir);
        assert_eq!(profile.tuning.vibration, VibrationLevel::Off);

        std::fs::write(dir.join(FILE), br#"{"tuning":{"vibration":true}}"#).unwrap();
        profile = Profile::load(&dir);
        assert_eq!(profile.tuning.vibration, VibrationLevel::Medium);
        let shown = page(&profile, GameFamily::Swbf2, "infantry", Some(Face::Nintendo), "", None);
        let vib = shown.rows.iter().find(|r| r.id == "pad.vibration").unwrap();
        assert_eq!(vib.value, "MEDIUM");

        let step = |dir_step| PadEvent::Step { id: "pad.vibration".into(), dir: dir_step };
        assert_eq!(apply(&mut profile, &step(1), &dir), Ok(true));
        assert_eq!(profile.tuning.vibration, VibrationLevel::High);
        assert_eq!(apply(&mut profile, &step(1), &dir), Ok(true));
        assert_eq!(profile.tuning.vibration, VibrationLevel::Off);
        assert_eq!(apply(&mut profile, &step(1), &dir), Ok(true));
        assert_eq!(profile.tuning.vibration, VibrationLevel::Low);
        assert_eq!(Profile::load(&dir).tuning.vibration, VibrationLevel::Low);
        assert_eq!(apply(&mut profile, &step(-1), &dir), Ok(true));
        assert_eq!(profile.tuning.vibration, VibrationLevel::Off);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_v1_migration_preserves_custom_rebinds_and_updates_untouched_defaults() {
        use crate::generated_input::ClientAction as Action;
        use crate::input::controller::Binding;
        let dir = std::env::temp_dir().join(format!("bfe-pad-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Legacy v1 file with only tuning changed (no layouts) gets v2 defaults without rewriting disk.
        let v1_tuning = br#"{"tuning":{"sensitivity":125,"vibration":true}}"#;
        std::fs::write(dir.join(FILE), v1_tuning).unwrap();
        let loaded = Profile::load(&dir);
        assert_eq!(loaded.layout_version, CURRENT_LAYOUT_VERSION);
        assert_eq!(loaded.tuning.sensitivity, 125);
        assert_eq!(
            binding(GameFamily::Swbf2, ControlContext::Infantry, loaded.logical(GameFamily::Swbf2, ControlContext::Infantry, Key::West)),
            Binding::Press(Action::Reload)
        );
        assert_eq!(
            binding(GameFamily::Swbf2, ControlContext::Infantry, loaded.logical(GameFamily::Swbf2, ControlContext::Infantry, Key::Rb)),
            Binding::Press(Action::NextPrimary)
        );
        assert_eq!(std::fs::read(dir.join(FILE)).unwrap(), v1_tuning);

        // 2. Legacy v1 file with a customized 2005 infantry layout (player swapped South <-> West)
        // preserves every physical-button-to-action mapping under v2.
        let mut custom = Key::BINDABLE;
        let s_idx = Key::BINDABLE.iter().position(|&k| k == Key::South).unwrap();
        let w_idx = Key::BINDABLE.iter().position(|&k| k == Key::West).unwrap();
        custom.swap(s_idx, w_idx);
        let v1_custom = serde_json::json!({
            "tuning": { "dead_zone": 20 },
            "layouts": { "swbf2": { "infantry": custom } }
        });
        std::fs::write(dir.join(FILE), serde_json::to_vec(&v1_custom).unwrap()).unwrap();
        let mut migrated = Profile::load(&dir);
        let action_for = |p: &Profile, phys: Key| {
            binding(
                GameFamily::Swbf2,
                ControlContext::Infantry,
                p.logical(GameFamily::Swbf2, ControlContext::Infantry, phys),
            )
        };
        // In v1 this player had: South -> Lock, West -> Jump, Down -> Reload, Lb -> NextPrimary, Rb -> NextSecondary.
        assert_eq!(action_for(&migrated, Key::South), Binding::Lock);
        assert_eq!(action_for(&migrated, Key::West), Binding::Press(Action::Jump));
        assert_eq!(action_for(&migrated, Key::Down), Binding::Press(Action::Reload));
        assert_eq!(action_for(&migrated, Key::Lb), Binding::Press(Action::NextPrimary));
        assert_eq!(action_for(&migrated, Key::Rb), Binding::Press(Action::NextSecondary));

        // Saving after any edit writes layout_version = 2 so a subsequent load does not migrate twice.
        assert_eq!(
            apply(&mut migrated, &PadEvent::Step { id: "pad.swapConfirm".into(), dir: 1 }, &dir),
            Ok(true)
        );
        let reloaded = Profile::load(&dir);
        assert!(reloaded.tuning.swap_confirm);
        assert_eq!(action_for(&reloaded, Key::South), Binding::Lock);
        assert_eq!(action_for(&reloaded, Key::Lb), Binding::Press(Action::NextPrimary));
        let shown = page(&reloaded, GameFamily::Swbf2, "infantry", Some(Face::Nintendo), "", None);
        let confirm = shown.rows.iter().find(|r| r.id == "pad.swapConfirm").unwrap();
        assert_eq!(confirm.value, "A (RIGHT)");

        // Resetting the layout restores the fresh v2 defaults.
        let reset = PadEvent::ResetLayout { family: GameFamily::Swbf2, tab: "infantry".into() };
        assert_eq!(apply(&mut migrated, &reset, &dir), Ok(true));
        assert_eq!(action_for(&migrated, Key::West), Binding::Press(Action::Reload));
        assert_eq!(action_for(&migrated, Key::Rb), Binding::Press(Action::NextPrimary));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
