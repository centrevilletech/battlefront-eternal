//! Battlefront II presentation entry for either an observed world or a recorded battle.
mod art;
mod flight;
mod ground;
mod launcher;
mod linger;
pub(in crate::app) use launcher::HeroRow;
mod live;
mod view;
pub use art::ScreenArt;
pub(super) use live::Live;

use super::shortcuts::{Overlays, Route};
use crate::input::{BattleInput, InputTrigger};
use bfe_battle_ui::battle2::{
    open_for_map, Action, BattleView, ChatEntry, Hit, Phase, Response, Screens,
};
use bfe_family::GameFamily;
use std::path::Path;
use winit::keyboard::KeyCode;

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
        theme: &str,
        settings: &bfe_interface::Settings,
    ) -> Result<Self, String> {
        let mut presentation = open_for_map(
            family,
            || released().map(Self::Released),
            || {
                Screens::open(root, locale, theme)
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

pub(super) fn apply_screen_bindings(screens: &mut Screens, settings: &bfe_interface::Settings) {
    screens.takeoff_key = crate::app::control_strings::takeoff_caption(GameFamily::Swbf2, settings, |key| {
        screens.catalog.localized(key)
    });
    screens.hero_keys = hero_key_captions(settings, |key| screens.catalog.localized(key));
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
            .map_or_else(String::new, |code| bfe_interface::hotkeys::swbf2_key_caption(code, &localized))
    })
}

/// A handled event returns a local UI response. The spawn launcher, shared with
/// the 2004 game, takes its own keys and buttons while the player chooses.
/// The input's control context is the receiver's (`swbf2_context`, set by the caller before the event and
/// again before each step), never read from the view here: a ground hull's seat shows the view no body and
/// no vehicle of its own, and a second source that answered "soldier" for a seated player threw away every
/// press the next step's context change found pending (leave, seat change, take-off).
pub fn device_event(
    screens: &mut Screens,
    input: &mut BattleInput,
    v: &BattleView<'_>,
    trigger: InputTrigger,
    down: bool,
    repeat: bool,
    pointer: [f64; 2],
) -> Option<Response> {
    if trigger == InputTrigger::Key(KeyCode::Escape) && matches!(v.phase, Phase::Ended(_)) {
        return None;
    }
    let overlays = Overlays {
        scoreboard: screens.menu.board || matches!(v.phase, Phase::Ended(_)),
        ..Default::default()
    };
    let route = overlays.route(input, trigger, down, repeat, false);
    let action = match route {
        Route::MenuKey("Tab") => Action::Roster(true),
        Route::ReleaseRoster => Action::Roster(false),
        Route::Physical if down && overlays.scoreboard => match trigger {
            InputTrigger::Key(KeyCode::ArrowUp) | InputTrigger::WheelUp => Action::Previous,
            InputTrigger::Key(KeyCode::ArrowDown) | InputTrigger::WheelDown => Action::Next,
            InputTrigger::Key(KeyCode::Enter | KeyCode::Space) if !repeat => Action::Confirm,
            InputTrigger::Key(KeyCode::Escape | KeyCode::Backspace) | InputTrigger::Mouse(2) => {
                Action::Back
            }
            InputTrigger::Mouse(0) => {
                let hit = screens.hit(pointer);
                if hit == Hit::None {
                    return Some(Response::None);
                }
                Action::Hit(hit)
            }
            _ => return None,
        },
        _ => return None,
    };
    Some(screens.input(v, action))
}

#[cfg(test)]
mod tests {
    use super::*;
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
            "eternal",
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
            "bf2",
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
    use super::*;
    use bfe_interface::hotkeys::ControlContext;
    use bfe_battle_ui::battle2::{BattleView, Caption, Mode, Phase, Team};
    use bfe_render::hud_model2::catalog::Catalog;

    /// The window's key path for a seated soldier, event by event (`handle_overlay_binding`: the receiver's context,
    /// the screens' first look at the event, the gameplay key; then `take_step_command`: the receiver's context
    /// again and the sample): a press made in a seat is a press of that seat's controls. A ground hull's seat shows the
    /// view no body and no vehicle of its own, so the view cannot be where the context comes from (it answered
    /// "soldier", and the step's change back to the seat's context threw away the press: no leave, no seat change,
    /// no take-off in a window while the scripted player, which feeds commands, passed).
    #[test]
    fn a_press_made_in_a_seat_reaches_its_command_through_the_windows_key_path() {
        use crate::generated_input::{ClientAction as Action, ClientFlightAction as FlightAction};
        use bfe_presentation::network_layout::net_kind;
        let team = Team { id: 4, name: Caption::Literal("Asters"), icon: "", score: 0, target: None, reinforcements: None, show_score: false };
        let v = BattleView {
            tick: 1, phase: Phase::Playing, mode: Mode::Other, player: 8, team: 4, map_name: Caption::Literal("Vale"),
            map_image: "", teams: [team, Team { id: 6, ..team }], body: None, vehicle: None,
            aim: bfe_battle_ui::battle2::Aim::default(), target: None, contacts: &[], systems: &[], events: &[],
            objectives: &[], timers: &[], scores: &[], leaving: false, flags: &[], markers: &[], hero_offer: None, names: &[], enter_prompt: None, capture: None, tooltip: None,
        };
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        receiver.own.mount_kind = net_kind::VEHICLE;
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &bfe_interface::Settings::new());
        let mut screens = Screens::new(Catalog::default(), "bf1");
        let mut tick = 0;
        // One press and release of `code` as the window delivers it; what the step sampled at the press.
        let mut tap = |input: &mut BattleInput, receiver: &crate::online::receiver::Receiver, code: KeyCode| {
            let trigger = InputTrigger::Key(code);
            let mut sampled = None;
            for down in [true, false] {
                input.set_context(super::super::swbf2_context(receiver, &[]));
                assert!(device_event(&mut screens, input, &v, trigger, down, false, [0.; 2]).is_none());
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
    }

    #[test]
    fn rebound_roster_releases_after_a_context_change_and_the_spawn_phase_leaves_keys_to_the_launcher() {
        let mut settings = bfe_interface::Settings::new();
        ControlContext::Infantry.rebind(&mut settings, "ui.roster", Some("Space"));
        let mut input = BattleInput::default();
        input.set_profile(GameFamily::Swbf2, &settings);
        let mut screens = Screens::new(Catalog::default(), "bf1");
        let team = Team {
            id: 4,
            name: Caption::Literal("Asters"),
            icon: "",
            score: 0,
            target: None,
            reinforcements: None,
            show_score: false,
        };
        let mut v = BattleView {
            tick: 1,
            phase: Phase::Playing,
            mode: Mode::Other,
            player: 8,
            team: 4,
            map_name: Caption::Literal("Vale"),
            map_image: "",
            teams: [team, Team { id: 6, ..team }],
            body: None,
            vehicle: None,
            aim: bfe_battle_ui::battle2::Aim::default(),
            target: None,
            contacts: &[],
            systems: &[],
            events: &[],
            objectives: &[],
            timers: &[],
            scores: &[],
            leaving: false,
            flags: &[],
            markers: &[],
            hero_offer: None,
            names: &[],
            enter_prompt: None,
            capture: None,
            tooltip: None,
        };
        let key = InputTrigger::Key(KeyCode::Space);
        assert!(device_event(
            &mut screens,
            &mut input,
            &v,
            InputTrigger::Key(KeyCode::Tab),
            true,
            false,
            [0.; 2]
        )
        .is_none());
        assert_eq!(
            device_event(&mut screens, &mut input, &v, key, true, false, [0.; 2]),
            Some(Response::None)
        );
        assert!(screens.menu.board);
        assert_eq!(
            device_event(&mut screens, &mut input, &v, key, false, false, [0.; 2]),
            Some(Response::None)
        );
        assert!(!screens.menu.board);
        v.phase = Phase::Spawn;
        for code in [KeyCode::ArrowUp, KeyCode::ArrowLeft, KeyCode::Enter, KeyCode::Escape] {
            let trigger = InputTrigger::Key(code);
            assert!(device_event(&mut screens, &mut input, &v, trigger, true, false, [0.; 2]).is_none());
        }
        v.phase = Phase::Ended(bfe_battle_ui::battle2::Outcome::Draw);
        let escape = InputTrigger::Key(KeyCode::Escape);
        assert!(device_event(&mut screens, &mut input, &v, escape, true, false, [0.; 2]).is_none());
    }
}

impl Live {
    /// A decided battle's statistics are due (the end display has run), or the battle goes on.
    fn stats_due(
        &self,
        state: &crate::local::mission_view::Observation,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
    ) -> bool {
        self.decided
            .and_then(|at| view::end_show(state, receiver, hud, at, 0.))
            .is_none_or(|end| end.stats_due())
    }

    /// The end display as last drawn: the result shows (or fades), or the statistics are up.
    pub(super) fn end_shown(&self) -> Option<bfe_battle_ui::battle2::EndShow> {
        self.screens.end
    }

    /// The last frame drawn here listed the chat in the game's own message list.
    pub(super) fn messages_drawn(&self) -> bool {
        self.screens.messages_drawn
    }

    /// The last frame drawn here showed a board (the Tab scoreboard or the statistics).
    pub(super) fn board_drawn(&self) -> bool {
        self.screens.board_drawn
    }

    /// How black the end display's fade made the last frame drawn here.
    pub(super) fn end_darkness(&self) -> f32 {
        self.screens.end_darkness
    }

    pub(super) fn overlay(
        &self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
    ) -> bool {
        self.screens.menu.board
            || receiver
                .mission_view
                .as_deref()
                .is_some_and(|s| view::phase(s, receiver, hud, self.stats_due(s, receiver, hud)) != Phase::Playing)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_live(
        &mut self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
        flag_anchors: &[[f32; 3]],
        camera: &crate::scene::View,
        projection: bfe_battle_ui::spawn::view::MapProjection,
        batch: &mut bfe_render::interface::Batch,
        size: [i32; 2],
        fraction: f32,
        chat: &mut bfe_battle_ui::ChatController,
        now_ms: f64,
    ) -> bool {
        let Some(state) = receiver.mission_view.as_deref() else {
            return false;
        };
        self.prepare_team_labels(state);
        let cockpit = receiver.space.as_ref().and_then(|history|
            self.flight.sample(history, receiver.clock.shown, Some(camera), &self.screens.catalog));
        // The end display's clock starts with the earliest tick that shows the result.
        self.decided = state.score.outcome.map(|_| self.decided.unwrap_or(state.tick));
        self.screens.end = self.decided.and_then(|at| view::end_show(state, receiver, hud, at, fraction));
        let stats_due = self.screens.end.is_none_or(|end| end.stats_due());
        let slot_icons = view::slot_icons(state, &self.screens.catalog, &self.art);
        let seat = hud.ground_seat(receiver).map(|g| (g.hull, g.seat));
        let seated = self.seated.observe(seat, state.tick);
        self.screens.set_chat_entry(join_chat(chat, state.tick, now_ms));
        batch.begin();
        view::observed(
            state,
            receiver,
            hud,
            projection,
            self.mode,
            &self.map_name,
            &self.map_image,
            self.team_labels.as_ref().unwrap(),
            &self.names,
            slot_icons,
            cockpit.as_ref(),
            Some(camera),
            flag_anchors,
            seated,
            stats_due,
            &chat.log.messages,
            |v| {
                let fraction = cockpit.as_ref().filter(|_| v.vehicle.is_some()).map_or(fraction, |c| c.fraction);
                // The control hints step once per battle tick, by what this tick's view asks of them.
                let hints = bfe_battle_ui::battle2::tips::wanted(v, self.landable);
                let steps = self.tips_tick.map_or(1, |last| state.tick.saturating_sub(last).min(30));
                for _ in 0..steps {
                    self.tips.step(hints, 1. / 60.);
                }
                if steps > 0 {
                    self.landable = v.vehicle.is_some_and(|seat| seat.landing.is_some());
                }
                self.tips_tick = Some(state.tick);
                let tooltip = self.tips.strip();
                // A target the reticle has just left keeps its panel while that fades.
                let fading = self.target_memory.observe(v.target.as_ref(), state.tick, fraction);
                let shown = bfe_battle_ui::battle2::BattleView { target: fading.or(v.target), tooltip, ..*v };
                self.art
                    .draw(&mut self.screens, batch, &shown, size.map(f64::from), fraction)
            },
        );
        true
    }

    pub(super) fn event(
        &mut self,
        receiver: &crate::online::receiver::Receiver,
        hud: &crate::online::hud::Hud,
        projection: bfe_battle_ui::spawn::view::MapProjection,
        input: &mut BattleInput,
        trigger: InputTrigger,
        down: bool,
        repeat: bool,
        cursor: [f64; 2],
        done: &mut bool,
    ) -> bool {
        let Some(state) = receiver.mission_view.as_deref() else {
            return false;
        };
        self.prepare_team_labels(state);
        let cockpit = receiver.space.as_ref().and_then(|history|
            self.flight.sample(history, receiver.clock.shown, None, &self.screens.catalog));
        let slot_icons = view::slot_icons(state, &self.screens.catalog, &self.art);
        let handled = view::observed(
            state,
            receiver,
            hud,
            projection,
            self.mode,
            &self.map_name,
            &self.map_image,
            self.team_labels.as_ref().unwrap(),
            &self.names,
            slot_icons,
            cockpit.as_ref(),
            None,
            &[],
            self.seated.last(),
            self.stats_due(state, receiver, hud),
            &[],
            |v| {
                let Some(response) =
                    device_event(&mut self.screens, input, v, trigger, down, repeat, cursor)
                else {
                    return false;
                };
                match response {
                    Response::Done => *done = true,
                    Response::None => {}
                }
                true
            },
        );
        handled
    }
}
