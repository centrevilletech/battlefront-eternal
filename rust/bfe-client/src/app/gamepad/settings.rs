//! This device profile is only written after an explicit change in Controller Options.
use super::{Face, Key};
use crate::input::controller::{binding, Tuning};
use bfe_family::GameFamily;
use bfe_interface::hotkeys::ControlContext;
use bfe_interface::option_pages::{PadButton, PadEvent, PadPage, PadRow};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "controller-settings.json";

pub(super) fn directory(user_data: &Path, name: &str) -> std::path::PathBuf {
    if name == bfe_shell::profile::DEFAULT_PLAYER_NAME || name.is_empty() {
        return user_data.to_owned();
    }
    use sha2::{Digest, Sha256};
    user_data.join("controllers").join(format!("{:x}", Sha256::digest(name.as_bytes())))
}

type Layout = [Key; 15];

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Profile {
    pub tuning: Tuning,
    layouts: BTreeMap<GameFamily, BTreeMap<String, Layout>>,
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
        Ls => "L stick",
        Rs => "R stick",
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

/// The tuning rows of CONTROLLER OPTIONS: (id, label, value text, slider position).
fn rows(t: Tuning) -> Vec<PadRow> {
    let on = |b| if b { "ON" } else { "OFF" }.to_string();
    let slider = |id: &str, label: &str, value: String, at: f64| PadRow {
        id: id.into(),
        label: label.into(),
        value,
        slider: Some(at.clamp(0., 1.)),
    };
    let choice = |id: &str, label: &str, value: String| PadRow { id: id.into(), label: label.into(), value, slider: None };
    vec![
        slider("pad.deadZone", "STICK DEAD ZONE", format!("{}%", t.dead_zone), f64::from(t.dead_zone) / 50.),
        slider("pad.sensitivity", "LOOK SENSITIVITY", format!("{}%", t.sensitivity), f64::from(t.sensitivity - 20) / 200.),
        slider("pad.curve", "LOOK RESPONSE CURVE", format!("{:.1}", f64::from(t.curve) / 10.), f64::from(t.curve - 10) / 20.),
        slider("pad.acceleration", "LOOK ACCELERATION", format!("{}%", t.acceleration), f64::from(t.acceleration) / 100.),
        choice("pad.invert", "INVERT LOOK", on(t.invert)),
        choice("pad.vibration", "VIBRATION", on(t.vibration)),
        choice("pad.assist", "AIM ASSIST", on(t.assist)),
    ]
}

/// The 2005 control hints worded for a game pad, in the game's hint order and its bracket
/// style, naming the buttons the player's layout gives each action on this pad.
pub(super) fn hint_texts(profile: &Profile, face: Face) -> Vec<String> {
    use crate::input::controller::{default_key, Binding::*};
    use crate::generated_input::{ClientAction as Action, ClientFlightAction as FlightAction};
    use ControlContext::{Infantry, Jedi, Starfighter, Vehicle};
    let game = GameFamily::Swbf2;
    let key = |seat, action| default_key(game, seat, action).map_or("?", |k| profile.caption(game, seat, k, face));
    let jump = key(Infantry, Press(Action::Jump));
    let lock = key(Starfighter, Flight(FlightAction::TargetLock));
    let land = key(Starfighter, Flight(FlightAction::Takeoff));
    vec![
        format!("Jetpack: [{jump}] twice to activate, [{jump}] again to deactivate."),
        format!("Sprint: push forward and click [{}].", key(Infantry, Sprint)),
        format!(
            "[{}] or [{}] to fire and [{}] or [{}] to switch weapons.",
            key(Infantry, Fire(0)),
            key(Infantry, Fire(1)),
            key(Infantry, Press(Action::NextPrimary)),
            key(Infantry, Press(Action::NextSecondary))
        ),
        format!("[{}] to target an enemy; hold down to deselect.", key(Infantry, Lock)),
        format!("Activate boost: push forward and click [{}].", key(Vehicle, Boost)),
        format!("Enter/Exit vehicle: [{}]", key(Infantry, Press(Action::Use))),
        format!("Enter/Exit turret: [{}]", key(Infantry, Press(Action::Use))),
        format!("Take off / land: [{land}]"),
        format!("Switch seats in vehicle: [{}]", key(Vehicle, Press(Action::NextPrimary))),
        format!("Lightsaber attack: [{}]", key(Jedi, Fire(0))),
        format!("Lightsaber block: tap [{}].", key(Jedi, Block)),
        format!("Force jump: [{}] twice.", key(Jedi, Press(Action::Jump))),
        format!("Force powers: [{}]", key(Jedi, Fire(1))),
        "Use the left stick to climb, dive and turn; the right stick sets the speed.".into(),
        format!("Primary fire: [{}]", key(Starfighter, Fire(0))),
        format!("Secondary fire: [{}]", key(Starfighter, Fire(1))),
        format!("Evasive maneuvers: [{}] with a left stick direction.", key(Starfighter, Flight(FlightAction::Trick))),
        format!("Activate thrusters: click [{}].", key(Starfighter, Boost)),
        format!("Lock-on to or switch targets: [{lock}]."),
        format!("Clear targets: hold down [{lock}]."),
        format!("Press [{land}] to land."),
    ]
}

/// The connected pad in words, for the pages' first row and heading.
pub(super) fn device(face: Option<Face>) -> String {
    match face {
        None => "NONE CONNECTED",
        Some(Face::Xbox) => "XBOX LAYOUT",
        Some(Face::PlayStation) => "PLAYSTATION LAYOUT",
        Some(Face::Nintendo) => "NINTENDO LAYOUT",
        Some(Face::Generic) => "CONNECTED",
    }
    .into()
}

/// What the two Options pages show for `family`'s seat `tab`, named for `face`.
pub(super) fn page(profile: &Profile, family: GameFamily, tab: &str, face: Option<Face>) -> PadPage {
    let seat = ControlContext::from_tab(tab).unwrap_or(ControlContext::Infantry);
    let names = face.unwrap_or(Face::Xbox);
    let buttons = Key::BINDABLE
        .iter()
        .map(|&key| PadButton {
            glyph: glyph(key, names).into(),
            action: binding(family, seat, profile.logical(family, seat, key)).label_in(family).to_uppercase(),
        })
        .collect();
    PadPage { device: device(face), rows: rows(profile.tuning), buttons }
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
            "pad.sensitivity" => t.sensitivity = step(t.sensitivity, dir * 5, 20, 220),
            "pad.curve" => t.curve = step(t.curve, *dir, 10, 30),
            "pad.acceleration" => t.acceleration = step(t.acceleration, dir * 5, 0, 100),
            "pad.invert" => t.invert = !t.invert,
            "pad.vibration" => t.vibration = !t.vibration,
            "pad.assist" => t.assist = !t.assist,
            _ => {}
        },
        PadEvent::Ratio { id, ratio } => match id.as_str() {
            "pad.deadZone" => t.dead_zone = at(*ratio, 0, 50),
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
        let shown = page(&profile, game, "infantry", Some(Face::Xbox));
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
    fn every_2005_hint_names_the_pads_buttons_and_follows_a_rebind() {
        let mut profile = Profile::default();
        let xbox = hint_texts(&profile, Face::Xbox);
        assert_eq!(xbox.len(), 21);
        assert!(xbox.iter().all(|t| !t.is_empty() && !t.contains('?')), "{xbox:?}");
        assert_eq!(xbox[0], "Jetpack: [A] twice to activate, [A] again to deactivate.");
        assert_eq!(xbox[7], "Take off / land: [A]");
        assert_eq!(hint_texts(&profile, Face::PlayStation)[5], "Enter/Exit vehicle: [△]");
        let seat = ControlContext::Infantry;
        let mut layout = profile.layout(GameFamily::Swbf2, seat);
        layout.swap(0, 2);
        profile.layouts.entry(GameFamily::Swbf2).or_default().insert(seat.tab().into(), layout);
        assert_eq!(hint_texts(&profile, Face::Xbox)[0], "Jetpack: [X] twice to activate, [X] again to deactivate.");
    }
}
