//! Battlefront II presentation entry for either an observed world or a recorded battle.
mod art;
mod chat;
mod flight;
mod ground;
mod launcher;
mod lettering;
mod linger;
pub(in crate::app) use launcher::HeroRow;
mod live;
#[cfg(test)]
mod scripts;
mod sharp;
mod view;
pub use art::ScreenArt;
pub use sharp::SharpArt;
pub(super) use live::Live;

use bfe_battle_ui::battle2::{open_for_map, ChatEntry, Phase, Screens};
use bfe_family::GameFamily;
use crate::app::text_language::{binding_keys, table_words};
use std::path::Path;

/// Admission opens only the selected game's resources. The caller owns the released controllers.
pub enum Presentation<T> {
    Released(T),
    BattlefrontII(Box<Screens>),
}

impl<T> Presentation<T> {
    pub fn admit(
        family: GameFamily,
        released: impl FnOnce() -> Result<T, String>,
        root: &Path,
        locale: &str,
        settings: &bfe_interface::Settings,
    ) -> Result<Self, String> {
        let mut presentation = open_for_map(
            family,
            || released().map(Self::Released),
            || {
                Screens::open(root, locale)
                    .map(Box::new)
                    .map(Self::BattlefrontII)
            },
        )?;
        presentation.apply_bindings(settings);
        Ok(presentation)
    }

    /// Refresh cached key captions when the player's bindings change during a battle.
    pub fn apply_bindings(&mut self, settings: &bfe_interface::Settings) {
        if let Self::BattlefrontII(screens) = self {
            apply_screen_bindings(screens, settings);
        }
    }
}

/// The kind of battle the HUD is drawn for. The one-flag carrier's instruction, triangle and small-map
/// changes are ours: Classic keeps the original's own mark on the small map and nothing else.
fn shown_mode(screens: &Screens, mode: bfe_battle_ui::battle2::Mode) -> bfe_battle_ui::battle2::Mode {
    use bfe_battle_ui::battle2::Mode;
    if mode == Mode::OneFlag && !screens.reticle.enhanced { Mode::Other } else { mode }
}

pub(super) fn apply_screen_bindings(screens: &mut Screens, settings: &bfe_interface::Settings) {
    screens.flag_goal_hint = crate::app::text_language::caption(screens.flag_goal).into();
    // AIMING RETICLE: Enhanced unless it says "classic", as for the 2004 reticle.
    screens.reticle.enhanced = settings.get_string("reticleEffects") != "classic";
    screens.tooltips = settings.get_bool("gameplayTips");
    screens.long_chat = settings.get_string("chatDuration") == "long";
    // The game pad's captions stay through a settings change (`set_pad_captions`).
    if screens.pad_hints.is_empty() {
        screens.takeoff_key = crate::app::control_strings::takeoff_caption(GameFamily::Swbf2, settings, |key| {
            table_words(&screens.catalog, key)
        });
        screens.hero_keys = hero_key_captions(settings, |key| table_words(&screens.catalog, key));
    }
    bind_keyboard_hints(screens, settings);
}

/// A settings change during the battle. Switching the hints off starts them over, also when they
/// are back on before the battle draws again (both in one pause).
pub(super) fn refresh_screens(screens: &mut Screens, tips: &mut bfe_battle_ui::battle2::Tips, settings: &bfe_interface::Settings) {
    apply_screen_bindings(screens, settings);
    if !screens.tooltips {
        *tips = Default::default();
    }
}

/// The captions and hints of the game pad in use, until `restore_key_captions`.
pub(super) fn set_pad_captions(screens: &mut Screens, [takeoff, accept, decline]: [&str; 3], hints: Vec<String>) {
    screens.takeoff_key = takeoff.into();
    screens.hero_keys = [accept.into(), decline.into()];
    screens.pad_hints = hints;
}

/// The player is back on the keyboard and mouse.
pub(super) fn restore_key_captions(screens: &mut Screens, settings: &bfe_interface::Settings) {
    screens.pad_hints.clear();
    apply_screen_bindings(screens, settings);
}

/// PC templates name keys in the order of the actions below. A translated
/// field can differ from the key caption and an action can occur twice.
fn bind_keyboard_hints(screens: &mut Screens, settings: &bfe_interface::Settings) {
    use bfe_battle_ui::battle2::{tips::{self, slot::*}, CHANGE_UNIT};
    use bfe_interface::hotkeys::{swbf2_key_caption, ControlContext::*};
    let [infantry, vehicle, jedi, flight] =
        [Infantry, Vehicle, Jedi, Starfighter].map(|context| context.bindings(settings));
    let catalog = &screens.catalog;
    let bind = |id: &str, bindings: &std::collections::BTreeMap<String, Vec<String>>, actions: &[(&str, &str)]| {
        let pattern = catalog.localized(id);
        let keys: Vec<_> = actions.iter().map(|&(action, named)| {
            let codes = bindings.get(action).map_or(&[][..], Vec::as_slice);
            codes.iter().find(|code| *code == named).or(codes.first()).map_or_else(
                String::new, |code| binding_keys(&swbf2_key_caption(code, |name| table_words(catalog, name))),
            )
        }).collect();
        if catalog.preferred(id).is_none() && bfe_render::hud_model2::language::active().code() != "en" {
            let key = keys.first().map_or("", String::as_str);
            let is = |slot: usize| id == tips::DEFS[slot].text;
            // Keys held together, after the control's own name: "Sprint: [W] + [SHIFT]".
            let held = |name: &str, rest: &[String]| format!("{} [{key}] + [{}]",
                crate::app::text_language::label(crate::app::text_language::caption(name), false), rest.join("] / ["));
            return match id {
                _ if is(JETPACK) => bfe_render::say!("Jetpack: [{jump}] twice to activate, [{jump}] again to deactivate.", jump = key),
                _ if is(SPRINT) => held("SPRINT:", &keys[1..]),
                _ if is(BOOST) || is(THRUSTERS) => held("BOOST:", &keys[1..2]),
                _ if is(EVASIVE) => held("EVASIVE MANEUVER:", &keys[1..]),
                _ if is(FIRE_AND_SWITCH) => bfe_render::say!("[{fire}] or [{second}] to fire and [{next}] or [{other}] to switch weapons.",
                    fire = key, second = keys[1], next = keys[2], other = keys[3]),
                _ if is(TARGET) => bfe_render::say!("[{key}] to target an enemy; hold down to deselect.", key = key),
                _ if is(SABER_ATTACK) => bfe_render::say!("Lightsaber attack: [{key}]", key = key),
                _ if is(SABER_BLOCK) => bfe_render::say!("Lightsaber block: tap [{key}].", key = key),
                _ if is(FORCE_JUMP) => bfe_render::say!("Force jump: [{key}] twice.", key = key),
                _ if is(FORCE_POWERS) => bfe_render::say!("Force powers: [{key}]", key = key),
                _ if is(PRIMARY_FIRE) => bfe_render::say!("Primary fire: [{key}]", key = key),
                _ if is(SECONDARY_FIRE) => bfe_render::say!("Secondary fire: [{key}]", key = key),
                _ if is(LOCK_ON) => bfe_render::say!("Lock-on to or switch targets: [{key}].", key = key),
                _ if is(CLEAR_TARGETS) => bfe_render::say!("Clear targets: hold down [{key}].", key = key),
                CHANGE_UNIT => bfe_render::say!("Change unit: [{key}]", key = key),
                _ if id == tips::DEFS[ENTER_VEHICLE].text => bfe_render::say!("Enter/Exit vehicle: [{key}]", key = key),
                _ if id == tips::DEFS[ENTER_TURRET].text => bfe_render::say!("Enter/Exit turret: [{key}]", key = key),
                _ if id == tips::DEFS[TAKE_OFF].text => bfe_render::say!("Take off: [{key}]", key = key),
                _ if id == tips::DEFS[LAND].text => bfe_render::say!("Land: [{key}]", key = key),
                _ if id == tips::DEFS[SWITCH_SEATS].text => bfe_render::say!("Switch seats: [{next}] / [{previous}]",
                    next = key, previous = keys.get(1).map_or("", String::as_str)),
                _ => pattern.map_or_else(String::new, |pattern| tips::bind(pattern, &keys)),
            };
        }
        pattern.map_or_else(String::new, |pattern| tips::bind(pattern, &keys))
    };
    let use_key = [("presses.use", "KeyE")];
    screens.change_unit_hint = bind(CHANGE_UNIT, &infantry, &use_key);
    screens.keyboard_hints = tips::DEFS.iter().enumerate().map(|(slot, def)| {
        let id = def.text;
        match slot {
            JETPACK => bind(id, &infantry, &[("presses.jump", "Space")]),
            SPRINT => bind(id, &infantry, &[("axes.forward+", "KeyW"), ("holds.sprint", "ShiftLeft")]),
            FIRE_AND_SWITCH => bind(id, &infantry, &[("holds.firePrimary", "Mouse0"), ("holds.fireSecondary", "Mouse2"),
                ("presses.nextSecondary", "WheelUp"), ("presses.nextPrimary", "WheelDown")]),
            TARGET => bind(id, &infantry, &[("presses.targetLock", "KeyQ")]),
            BOOST => bind(id, &vehicle, &[("axes.forward+", "KeyW"), ("holds.boost", "ShiftLeft"), ("axes.forward+", "KeyW")]),
            ENTER_VEHICLE | ENTER_TURRET => bind(id, &infantry, &use_key),
            TAKE_OFF | LAND => bind(id, &flight, &[("takeoff", "Space")]),
            SWITCH_SEATS => bind(id, &vehicle, &[("presses.nextPrimary", "WheelUp"), ("presses.previousPrimary", "WheelDown")]),
            SABER_ATTACK => bind(id, &jedi, &[("holds.firePrimary", "Mouse0")]),
            SABER_BLOCK => bind(id, &jedi, &[("holds.block", "KeyF")]),
            FORCE_JUMP => bind(id, &jedi, &[("presses.jump", "Space")]),
            FORCE_POWERS => bind(id, &jedi, &[("holds.fireSecondary", "Mouse2")]),
            PRIMARY_FIRE => bind(id, &flight, &[("firePrimary", "Mouse0")]),
            SECONDARY_FIRE => bind(id, &flight, &[("fireSecondary", "Mouse2")]),
            EVASIVE => bind(id, &flight, &[("trick", "AltLeft"), ("rollLeft", "KeyA"), ("rollRight", "KeyD"), ("brake", "KeyS")]),
            THRUSTERS => bind(id, &flight, &[("throttle", "KeyW"), ("boost", "ShiftLeft"), ("throttle", "KeyW")]),
            LOCK_ON | CLEAR_TARGETS => bind(id, &flight, &[("targetLock", "KeyQ")]),
            _ => String::new(), // Steering has no keyboard fields.
        }
    }).collect();
}

/// The player's Accept and Decline keys for the hero offer's text, as the 2005 game captions keys: the key the
/// game's text names (F1, F2) while it is still bound, else the leading key bound; empty when none is.
pub(super) fn hero_key_captions<'a>(settings: &bfe_interface::Settings, localized: impl Fn(&str) -> Option<&'a str>) -> [String; 2] {
    let bindings = bfe_interface::hotkeys::ControlContext::Infantry.bindings(settings);
    [("presses.accept", "F1"), ("presses.decline", "F2")].map(|(action, named)| {
        let codes = bindings.get(action).map_or(&[][..], Vec::as_slice);
        codes
            .iter()
            .find(|code| *code == named)
            .or(codes.first())
            .map_or_else(String::new, |code| binding_keys(&bfe_interface::hotkeys::swbf2_key_caption(code, &localized)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translated_hints_follow_rebinding_and_leave_pad_wording_alone() {
        use bfe_battle_ui::battle2::{tips::{DEFS, slot::*}, CHANGE_UNIT};
        use bfe_interface::hotkeys::ControlContext::*;
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        screens.catalog.push_language([
            (DEFS[TAKE_OFF].text, "Décoller [ESPACE]"),
            (DEFS[LAND].text, "Atterrir"),
            (DEFS[TARGET].text, "[Q] et [Q]"),
            (DEFS[SPRINT].text, "[W] + [MAJ]"),
            (CHANGE_UNIT, "Changer"),
            ("ifs.controls.k", "Ké"),
        ]);
        screens.pad_hints = vec!["Pad".into()];
        for (action, code) in [("presses.use", "KeyX"), ("axes.forward+", "KeyP"), ("presses.targetLock", "KeyU")] {
            Infantry.rebind(&mut settings, action, Some(code));
        }
        for (code, caption) in [("KeyJ", "J"), ("KeyK", "KÉ")] {
            Starfighter.rebind(&mut settings, "takeoff", Some(code));
            apply_screen_bindings(&mut screens, &settings);
            assert_eq!(screens.keyboard_hints[TAKE_OFF], format!("Décoller [{caption}]"));
            assert_eq!(screens.keyboard_hints[LAND], format!("Atterrir [{caption}]"));
            assert_eq!(screens.keyboard_hints[TARGET], "[U] et [U]");
            assert!(screens.keyboard_hints[SPRINT].starts_with("[P] + "));
            assert_eq!(screens.change_unit_hint, "Changer [X]");
            assert_eq!(screens.pad_hints, ["Pad"]);
        }
    }

    #[test]
    fn a_hint_the_tables_do_not_hold_shows_nothing_rather_than_a_bare_key() {
        use bfe_battle_ui::battle2::tips::slot::{ENTER_TURRET, TAKE_OFF};
        let mut screens = Screens::new(Default::default());
        apply_screen_bindings(&mut screens, &bfe_interface::Settings::new());
        assert_eq!([&screens.keyboard_hints[TAKE_OFF], &screens.keyboard_hints[ENTER_TURRET], &screens.change_unit_hint], ["", "", ""]);
    }

    #[test]
    fn craft_entry_hint_uses_the_infantry_key_in_each_language() {
        use bfe_battle_ui::battle2::tips::{slot::ENTER_VEHICLE, DEFS};
        use bfe_interface::hotkeys::ControlContext::Infantry;
        for verb in ["Board", "Einsteigen", "Monter"] {
            let mut settings = bfe_interface::Settings::new();
            let mut screens = Screens::new(Default::default());
            let pattern = format!("{verb} [E]");
            screens.catalog.push_language([(DEFS[ENTER_VEHICLE].text, pattern.as_str())]);
            bind_keyboard_hints(&mut screens, &settings);
            assert_eq!(screens.keyboard_hints[ENTER_VEHICLE], pattern);
            Infantry.rebind(&mut settings, "presses.use", Some("KeyB"));
            bind_keyboard_hints(&mut screens, &settings);
            assert_eq!(screens.keyboard_hints[ENTER_VEHICLE], format!("{verb} [B]"));
        }
    }

    #[test]
    fn the_tooltip_setting_reaches_the_battle_and_leaves_the_captions_alone() {
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        assert!(screens.tooltips);
        for on in [false, true, false] {
            settings.set("gameplayTips", on);
            apply_screen_bindings(&mut screens, &settings);
            assert_eq!(screens.tooltips, on);
            assert_eq!(screens.keyboard_hints.len(), bfe_battle_ui::battle2::tips::DEFS.len());
        }
        // The instruction of a one-flag battle follows the kind of battle admitted.
        for goal in [bfe_battle_ui::battle2::FLAG_GOAL_SPACE, bfe_battle_ui::battle2::FLAG_GOAL] {
            screens.flag_goal = goal;
            apply_screen_bindings(&mut screens, &settings);
            assert_eq!(screens.flag_goal_hint, crate::app::text_language::caption(goal));
        }
    }

    #[test]
    fn classic_gives_a_one_flag_carrier_no_cue_the_original_lacks() {
        use bfe_battle_ui::battle2::Mode;
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        for (look, one_flag) in [("enhanced", Mode::OneFlag), ("classic", Mode::Other), ("enhanced", Mode::OneFlag)] {
            settings.set("reticleEffects", look);
            apply_screen_bindings(&mut screens, &settings);
            assert_eq!(shown_mode(&screens, Mode::OneFlag), one_flag, "{look}");
            for mode in [Mode::HeroAssault, Mode::SpaceAssault, Mode::Other] {
                assert_eq!(shown_mode(&screens, mode), mode, "{look}");
            }
        }
    }

    #[test]
    fn the_chat_duration_setting_reaches_the_battle() {
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        for (value, long) in [("standard", false), ("long", true), ("standard", false)] {
            settings.set("chatDuration", value);
            apply_screen_bindings(&mut screens, &settings);
            assert_eq!(screens.long_chat, long);
        }
    }

    // Every settings change refreshes the captions after the pad has set its own for the frame.
    #[test]
    fn hints_the_files_lack_are_the_catalogues_sentences_with_the_players_keys() {
        use bfe_battle_ui::battle2::tips::{slot::*, DEFS};
        let test = concat!(module_path!(), "::hints_the_files_lack_are_the_catalogues_sentences_with_the_players_keys");
        crate::app::text_language::in_language("pt", test, || {
            let mut screens = Screens::new(Default::default());
            // The files' English, which must not show.
            let english: Vec<_> = DEFS.iter().map(|def| (def.text, "English [E] [E] [E] [E]")).collect();
            screens.catalog.push_language(english);
            let mut settings = bfe_interface::Settings::new();
            bfe_interface::hotkeys::ControlContext::Infantry.rebind(&mut settings, "presses.jump", Some("KeyJ"));
            apply_screen_bindings(&mut screens, &settings);
            let hints = &screens.keyboard_hints;
            let lang = bfe_render::hud_model2::language::active();
            let firing = lang.lookup("[{fire}] or [{second}] to fire and [{next}] or [{other}] to switch weapons.").unwrap();
            let word = firing.rsplit(['[', ']']).next().unwrap();
            assert!(!word.is_empty() && hints[FIRE_AND_SWITCH].ends_with(word), "{}", hints[FIRE_AND_SWITCH]);
            assert_eq!(hints[JETPACK].matches("[J]").count(), 2, "{}", hints[JETPACK]);
            for (slot, hint) in hints.iter().enumerate().filter(|(_, hint)| !hint.is_empty()) {
                assert!(slot == STEER || !hint.contains("English"), "{slot}: {hint}");
                assert!(!hint.contains("[]") && !hint.contains('{'), "{slot}: {hint}");
            }
        });
    }

    #[test]
    fn a_settings_change_keeps_the_pads_captions_until_the_keyboard_is_back() {
        use bfe_interface::hotkeys::ControlContext::Starfighter;
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        let mut tips = Default::default();
        apply_screen_bindings(&mut screens, &settings);
        let keys = screens.hero_keys.clone();
        set_pad_captions(&mut screens, ["A", "LEFT", "RIGHT"], vec!["Pad".into()]);
        for on in [false, true] {
            settings.set("gameplayTips", on);
            refresh_screens(&mut screens, &mut tips, &settings);
            assert_eq!(screens.tooltips, on);
            assert_eq!(screens.takeoff_key, "A");
            assert_eq!(screens.hero_keys, ["LEFT", "RIGHT"]);
            assert_eq!(screens.pad_hints, ["Pad"]);
        }
        // A key rebound meanwhile shows once the keyboard is back.
        Starfighter.rebind(&mut settings, "takeoff", Some("KeyJ"));
        refresh_screens(&mut screens, &mut tips, &settings);
        assert_eq!(screens.takeoff_key, "A");
        restore_key_captions(&mut screens, &settings);
        assert_eq!(screens.takeoff_key, "J");
        assert_eq!(screens.hero_keys, keys);
        assert!(screens.pad_hints.is_empty());
    }

    #[test]
    fn hints_switched_off_and_on_in_one_pause_start_over() {
        use bfe_battle_ui::battle2::{tips::slot::TAKE_OFF, Hints, Tips};
        let mut settings = bfe_interface::Settings::new();
        let mut screens = Screens::new(Default::default());
        let mut tips = Tips::default();
        let mut hints = Hints::default();
        hints.want(TAKE_OFF);
        let shows = |tips: &mut Tips| {
            tips.advance(true, hints, 30);
            tips.strip().is_some()
        };
        assert!(shows(&mut tips));
        // Shown once, the hint rests while its situation lasts.
        tips.advance(true, hints, 60 * 60);
        assert!(!shows(&mut tips));
        // Another setting leaves it resting.
        settings.set("showStats", false);
        refresh_screens(&mut screens, &mut tips, &settings);
        assert!(!shows(&mut tips));
        // No battle frame draws between the two changes.
        for on in [false, true] {
            settings.set("gameplayTips", on);
            refresh_screens(&mut screens, &mut tips, &settings);
        }
        assert!(shows(&mut tips));
    }

    #[test]
    fn a_saved_rebind_refreshes_the_battle_prompt_without_changing_the_other_game() {
        use bfe_interface::{hotkeys::ControlContext, SettingValue, Settings};
        let mut settings = Settings::new();
        settings.set(
            "flightBindings",
            SettingValue::Bindings(std::collections::BTreeMap::from([(
                "takeoff".into(),
                vec!["KeyP".into()],
            )])),
        );
        let mut presentation = Presentation::<()>::BattlefrontII(Box::new(Screens::new(
            bfe_render::hud_model2::catalog::Catalog::default(),
        )));
        for (code, expected) in [(Some("KeyJ"), "J"), (Some("KeyK"), "K"), (None, "")] {
            ControlContext::Starfighter.rebind(&mut settings, "takeoff", code);
            presentation.apply_bindings(&settings);
            let Presentation::BattlefrontII(screens) = &presentation else {
                unreachable!()
            };
            assert_eq!(screens.takeoff_key, expected);
            assert_eq!(
                crate::app::control_strings::takeoff_caption(GameFamily::Swbf1, &settings, |_| {
                    None
                }),
                "P"
            );
        }
    }

    #[test]
    fn released_admission_needs_no_second_game_directory() {
        let result = Presentation::admit(
            GameFamily::Swbf1,
            || Ok(49),
            Path::new("absent-installation"),
            "xx",
            &bfe_interface::Settings::new(),
        )
        .unwrap();
        assert!(matches!(result, Presentation::Released(49)));
    }
}

/// The 2005 game's entry cursor changes every ten frames of its sixty a second.
const CURSOR_MS: f64 = 1000. / 6.;

/// Joins newly received chat lines to the message list at the battle tick they arrived
/// (`tick` now, `now_ms` the battle's own clock) and gives the entry line to show.
fn join_chat(chat: &mut bfe_battle_ui::ChatController, tick: u32, now_ms: f64) -> Option<ChatEntry<'_>> {
    for message in &mut chat.log.messages {
        if message.tick.is_none_or(|joined| joined > tick) {
            let age = ((now_ms - message.time).max(0.) * 0.06) as u32;
            message.tick = Some(tick.saturating_sub(age));
        }
    }
    chat.active_channel.map(|channel| ChatEntry {
        team: channel == bfe_battle_ui::ChatChannel::Team,
        draft: &chat.draft,
        cursor: (now_ms / CURSOR_MS) as u32 % 2 == 1,
    })
}

/// HUD art and font roles acquired at admission. The renderer owns all texture handles.
pub struct Surface<'a> {
    pub hud: bfe_battle_ui::HudBatchSurface<'a>,
    pub solid: u32,
    assets: &'a std::collections::HashMap<u32, bfe_render::interface::Asset>,
    /// The Enhanced reticle's sharp pictures, where the battle has them.
    sharp: Option<&'a mut SharpArt>,
}
impl bfe_battle_ui::BattleUiSurface for Surface<'_> {
    fn height(&self) -> f64 {
        self.hud.height
    }
    fn aspect(&self) -> f64 {
        self.hud.aspect
    }
    fn solid_texture(&self) -> u32 {
        self.solid
    }
    fn texture(&self, name: &str) -> u32 {
        self.hud.texture(name)
    }
    fn sharp(&mut self, name: &str, pixels: [u32; 2]) -> u32 {
        self.sharp.as_deref_mut().map_or(0, |art| art.wanted(name, pixels))
    }
    fn font_height(&self, i: usize) -> f64 {
        self.hud.font_height(i)
    }
    fn font_width(&self, i: usize, s: &[u16], scale: f64, spacing: f64) -> f64 {
        self.hud.font_width(i, s, scale, spacing)
    }
    fn asset(&self, i: u32) -> bfe_render::interface::Asset {
        self.assets.get(&i).copied().unwrap_or_default()
    }
    fn batch_mut(&mut self) -> &mut bfe_render::interface::Batch {
        self.hud.batch
    }
    fn font(&self, i: usize) -> &bfe_render::interface::Font {
        self.hud.font(i)
    }
    fn batch_and_font(
        &mut self,
        i: usize,
    ) -> (
        &mut bfe_render::interface::Batch,
        &bfe_render::interface::Font,
    ) {
        self.hud.batch_and_font(i)
    }
}

#[cfg(test)]
mod device_tests {
    use crate::app::battle::shortcuts::{Overlays, Route};
    use crate::input::{BattleInput, InputTrigger};
    use bfe_family::GameFamily;
    use bfe_interface::hotkeys::ControlContext;
    use winit::keyboard::KeyCode;

    /// The window's key path for a seated soldier, event by event (`handle_overlay_binding`: the receiver's context,
    /// the overlays' route, the gameplay key; then `take_step_command`: the receiver's context
    /// again and the sample): a press made in a seat is a press of that seat's controls. A ground hull's seat shows the
    /// view no body and no vehicle of its own, so the view cannot be where the context comes from (it answered
    /// "soldier", and the step's change back to the seat's context threw away the press: no leave, no seat change,
    /// no take-off in a window while the scripted player, which feeds commands, passed).
    #[test]
    fn a_press_made_in_a_seat_reaches_its_command_through_the_windows_key_path() {
        use crate::generated_input::{ClientAction as Action, ClientFlightAction as FlightAction};
        use bfe_presentation::network_layout::net_kind;
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        receiver.own.mount_kind = net_kind::VEHICLE;
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &bfe_interface::Settings::new());
        let mut tick = 0;
        // One press and release of `code` as the window delivers it; what the step sampled at the press.
        let mut tap = |input: &mut BattleInput, receiver: &crate::online::receiver::Receiver, code: KeyCode| {
            let trigger = InputTrigger::Key(code);
            let mut sampled = None;
            for down in [true, false] {
                input.set_context(super::super::swbf2_context(receiver, &[]));
                assert_eq!(Overlays::default().route(input, trigger, down, false, false), Route::Physical);
                input.key(code, down);
                input.set_context(super::super::swbf2_context(receiver, &[]));
                tick += 1;
                let ((command, _, flight, _), _) = input.sample_battle(tick, 1, true, 1.5, 1., false);
                if down {
                    sampled = Some((command.actions, flight.actions));
                }
            }
            sampled.unwrap()
        };
        let bit = |action: Action| 1u32 << action as u8;
        // A ground hull's pilot seat.
        receiver.own.mount = Some((4, 2, 0));
        assert_eq!(super::super::swbf2_context(&receiver, &[]), ControlContext::Vehicle);
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyE).0 & bit(Action::Use), bit(Action::Use), "leave");
        assert_eq!(tap(&mut input, &receiver, KeyCode::Digit1).0 & bit(Action::NextPrimary), bit(Action::NextPrimary), "next seat");
        assert_eq!(tap(&mut input, &receiver, KeyCode::Digit2).0 & bit(Action::PreviousPrimary), bit(Action::PreviousPrimary), "previous seat");
        // A gunner's seat.
        receiver.own.mount = Some((4, 2, 1));
        assert_eq!(super::super::swbf2_context(&receiver, &[]), ControlContext::Turret);
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyE).0 & bit(Action::Use), bit(Action::Use), "leave the gunner's seat");
        // A flyer's pilot seat takes off on the jump key.
        receiver.own.mount = Some((4, 2, 0));
        receiver.own.flight = Some(1);
        assert_eq!(super::super::swbf2_context(&receiver, &[]), ControlContext::Starfighter);
        let (_, flight) = tap(&mut input, &receiver, KeyCode::Space);
        assert_eq!(flight & (1 << FlightAction::Takeoff as u8), 1 << FlightAction::Takeoff as u8, "take off");
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyE).0 & bit(Action::Use), bit(Action::Use), "leave the flyer");
        // On foot, where a parked ship is boarded: the default key, then the one the player chose for it.
        receiver.own.mount = None;
        receiver.own.flight = None;
        receiver.own.mount_kind = Default::default();
        assert_eq!(super::super::swbf2_context(&receiver, &[]), ControlContext::Infantry);
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyE).0 & bit(Action::Use), bit(Action::Use), "board");
        let mut settings = bfe_interface::Settings::new();
        ControlContext::Infantry.rebind(&mut settings, "presses.use", Some("KeyB"));
        input.set_profile(GameFamily::Swbf2, &settings);
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyB).0 & bit(Action::Use), bit(Action::Use), "board on a key of the player's own");
        assert_eq!(tap(&mut input, &receiver, KeyCode::KeyE).0 & bit(Action::Use), 0, "the old key is free");
    }

    #[test]
    fn rebound_roster_releases_after_a_context_change() {
        let mut settings = bfe_interface::Settings::new();
        ControlContext::Infantry.rebind(&mut settings, "ui.roster", Some("Space"));
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &settings);
        let key = InputTrigger::Key(KeyCode::Space);
        let play = Overlays::default();
        assert_eq!(play.route(&mut input, key, true, false, false), Route::MenuKey("Tab"));
        // The board is up by now; the release still ends the hold.
        let board = Overlays { scoreboard: true, ..play };
        assert_eq!(board.route(&mut input, key, false, false, false), Route::ReleaseRoster);
    }
}

impl Live {
    pub(super) fn restart_hints(&mut self) {
        self.tips = Default::default();
        self.tips_tick = None;
    }

    /// A decided battle's statistics are due (the end display has run), or the battle goes on.
    pub(super) fn stats_due(&self) -> bool {
        self.screens.end.is_none_or(|end| end.stats_due())
    }

    /// The end display as last observed: the result shows (or fades), or the statistics are up.
    pub(super) fn end_shown(&self) -> Option<bfe_battle_ui::battle2::EndShow> {
        self.screens.end
    }

    /// The last frame drawn here listed the chat in the game's own message list.
    pub(super) fn messages_drawn(&self) -> bool {
        self.screens.messages_drawn
    }

    /// How black the end display's fade made the last frame drawn here.
    pub(super) fn end_darkness(&self) -> f32 {
        self.screens.end_darkness
    }

    /// Step the end display's clock, which starts with the earliest tick that shows the result,
    /// and tell the flag carrier's instruction whether he still has the flag.
    /// Every frame, whether or not the battle's screens are the ones drawn.
    pub(super) fn observe_end(
        &mut self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
        fraction: f32,
    ) {
        let Some(state) = receiver.mission_view.as_deref() else {
            return;
        };
        self.screens.observe_flag_goal(view::flag_goal(state, receiver, hud, shown_mode(&self.screens, self.mode)).is_some());
        self.decided = state.score.outcome.map(|_| self.decided.unwrap_or(state.tick));
        self.screens.end = self.decided.and_then(|at| view::end_show(state, receiver, hud, at, fraction));
    }

    pub(super) fn overlay(
        &self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
    ) -> bool {
        receiver
            .mission_view
            .as_deref()
            .is_some_and(|s| view::phase(s, receiver, hud, self.stats_due()) != Phase::Playing)
    }

    /// Remember bot names across hero changes and forget them on player takeover.
    fn remember_names(&mut self, receiver: &crate::online::receiver::Receiver) {
        for (slot, row) in receiver.roster.rows() {
            self.names.remember(slot, row.human, &row.name());
        }
    }

    /// Give the boards what the mission says of its battle: each player's name as the game
    /// shows it and his points, each team's name and headline figure, and the end.
    pub(super) fn fill_board(
        &mut self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
        projection: bfe_battle_ui::spawn::view::MapProjection,
        port: &mut bfe_battle_ui::scoreboard::WorldScoreboardPort,
    ) {
        use bfe_battle_ui::scoreboard::MatchStateFlags;
        let Some(state) = receiver.mission_view.as_deref() else {
            return;
        };
        self.prepare_team_labels(state);
        self.remember_names(receiver);
        let decided = self.decided.is_some();
        let due = decided && self.stats_due();
        port.state = MatchStateFlags {
            over: decided,
            game_over: decided,
            finished: due,
        };
        if receiver.own.team != 0 {
            port.human_team = i32::from(receiver.own.team);
        }
        let catalog = &self.screens.catalog;
        view::observed(
            state,
            receiver,
            hud,
            false,
            projection,
            self.mode,
            &self.map_name,
            &self.map_image,
            self.screens.map_expanded(),
            self.team_labels.as_ref().unwrap(),
            &self.names,
            Default::default(),
            None,
            None,
            &[],
            &[],
            Default::default(),
            due,
            false,
            &[],
            None,
            0.,
            |_, _| false,
            |v| {
                for (header, team) in port.teams.iter_mut().zip(&v.teams) {
                    let Some(header) = header else { continue };
                    header.name = match team.name {
                        bfe_battle_ui::battle2::Caption::Key(key) => {
                            catalog.localized(key).unwrap_or(key).to_owned()
                        }
                        bfe_battle_ui::battle2::Caption::Literal(text) => text.to_owned(),
                    };
                    header.reinforcements = team.headline();
                    header.logo = Some(team.icon.to_owned());
                }
                view::apply_scores(port, v.scores);
            },
        );
        // Flags captured, hero points and medals, by roster place.
        for character in &mut port.characters {
            character.tally = state.tallies.iter().find(|(slot, _)| *slot == character.slot).map_or_else(
                Default::default,
                |(_, t)| bfe_battle_ui::scoreboard::BoardTally { flags: i32::from(t.flags), hero_points: t.hero_points, medals: t.medals },
            );
        }
        for name in port.teams.iter().flatten().filter_map(|team| team.logo.as_deref()) {
            self.board.admit_emblem(name, &self.screens.catalog);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_live(
        &mut self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
        held_by_creature: bool,
        flag_anchors: &[[f32; 3]],
        tags: &[bfe_battle_ui::battle2::NameTag<'_>],
        camera: &crate::scene::View,
        projection: bfe_battle_ui::spawn::view::MapProjection,
        batch: &mut bfe_render::interface::Batch,
        size: [i32; 2],
        fraction: f32,
        chat: &mut bfe_battle_ui::ChatController,
        now_ms: f64,
        eyes: Option<&mut crate::graphics::eye_hud::Frame>,
        covered: impl FnOnce([f64; 3], f64) -> bool,
    ) -> bool {
        let Some(state) = receiver.mission_view.as_deref() else {
            return false;
        };
        self.prepare_team_labels(state);
        self.remember_names(receiver);
        let cockpit = receiver.space.as_ref().and_then(|history|
            self.flight.sample(history, receiver.clock.shown, Some(camera), &self.screens.catalog));
        let stats_due = self.stats_due();
        let slot_icons = view::slot_icons(state, &self.screens.catalog, &self.art);
        let seat = hud.ground_seat(receiver).map(|g| (g.hull, g.seat));
        let seated = self.seated.observe(seat, state.tick);
        self.screens.set_chat_entry(join_chat(chat, state.tick, now_ms));
        batch.begin();
        view::observed(
            state,
            receiver,
            hud,
            held_by_creature,
            projection,
            shown_mode(&self.screens, self.mode),
            &self.map_name,
            &self.map_image,
            self.screens.map_expanded(),
            self.team_labels.as_ref().unwrap(),
            &self.names,
            slot_icons,
            cockpit.as_ref(),
            Some(camera),
            flag_anchors,
            tags,
            seated,
            stats_due,
            self.own_kills_only,
            &chat.log.messages,
            eyes.map(|frame| (frame, fraction)),
            fraction,
            covered,
            |v| {
                let fraction = cockpit.as_ref().filter(|_| v.vehicle.is_some()).map_or(fraction, |c| c.fraction);
                // The control hints step once per battle tick, by what this tick's view asks of them.
                let hints = bfe_battle_ui::battle2::tips::wanted(v, self.landable);
                // None of them passes unseen behind a new flag carrier's instruction.
                let steps = self.screens.hint_steps(v, self.tips_tick.map_or(1, |last| state.tick.saturating_sub(last).min(30)));
                self.tips.advance(self.screens.tooltips, hints, steps);
                if steps > 0 {
                    self.landable = v.vehicle.is_some_and(|seat| seat.landing.is_some());
                }
                self.tips_tick = Some(state.tick);
                let tooltip = self.tips.strip();
                let space = (v.phase == Phase::Playing && v.target.is_none() && hud.aimed_space.is_some())
                    .then(|| view::space_target(hud, receiver, &state.systems, &self.names, &self.screens.catalog))
                    .flatten();
                let held = v.target.or(space);
                // A target the reticle has just left keeps its panel while that fades.
                let target = self.target_memory.observe(held.as_ref(), state.tick, fraction).or(held);
                let aim = self.demo.apply(v.aim, state.tick);
                let shown = bfe_battle_ui::battle2::BattleView { target, tooltip, aim, ..*v };
                self.art
                    .draw(&mut self.screens, batch, &shown, size.map(f64::from), fraction, Some(&mut self.sharp))
            },
        );
        true
    }
}
