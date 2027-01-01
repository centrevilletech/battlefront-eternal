//! Option menu and its four sub-pages (`GAME`, `VIDEO`, `AUDIO`, `CONTROL OPTIONS`).
//!
//! Ports `TOP_LAYOUT`, `TOP_COUNT`, `optionsMenu`, `gamePage`, `videoPage`,
//! `audioPage`, `controlsPage`, `controlsWindow`, `CONTROLS_TABS`, and `bindingsLook`
//!, plus [`OptionsController`] for full keyboard/mouse
//! navigation, live setting updates, key-capture popup rebinding, and per-frame
//! screen state synchronization.

mod audio_language;
mod battle_controls;
mod controller;
mod renderer;
mod utility;
pub use renderer::RESTART_RENDERER;
pub use controller::{PadButton, PadEvent, PadOptions, PadPage, PadRow, BUTTONS_PAGE as PAD_BUTTONS_PAGE, SETTINGS_PAGE as PAD_SETTINGS_PAGE};
pub use battle_controls::CapturePointer;
use bfe_family::GameFamily;
use crate::fonts::{FONT_LARGE, FONT_MEDIUM, FONT_TINY};
use crate::hotkeys::{
    default_flight_bindings, flat_bindings, flight_bindings, hotkey_rows, player_bindings, rebind,
    TABS,
};
use crate::input::{MenuInput, MenuInputEvent};
use crate::options::{
    format_option_value, option_entry, option_note, options_for, reset_page, say, step_option,
    OptionKind, AUTOMATIC_MODE, PAGES,
};
use crate::popup::{confirm_popup, key_popup, ok_popup, KeyCaptureOutcome};
use crate::screen::MenuScreen;
use crate::settings::{SettingValue, Settings, FIELD_OF_VIEW_KEYS};
use crate::stack::ScreenStack;
use crate::widgets::{
    ButtonWidget, ListColumn, ListEntry, ListLook, ListWidget, OptionsItem, OptionsLayoutKind,
    OptionsWidget, PanelWidget, RowItem, RowsLayout, RowsWidget, TabItem, TabsWidget, TextLook,
    TextWidget, Widget, WidgetAction,
};
use std::collections::HashMap;

/// Original `ifs_opt_top` layout (`TOP_LAYOUT`):
/// 8 rows in its list, turned 40 degrees around Y, `gamefont_large`, `width: 360`.
///
/// Used both in the front-end shell and over a paused battle (`in_battle: true`).
pub const TOP_LAYOUT: RowsLayout = RowsLayout {
    // Normalized safe-area anchor (`at: [0.6, 0.55]`).
    at: [0.6, 0.55],
    x: 0.0,
    // Downward offset in interface pixels (`y: 20`).
    y: 20.0,
    // Row pill width (`width: 360`).
    width: 360.0,
    rot_x: 0.0,
    // 3D Y-axis tilt matching `ifs_opt_top` (`rotY: 40`).
    rot_y: 40.0,
    rot_z: 0.0,
    xyz_order: false,
    font: FONT_LARGE,
    y_spacing: 5.0,
    // Fixed 8-slot centering count (`listCount: TOP_COUNT`).
    list_count: Some(TOP_COUNT),
};

/// The video page's row that puts the four field of view settings back to their defaults.
pub const FIELD_OF_VIEW_RESET: &str = "fieldOfViewReset";

/// Row count used for `rowsShift` on `ifs_opt_top` (`TOP_COUNT = 8`).
///
/// The 2004 game's `ifs_opt_top` reserved 8 slots (including 2 console-only rows
/// hidden on PC) when centering the vertical row stack.
pub const TOP_COUNT: usize = 8;

/// `bfe-shell` `rowScreen` layout (`at: [0.5, 0.5], y: 20, width: 350, rotY: 35, font: "gamefont_medium"`).
///
/// Alternative top-level menu layout matching the standalone shell's row screen proportions.
pub const SHELL_OPTIONS_LAYOUT: RowsLayout = RowsLayout {
    // Centered safe-area anchor (`[0.5, 0.5]`).
    at: [0.5, 0.5],
    x: 0.0,
    // Vertical offset (`y = 20.0`).
    y: 20.0,
    // Pill width (`350.0` interface units).
    width: 350.0,
    rot_x: 0.0,
    // 35-degree Y-axis tilt.
    rot_y: 35.0,
    rot_z: 0.0,
    xyz_order: false,
    // Medium menu font (`gamefont_medium`).
    font: FONT_MEDIUM,
    y_spacing: 5.0,
    // Uses actual visible row count when centering.
    list_count: None,
};

/// Safe-area width in interface coordinates (`SAFE_W = 0.9 * 1024 = 921.6`).
///
/// Forms the horizontal reference width for the `CONTROL OPTIONS` tab bar, outer
/// window frame, and scrollable bindings list.
pub const SAFE_W: f64 = 0.9 * 1024.0;

/// Tab bar geometry for `CONTROL OPTIONS` (`CONTROLS_TABS`):
/// `{ at: [0, 0], x: 16, y: 79, width: 0.30, spacing: 1/3, font: "gamefont_tiny" }`.
///
/// Each tuple stores `(tab_id, x_offset, tab_width, flipped)` in 1024x768 safe-area units.
pub const CONTROLS_TABS: [(&str, f64, f64, bool); 3] = [
    // Left tab: `INFANTRY` at `x = 16.0`, width `30%` of `SAFE_W`.
    ("infantry", 16.0, 0.30 * SAFE_W, false),
    // Middle tab: `VEHICLE` offset by `1/3` of `SAFE_W`.
    ("vehicle", 16.0 + (1.0 / 3.0) * SAFE_W, 0.30 * SAFE_W, false),
    // Right tab: `STARFIGHTER` offset by `2/3` of `SAFE_W`.
    (
        "starfighter",
        16.0 + (2.0 / 3.0) * SAFE_W,
        0.30 * SAFE_W,
        false,
    ),
];

/// Configuration passed to [`options_menu`] and [`OptionsController`].
///
/// Captures the localization dictionary, whether the menu is opened over an active
/// battle (`in_battle`), optional camera viewpoint state, and which front-end or
/// desktop-only rows (`online`, `integrations`, `credits`, `audioPanel`) are enabled.
#[derive(Clone, Debug)]
pub struct OptionsContext {
    /// Localized string table (`common.json` keys mapped to translated labels).
    pub strings: HashMap<String, String>,
    /// Controls labels from the player's prepared Battlefront II text.
    pub swbf2_control_strings: HashMap<String, String>,
    /// True when the options menu is opened over a paused battle rather than the front end.
    pub in_battle: bool,
    /// The interactive client can relaunch itself with the saved renderer.
    pub can_restart_renderer: bool,
    /// The game being played when the options menu is opened from a battle.
    pub battle_family: Option<GameFamily>,
    /// Optional battle camera viewpoint (`Some(true)` for 1st person, `Some(false)` for 3rd person).
    pub viewpoint: Option<bool>,
    /// When true, appends the `SPEAKER TEST` / `AUDIO DETAILS` action row on `AUDIO OPTIONS`.
    pub has_audio_panel: bool,
    /// Prepared English, German, French, Italian and Spanish voice packs, or None without Battlefront.
    pub swbf1_voice_languages: Option<[bool; 5]>,
    /// Prepared German and French voice packs, or None without Battlefront II.
    pub swbf2_voice_languages: Option<[bool; 2]>,
    /// When true, shows the `ONLINE OPTIONS` row on the top `OPTIONS` screen.
    pub has_online: bool,
    /// When true, shows the desktop `STEAM & DISCORD` integrations row on the top `OPTIONS` screen.
    pub has_integrations: bool,
    /// When true, shows the desktop `GAME CONTENT` row on the top `OPTIONS` screen.
    pub has_content: bool,
    /// When true, shows the `CREDITS` row on the top `OPTIONS` screen.
    pub has_credits: bool,
    /// Row layout applied to the top-level `OPTIONS` menu screen.
    pub top_layout: RowsLayout,
    /// Virtual surface height in interface units (typically `768.0` at 4:3 or scaled for widescreen).
    pub surface_height: f64,
    /// Physical viewport dimensions for the resolution label and scale notes.
    pub viewport: Option<[u32; 2]>,
    /// Active adapter name for the QUALITY PRESET row's GPU note (empty when unknown).
    pub gpu_renderer: String,
    /// The battle's audio output for AUDIO DETAILS: what it is ("5.1 SURROUND, 6 CHANNELS, 48000 HZ"),
    /// what renders it ("ENHANCED, PAIRWISE PANNING"), and its channels' names in device order.
    pub audio_output: AudioOutputInfo,
}

/// What AUDIO DETAILS shows and tests.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioOutputInfo {
    pub output: String,
    pub rendering: String,
    pub channels: Vec<String>,
}

impl Default for OptionsContext {
    /// Returns default front-end context (`1024x768` surface, `TOP_LAYOUT`, online and credits enabled).
    fn default() -> Self {
        Self {
            // Empty localization dictionary (falls back to built-in English strings).
            strings: HashMap::new(),
            swbf2_control_strings: HashMap::new(),
            // Front-end shell mode by default (`in_battle: false`).
            in_battle: false,
            can_restart_renderer: false,
            battle_family: None,
            // No active battle camera viewpoint toggle in the front-end shell.
            viewpoint: None,
            // Speaker test panel row is omitted unless explicitly enabled.
            has_audio_panel: false,
            swbf1_voice_languages: None,
            swbf2_voice_languages: None,
            // Front-end shell shows `ONLINE OPTIONS` and `CREDITS`.
            has_online: true,
            has_integrations: false,
            has_content: false,
            has_credits: true,
            // Classic 40-degree `ifs_opt_top` row layout on a `1024x768` surface.
            top_layout: TOP_LAYOUT,
            surface_height: 768.0,
            viewport: Some([1024, 768]),
            gpu_renderer: String::new(),
            audio_output: AudioOutputInfo::default(),
        }
    }
}

/// Builds the bottom-left `BACK` button (`backButton(strings)`).
///
/// Placed in the `"back"` slot at the bottom-left corner of every option screen,
/// dispatching [`WidgetAction::Back`] when clicked or triggered via `Escape`.
fn back_button(strings: &HashMap<String, String>) -> ButtonWidget {
    ButtonWidget::new(
        "back",
        "back",
        say(strings, Some("common.back"), "BACK"),
        Some(WidgetAction::Back),
    )
}

/// Builds the bottom-center `RESET TO DEFAULTS` button (`resetButton`).
///
/// Placed in the `"middle"` slot on `VIDEO`, `AUDIO`, and `CONTROL OPTIONS`,
/// dispatching [`WidgetAction::ResetPage`] for the given `page`.
fn reset_button(page: &str, strings: &HashMap<String, String>) -> ButtonWidget {
    ButtonWidget::new(
        "reset",
        "middle",
        say(strings, Some("common.reset"), "RESET TO DEFAULTS"),
        Some(WidgetAction::ResetPage(page.to_string())),
    )
}

/// Builds the top header title banner for `page` (`title(page, strings, y)`).
///
/// Resolves the client title key from [`PAGES`] (`ifs.GameOpt.title`, `ifs.VideoOpt.title`,
/// `ifs.SoundOpt.title`, or `ifs.GameOpt.pc_optionstitle`) and positions it at `y`.
fn page_title(page: &str, strings: &HashMap<String, String>, y: f64) -> TextWidget {
    let entry = PAGES.iter().find(|p| p.id == page).unwrap_or(&PAGES[0]);
    TextWidget::title("title", say(strings, Some(entry.title_key), entry.title), y)
}

/// Builds the top-level `OPTIONS` [`MenuScreen`] (`optionsMenu`).
///
/// Includes the four sub-page rows (`GAME OPTIONS`, `VIDEO OPTIONS`, `AUDIO OPTIONS`,
/// `CONTROL OPTIONS`) followed by `ONLINE OPTIONS`, `STEAM & DISCORD`, and `CREDITS`
/// (each hidden when its corresponding flag in `ctx` is false).
pub fn options_menu(ctx: &OptionsContext) -> MenuScreen {
    let strings = &ctx.strings;
    // Core sub-page navigation rows always shown in both front-end and in-battle menus.
    let mut row_items = vec![
        // Row 1: opens `GAME OPTIONS` (`gamePage`).
        RowItem::enabled(
            "general",
            say(strings, Some("ifs.GameOpt.title"), "GAME OPTIONS"),
            Some(WidgetAction::OpenPage("game".to_string())),
        ),
        RowItem::enabled("text-language", "TEXT LANGUAGE", Some(WidgetAction::Named("text-language".into()))),
        // Row 2: opens `VIDEO OPTIONS` (`videoPage`).
        RowItem::enabled(
            "video",
            say(strings, Some("ifs.VideoOpt.title"), "VIDEO OPTIONS"),
            Some(WidgetAction::OpenPage("video".to_string())),
        ),
        // Row 3: opens `AUDIO OPTIONS` (`audioPage`).
        RowItem::enabled(
            "sound",
            say(strings, Some("ifs.SoundOpt.title"), "AUDIO OPTIONS"),
            Some(WidgetAction::OpenPage("audio".to_string())),
        ),
        // Row 4: opens `CONTROL OPTIONS` (`controlsPage`).
        RowItem::enabled(
            "controls",
            say(
                strings,
                Some("ifs.GameOpt.pc_optionstitle"),
                "CONTROL OPTIONS",
            ),
            Some(WidgetAction::OpenPage("controls".to_string())),
        ),
        // A game pad's settings and button layout (option_pages/controller.rs).
        RowItem::enabled("controller", "CONTROLLER OPTIONS", Some(WidgetAction::OpenPage("controller".to_string()))),
    ];

    // Optional front-end and desktop rows (hidden during an active battle when disabled in `ctx`).
    // Row 5: `ONLINE OPTIONS` (`ifs.onlineopt.title`), hidden during an active battle.
    let mut online_row = RowItem::enabled(
        "online",
        say(strings, Some("ifs.onlineopt.title"), "ONLINE OPTIONS"),
        Some(WidgetAction::OpenPage("online".to_string())),
    );
    online_row.hidden = !ctx.has_online || ctx.in_battle;
    row_items.push(online_row);

    // Row 6: desktop `STEAM & DISCORD` integrations.
    let mut int_row = RowItem::enabled(
        "integrations",
        "STEAM & DISCORD",
        Some(WidgetAction::Named("integrations".to_string())),
    );
    int_row.hidden = !ctx.has_integrations;
    row_items.push(int_row);

    // Row 7: desktop `UPDATES` (the version, the updater's state, CHECK NOW), beside the other
    // desktop row and hidden with it during a battle.
    let mut updates_row = RowItem::enabled("updates", "UPDATES", Some(WidgetAction::Named("updates".to_string())));
    updates_row.hidden = !ctx.has_integrations;
    row_items.push(updates_row);

    // Row 8: desktop `GAME CONTENT` (check, repair, add Enhanced Sound, prepare again).
    let mut content_row = RowItem::enabled(
        "content",
        "GAME CONTENT",
        Some(WidgetAction::Named("content".to_string())),
    );
    content_row.hidden = !ctx.has_content;
    row_items.push(content_row);

    // Row 9: `CREDITS` (`ifs.credits.title`), hidden during an active battle.
    let mut credits_row = RowItem::enabled(
        "credits",
        say(strings, Some("ifs.credits.title"), "CREDITS"),
        Some(WidgetAction::Named("credits".to_string())),
    );
    credits_row.hidden = !ctx.has_credits;
    row_items.push(credits_row);

    let rows = RowsWidget::new(
        "options",
        say(strings, Some("ifs.Main.options"), "OPTIONS"),
        row_items,
        ctx.top_layout,
    );
    MenuScreen::new(
        "options",
        vec![Widget::Rows(rows), Widget::Button(back_button(strings))],
    )
}

/// Builds the [`OptionsItem`] rows for `page` (`"game"`, `"video"`, or `"audio"`),
/// mirroring `gamePage`, `videoPage`, and `audioPage`.
fn build_option_items(page: &str, settings: &Settings, ctx: &OptionsContext) -> Vec<OptionsItem> {
    let mut items = Vec::new();
    // When paused in a battle with a live camera viewpoint callback, prepend the `VIEWPOINT` row.
    if page == "game" {
        if let Some(fp) = ctx.viewpoint {
            let val_text = if fp {
                say(&ctx.strings, Some("ifs.GameOpt.cam_cockpit"), "1ST PERSON")
            } else {
                say(&ctx.strings, Some("ifs.GameOpt.cam_forward"), "3RD PERSON")
            };
            items.push(OptionsItem {
                id: "viewpoint".to_string(),
                label: say(&ctx.strings, Some("ifs.gameopt.camera"), "VIEWPOINT"),
                value_text: val_text,
                kind: OptionKind::Choice,
                ratio: 0.0,
                min: 0.0,
                max: 1.0,
                step: 1.0,
                disabled: false,
                dim: false,
                hidden: false,
                note: String::new(),
                action: Some(WidgetAction::Named("toggle_viewpoint".to_string())),
            });
        }
    }

    // Convert every schema entry belonging to `page` into a formatted `OptionsItem` row.
    for spec in options_for(page).into_iter().filter_map(|spec| ctx.visible_option(spec)) {
        if spec.key == "fullscreen" {
            // Keep the VR sizing control beside its renderer, even before restarting.
            items.extend(renderer::restart_row(settings, ctx));
        }
        if spec.key == "vrHudScale"
            && crate::options::active_renderer_id() != "openxr"
            && settings.get_string("renderer") != "openxr"
        {
            continue;
        }
        if spec.key == "ambientOcclusion"
            && crate::options::active_renderer_id() == "opengl"
            && settings.get_string("renderer") == "opengl"
        {
            continue;
        }
        if matches!(spec.key, "exhaustEffects" | "rocketEffects" | "saberEffects") && ctx.battle_family != Some(GameFamily::Swbf2)
            || spec.key == "spawnCountEffects" && ctx.battle_family == Some(GameFamily::Swbf1)
            || spec.key == "footCamera" && ctx.battle_family == Some(GameFamily::Swbf2)
        {
            continue;
        }
        let label = say(&ctx.strings, spec.label_key, spec.label);
        let mut value_text = format_option_value(&spec, settings, &ctx.strings);
        // In full screen at the display's own mode the window is the display ("AUTOMATIC (1280x800)").
        let automatic_resolution = spec.key == "displayMode" && value_text == AUTOMATIC_MODE.label;
        if automatic_resolution {
            if let Some([w, h]) = ctx.viewport.filter(|size| size.iter().all(|v| *v > 0)) {
                value_text = format!("{value_text} ({w}x{h})");
            }
        }
        // Compute normalized `[0.0, 1.0]` fill ratio for slider bars.
        let ratio = if spec.kind == OptionKind::Slider {
            let v = settings.get_f64(spec.key);
            let denom = (spec.max - spec.min).max(1e-6);
            ((v - spec.min) / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let windowed = crate::options::needs_fullscreen(spec.key) && !settings.get_bool("fullscreen");
        let dim = windowed || spec.key == "enhancedSound" && settings.get_string("soundEngine") != "rebuilt";
        let voice_note = ctx.audio_language_note(spec.key);
        let no_voices = voice_note.is_some() && spec.choices.len() == 1;
        let note = if let Some(note) = voice_note {
            note.into()
        } else if automatic_resolution {
            "AUTOMATIC USES YOUR SCREEN'S OWN RESOLUTION".into()
        } else if spec.key == "performancePreset" {
            // `note: () => gpuNote(pageGpu())`: the GPU, never the generic timing note.
            crate::gpu_note::gpu_note(&ctx.gpu_renderer).unwrap_or_default()
        } else {
            option_note(
                spec.key,
                settings,
                &ctx.strings,
                ctx.in_battle,
                ctx.viewport,
            )
        };
        items.push(OptionsItem {
            id: spec.key.to_string(),
            label,
            value_text,
            kind: if no_voices { OptionKind::Action } else { spec.kind },
            ratio,
            min: spec.min,
            max: spec.max,
            step: spec.step,
            disabled: windowed || spec.kind == OptionKind::Fixed,
            dim,
            hidden: false,
            note,
            action: no_voices.then(|| WidgetAction::Named(spec.key.into())),
        });
        // The field of view rows end with their own reset, apart from the page's.
        if spec.key == "weaponFieldOfView" {
            let at_default = FIELD_OF_VIEW_KEYS.iter().all(|key| {
                crate::settings::default_for(key).is_some_and(|d| settings.get(key).same_value(&d.to_setting_value()))
            });
            items.push(OptionsItem {
                id: FIELD_OF_VIEW_RESET.to_string(),
                label: "FIELD OF VIEW".to_string(),
                value_text: "RESET TO DEFAULT".to_string(),
                kind: OptionKind::Action,
                ratio: 0.0,
                min: 0.0,
                max: 1.0,
                step: 1.0,
                disabled: false,
                dim: at_default,
                hidden: false,
                note: "81 ON FOOT, 100% IN VEHICLES AND STARFIGHTERS, WEAPON OFF".to_string(),
                action: Some(WidgetAction::Named(FIELD_OF_VIEW_RESET.to_string())),
            });
        }
    }

    // A reset row on the short pages keeps the same controls as the other rows.
    if matches!(page, "game" | "online") {
        items.push(OptionsItem {
            id: "reset".to_string(),
            label: String::new(),
            value_text: say(&ctx.strings, Some("common.reset"), "RESET TO DEFAULTS"),
            kind: OptionKind::Choice,
            ratio: 0.0,
            min: 0.0,
            max: 1.0,
            step: 1.0,
            disabled: false,
            dim: false,
            hidden: false,
            note: String::new(),
            action: Some(WidgetAction::ResetPage(page.to_string())),
        });
    } else if page == "audio" && ctx.has_audio_panel {
        // When an audio test panel is available, append `SPEAKER TEST` / `AUDIO DETAILS`.
        items.push(OptionsItem {
            id: "panel".to_string(),
            label: "SPEAKER TEST".to_string(),
            value_text: "AUDIO DETAILS".to_string(),
            kind: OptionKind::Choice,
            ratio: 0.0,
            min: 0.0,
            max: 1.0,
            step: 1.0,
            disabled: false,
            dim: false,
            hidden: false,
            note: String::new(),
            action: Some(WidgetAction::Named("audioPanel".to_string())),
        });
    }
    items
}

/// Builds the `GAME OPTIONS` [`MenuScreen`] (`gamePage`).
///
/// Dims the background behind the screen, places the title at `y = 10.0`, and includes
/// the `GAME` option rows (with `RESET TO DEFAULTS` as the last row) and `BACK`.
pub fn game_page(settings: &Settings, ctx: &OptionsContext) -> MenuScreen {
    short_page("game", settings, ctx)
}

fn short_page(page: &str, settings: &Settings, ctx: &OptionsContext) -> MenuScreen {
    let items = build_option_items(page, settings, ctx);
    let options =
        OptionsWidget::with_layout("rows", OptionsLayoutKind::Game, items, ctx.surface_height);
    let mut screen = MenuScreen::new(
        format!("options-{page}"),
        vec![
            Widget::Text(page_title(page, &ctx.strings, 10.0)),
            Widget::Options(options),
            Widget::Button(back_button(&ctx.strings)),
        ],
    );
    screen.dim_behind = true;
    screen
}

/// Builds the `VIDEO OPTIONS` [`MenuScreen`] (`videoPage`).
///
/// Dims the background, places the title at `y = -30.0`, and provides a scrollable list
/// of all 31 rendering settings along with `BACK` and a middle `RESET TO DEFAULTS` button.
pub fn video_page(settings: &Settings, ctx: &OptionsContext) -> MenuScreen {
    let items = build_option_items("video", settings, ctx);
    let options =
        OptionsWidget::with_layout("rows", OptionsLayoutKind::Video, items, ctx.surface_height);
    let mut screen = MenuScreen::new(
        "options-video",
        vec![
            Widget::Text(page_title("video", &ctx.strings, -30.0)),
            Widget::Options(options),
            Widget::Button(back_button(&ctx.strings)),
            Widget::Button(reset_button("video", &ctx.strings)),
        ],
    );
    screen.dim_behind = true;
    screen
}

/// Builds the `AUDIO OPTIONS` [`MenuScreen`] (`audioPage`).
///
/// Dims the background, places the title at `y = 0.0`, and lists volume sliders,
/// sound engine/output/dynamics options, `BACK`, and `RESET TO DEFAULTS`.
pub fn audio_page(settings: &Settings, ctx: &OptionsContext) -> MenuScreen {
    let items = build_option_items("audio", settings, ctx);
    let options =
        OptionsWidget::with_layout("rows", OptionsLayoutKind::Audio, items, ctx.surface_height);
    let mut screen = MenuScreen::new(
        "options-audio",
        vec![
            Widget::Text(page_title("audio", &ctx.strings, 0.0)),
            Widget::Options(options),
            Widget::Button(back_button(&ctx.strings)),
            Widget::Button(reset_button("audio", &ctx.strings)),
        ],
    );
    screen.dim_behind = true;
    screen
}

/// The battle's AUDIO DETAILS: what the output is and a speaker test (`AudioPanel`): each
/// of the layout's speakers by name (the LFE a 50 Hz tone), all in turn, and a burst carried once round the room.
/// The game's sound is muted while a tone plays; the host plays it (named actions `speaker:<channel>`,
/// `speaker:all`, `speaker:around`).
pub fn audio_panel_page(ctx: &OptionsContext) -> MenuScreen {
    let row = |id: &str, label: &str, value: &str, action: Option<WidgetAction>| OptionsItem {
        id: id.to_string(),
        label: label.to_string(),
        value_text: value.to_string(),
        kind: if action.is_some() { OptionKind::Action } else { OptionKind::Fixed },
        ratio: 0.0,
        min: 0.0,
        max: 1.0,
        step: 1.0,
        disabled: false,
        dim: action.is_none(),
        hidden: false,
        note: if action.is_some() { "GAME SOUND IS MUTED WHILE THE TEST PLAYS".to_string() } else { String::new() },
        action,
    };
    let named = |name: &str| Some(WidgetAction::Named(name.to_string()));
    let info = &ctx.audio_output;
    let output = if info.output.is_empty() { "STEREO, 2 CHANNELS, 48000 HZ" } else { &info.output };
    let mut items = vec![row("output", "OUTPUT", output, None)];
    if !info.rendering.is_empty() {
        items.push(row("rendering", "RENDERING", &info.rendering, None));
    }
    let names: Vec<String> =
        if info.channels.is_empty() { vec!["LEFT".into(), "RIGHT".into()] } else { info.channels.clone() };
    for (channel, name) in names.iter().enumerate() {
        items.push(row(&format!("speaker-{channel}"), "SPEAKER TEST", name, named(&format!("speaker:{channel}"))));
    }
    items.push(row("speaker-all", "SPEAKER TEST", "ALL IN TURN", named("speaker:all")));
    items.push(row("speaker-around", "SPEAKER TEST", "AROUND THE ROOM", named("speaker:around")));
    let options = OptionsWidget::with_layout("rows", OptionsLayoutKind::Audio, items, ctx.surface_height);
    let mut screen = MenuScreen::new(
        "options-audio-panel",
        vec![
            Widget::Text(TextWidget::title("title", "AUDIO DETAILS".to_string(), 0.0)),
            Widget::Options(options),
            Widget::Button(back_button(&ctx.strings)),
        ],
    );
    screen.dim_behind = true;
    screen
}

/// Window metrics for `CONTROL OPTIONS` (`controlsWindow`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlsWindow {
    /// Outer panel `[x, y, w, h]` anchored at `[0.5, 0.0]` (`controlsWindow(surface)`).
    pub window_box: [f64; 4],
    /// Vertical position of the `"CONFIG BINDINGS"` section heading (`186.0`).
    pub heading_y: f64,
    /// Vertical position of the `INFANTRY` / `VEHICLE` / `STARFIGHTER` tab bar (`79.0`).
    pub tab_y: f64,
    /// Bindings list box `[x, y, w, h]` anchored at `[0.5, 0.0]` (`bindingsLook(surface, extra)`).
    pub list_box: [f64; 4],
}

/// Computes `controlsWindow(surface)` for ground/vehicle tabs (`extra = 0.0`).
pub fn controls_window(surface_height: f64) -> ControlsWindow {
    controls_window_for_tab(surface_height, false)
}

/// Computes `controlsWindow(surface)` and `bindingsLook(surface, extra)`.
///
/// When `flying` is true (the `"starfighter"` and `"vehicle"` tabs), shifts the bindings list top
/// down by `extra = 24.5` units to make room for the third top option row (`flightResponseCurve`,
/// `turretTurnAssist`).
pub fn controls_window_for_tab(surface_height: f64, flying: bool) -> ControlsWindow {
    // Outer window top starts at `y = 89` (just under the `y = 79` tab bar) and reaches `surface.height`.
    let top = 89.0;
    let bottom = surface_height;
    // Starfighter tab displays 3 top rows instead of 2, pushing the list down by `24.5` units.
    let extra = if flying { 24.5 } else { 0.0 };
    // Safe-area vertical span (`0.9 * surface.height`).
    let h = 0.9 * surface_height;
    // Bindings list height (`0.95 * h - 240 - extra`), clamped to at least `120.0` units.
    let list_h = (0.95 * h - 240.0 - extra).max(120.0);
    ControlsWindow {
        // Center-anchored `[x, y_center, width, height]` box for the outer frame panel.
        window_box: [0.0, (top + bottom) * 0.5, SAFE_W + 42.0, bottom - top],
        heading_y: 186.0,
        tab_y: 79.0,
        // Center-anchored `[x, y_center, width, height]` box for the bindings list.
        list_box: [0.0, 220.0 + extra + list_h * 0.5, SAFE_W, list_h],
    }
}

/// Computes `bindingsLook(surface)` for ground/vehicle tabs (`extra = 0.0`).
pub fn bindings_look(surface_height: f64) -> ListLook {
    bindings_look_for_tab(surface_height, false)
}

/// Computes `bindingsLook(surface, extra)`.
///
/// Configures the two-column bindings list with `gamefont_tiny`, `pitch: 22.6`,
/// `inset: 14.0`, `pad_left: 16.0`, and `pad_right: 20.0`.
pub fn bindings_look_for_tab(surface_height: f64, flying: bool) -> ListLook {
    let cw = controls_window_for_tab(surface_height, flying);
    ListLook {
        // Horizontally centered at top safe-area anchor (`at: [0.5, 0]`).
        at: [0.5, 0.0],
        x: 0.0,
        y: 0.0,
        rot_y: 0.0,
        box_x: cw.list_box[0],
        box_y: cw.list_box[1],
        box_w: cw.list_box[2],
        box_h: cw.list_box[3],
        // Compact font (`gamefont_tiny`) and `22.6` row pitch matching `bindingsLook`.
        font: FONT_TINY,
        pitch: 22.6,
        // Vertical frame inset and horizontal column padding (`inset: 14, padLeft: 16, padRight: 20`).
        inset: 14.0,
        pad_left: 16.0,
        pad_right: 20.0,
        show_frame: true,
    }
}

/// Builds the top option rows above the `CONFIG BINDINGS` list on `CONTROL OPTIONS`
/// (`rows()` in `controlsPage`).
///
/// Shows `mouseSensitivity` and `invertMouse` on `INFANTRY`, those and `turretTurnAssist` on
/// `VEHICLE` (the 2005 game keeps Mouse Turn Assist with the turret controls), or
/// `flightSensitivity`, `invertFlightY`, `flightMouseStyle`, and on `STARFIGHTER` either
/// `flightResponseCurve` (classic mouse) or `flightCursorBounds` (modern).
fn build_controls_top_items(
    tab: &str,
    settings: &Settings,
    strings: &HashMap<String, String>,
) -> Vec<OptionsItem> {
    let keys: &[&str] = match tab {
        crate::hotkeys::utility::TAB => &[],
        "starfighter" if settings.get_string("flightMouseStyle") == "modern" => {
            &["flightSensitivity", "invertFlightY", "flightMouseStyle", "flightCursorBounds"]
        }
        "starfighter" => &["flightSensitivity", "invertFlightY", "flightMouseStyle", "flightResponseCurve"],
        "vehicle" => &["mouseSensitivity", "invertMouse", "turretTurnAssist"],
        _ => &["mouseSensitivity", "invertMouse"],
    };
    let mut items = Vec::with_capacity(keys.len());
    for &key in keys {
        if let Some(spec) = option_entry(key) {
            // Format current setting value and compute `[0.0, 1.0]` slider fill ratio.
            let val_text = format_option_value(spec, settings, strings);
            let v = settings.get_f64(spec.key);
            let denom = (spec.max - spec.min).max(1e-6);
            let ratio = if spec.kind == OptionKind::Slider {
                ((v - spec.min) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            items.push(OptionsItem {
                id: spec.key.to_string(),
                label: say(strings, spec.label_key, spec.label),
                value_text: val_text,
                kind: spec.kind,
                ratio,
                min: spec.min,
                max: spec.max,
                step: spec.step,
                disabled: false,
                dim: false,
                hidden: false,
                note: String::new(),
                action: None,
            });
        }
    }
    items
}

/// Builds the two-column [`ListEntry`] rows for `tab` in the `CONTROL OPTIONS` bindings list
/// (`bindings()` in `controlsPage`).
fn build_controls_binding_entries(
    tab: &str,
    settings: &Settings,
    strings: &HashMap<String, String>,
) -> Vec<ListEntry> {
    if tab == crate::hotkeys::utility::TAB {
        return utility::entries(settings, GameFamily::Swbf1, strings);
    }
    // Select `flightBindings` on the `starfighter` tab and `keyBindings` on `infantry`/`vehicle`.
    let bindings = if tab == "starfighter" {
        let saved_val = settings.get("flightBindings");
        flight_bindings(saved_val.as_bindings())
    } else {
        let saved_val = settings.get("keyBindings");
        player_bindings(saved_val.as_bindings())
    };
    hotkey_rows(tab, &bindings, strings)
        .into_iter()
        .map(|row| {
            // Rebindable rows open the key capture popup when accepted (`Enter` or double-click).
            let act = row.action.as_ref().map(|a| WidgetAction::StartRebind {
                tab: tab.to_string(),
                action: a.clone(),
                label: row.label.clone(),
            });
            let id = row.action.unwrap_or_else(|| row.label.clone());
            ListEntry::two_col(id, row.label, row.keys, row.disabled, act)
        })
        .collect()
}

/// Builds the `CONTROL OPTIONS` [`MenuScreen`] (`controlsPage`).
///
/// Mirrors the 2004 game's `ifs_opt_pccontrols` layout: outer window panel, three-tab
/// bar (`INFANTRY`, `VEHICLE`, `STARFIGHTER`), top sensitivity/invert rows,
/// `"CONFIG BINDINGS"` heading, two-column scrollable bindings list, `BACK`, and
/// `RESET TO DEFAULTS`.
pub fn controls_page(settings: &Settings, ctx: &OptionsContext, active_tab: &str) -> MenuScreen {
    // The vehicle and starfighter tabs show three rows above the bindings list.
    let flying = active_tab != "infantry";
    let cw = controls_window_for_tab(ctx.surface_height, flying);

    // Outer frame panel spanning from below the tab bar to the bottom of the surface.
    let mut window = PanelWidget::new(
        "window",
        cw.window_box[0],
        cw.window_box[1],
        cw.window_box[2],
        cw.window_box[3],
    );
    window.at = [0.5, 0.0];

    // Three-tab selector bar (`INFANTRY`, `VEHICLE`, `STARFIGHTER`) along the top of the window.
    let tab_items: Vec<TabItem> = CONTROLS_TABS
        .iter()
        .map(|&(id, x, width, flipped)| {
            let entry = TABS.iter().find(|t| t.id == id).unwrap_or(&TABS[0]);
            TabItem {
                id: id.to_string(),
                label: say(&ctx.strings, Some(entry.label_key), entry.label),
                x,
                y: cw.tab_y,
                width,
                flipped,
            }
        })
        .collect();
    let tabs = TabsWidget::new("tabs", utility::add_tab(tab_items), active_tab, cw.tab_y, 24.0, FONT_TINY);

    // Sensitivity and Y-invert option rows above the bindings list.
    let top_opts = OptionsWidget::with_layout(
        "rows",
        OptionsLayoutKind::Controls,
        build_controls_top_items(active_tab, settings, &ctx.strings),
        ctx.surface_height,
    );

    // Static `"CONFIG BINDINGS"` heading centered above the bindings list box.
    let heading = TextWidget {
        id: "heading".to_string(),
        look: TextLook::Heading,
        text: say(
            &ctx.strings,
            Some("ifs.GameOpt.pc_configbindings"),
            "CONFIG BINDINGS",
        ),
        at: [0.5, 0.0],
        safe: true,
        x: 0.0,
        y: cw.heading_y,
        align: 2,
        font: Some(FONT_LARGE),
        color: None,
        alpha: 1.0,
        flashy: false,
        intro: crate::flashy::TitleIntro::completed(),
        hidden: false,
    };

    // Two-column bindings list (`x = 0.0` action name, `x = 0.4` bound key labels).
    let list_entries = build_controls_binding_entries(active_tab, settings, &ctx.strings);
    let list = ListWidget::new(
        "bindings",
        list_entries,
        vec![
            ListColumn {
                width: 0.0,
                align: 0,
            },
            ListColumn {
                width: 0.4,
                align: 0,
            },
        ],
        bindings_look_for_tab(ctx.surface_height, flying),
    );

    // Assemble the 8 widgets in exact `controlsPage` draw order.
    let mut screen = MenuScreen::new(
        "options-controls",
        vec![
            // 1. Page title (`CONTROL OPTIONS` at `y = 5`).
            Widget::Text(page_title("controls", &ctx.strings, 5.0)),
            // 2. Outer frame window (`controlsWindow`).
            Widget::Panel(window),
            // 3. `INFANTRY` / `VEHICLE` / `STARFIGHTER` tab strip.
            Widget::Tabs(tabs),
            // 4. Top sensitivity and invert rows (`id: "rows"`).
            Widget::Options(top_opts),
            // 5. `"CONFIG BINDINGS"` section heading (`y = 186`).
            Widget::Text(heading),
            // 6. Scrollable two-column key bindings list (`id: "bindings"`).
            Widget::List(list),
            // 7. Bottom-left `BACK` button.
            Widget::Button(back_button(&ctx.strings)),
            // 8. Bottom-center `RESET TO DEFAULTS` button.
            Widget::Button(reset_button("controls", &ctx.strings)),
        ],
    );
    // Dim the underlying menu/battle view and start keyboard focus on the top option rows.
    screen.dim_behind = true;
    screen.set_focus_by_id("rows");
    screen
}

/// Complete stateful controller for the `OPTIONS` menu and its four sub-pages
/// (`GAME`, `VIDEO`, `AUDIO`, `CONTROL OPTIONS`).
#[derive(Clone, Debug)]
pub struct OptionsController {
    /// Active menu screen stack (root `options` screen, open sub-page, and any modal popup).
    pub stack: ScreenStack,
    /// Live player settings modified by option rows, sliders, resets, and key rebinding.
    pub settings: Settings,
    /// Display, localization, and feature-availability context for building screens.
    pub context: OptionsContext,
    /// Keyboard and mouse input state machine driving [`Self::stack`].
    pub input: MenuInput,
    /// Currently selected tab id (`"infantry"`, `"vehicle"`, or `"starfighter"`) on `CONTROL OPTIONS`.
    pub controls_tab: String,
    controls_family: GameFamily,
    game_selector: bool,
    /// Most recent host-handled named action (`"integrations"`, `"audioPanel"`).
    pub last_named_action: Option<String>,
    /// A resolution or monitor being tried: its option, the value to go back to and the seconds left to keep
    /// it. The host switches the display when the setting changes; unless the player answers YES in time, the
    /// controller puts the old value back (a mode the monitor cannot show, or a monitor that is off, leaves
    /// the player without a picture otherwise).
    pub display_trial: Option<(&'static str, SettingValue, f64)>,
    /// The controller pages: what the client shows and the changes it collects.
    pub pad: PadOptions,
}

/// Seconds a new display resolution or monitor stays without the player's YES.
pub const DISPLAY_TRIAL_SECONDS: f64 = 15.0;

fn display_trial_message(key: &str, left: f64) -> String {
    let what = if key == "monitor" { "MONITOR" } else { "RESOLUTION" };
    format!("KEEP THIS {what}?\nRETURNING TO THE OLD ONE IN {}", left.ceil().max(0.0) as i64)
}

impl OptionsController {
    /// Creates a new [`OptionsController`] starting on the top `OPTIONS` screen.
    pub fn new(settings: Settings, context: OptionsContext) -> Self {
        let mut stack = ScreenStack::new();
        stack.push(options_menu(&context));
        // Clear the initial push sound so constructing the controller is silent.
        stack.sounds.drain();
        Self {
            stack,
            settings,
            context,
            input: MenuInput::new(),
            controls_tab: "infantry".to_string(),
            controls_family: GameFamily::Swbf1,
            game_selector: GameFamily::Swbf2.is_available(),
            last_named_action: None,
            display_trial: None,
            pad: PadOptions::default(),
        }
    }

    /// Opens a specific sub-page (`"game"`, `"video"`, `"audio"`, `"controls"`).
    fn open_released_page(&mut self, page: &str) {
        // Construct the requested sub-page screen from current settings and context.
        let screen = match page {
            // `GAME OPTIONS` (`options-game`).
            "game" => game_page(&self.settings, &self.context),
            "online" if self.context.has_online && !self.context.in_battle =>
                short_page(page, &self.settings, &self.context),
            // `VIDEO OPTIONS` (`options-video`).
            "video" => video_page(&self.settings, &self.context),
            // `AUDIO OPTIONS` (`options-audio`).
            "audio" => audio_page(&self.settings, &self.context),
            // `CONTROL OPTIONS` (`options-controls`), opening on the last active controls tab.
            "controls" => controls_page(&self.settings, &self.context, &self.controls_tab),
            // Ignore unknown page identifiers.
            _ => return,
        };
        self.stack.push(screen);
    }

    /// Synchronizes the active screen's option values and footer note after a setting change.
    fn refresh_released_screen(&mut self) {
        let Some(top) = self.stack.top_mut() else {
            return;
        };
        let screen_id = top.id.clone();
        let page = match screen_id.as_str() {
            "options-game" => Some("game"),
            "options-online" => Some("online"),
            "options-video" => Some("video"),
            "options-audio" => Some("audio"),
            _ => None,
        };
        // Rebuild `OptionsItem` rows on `GAME`, `VIDEO`, or `AUDIO` while preserving scroll & selection.
        if let Some(p) = page {
            let new_items = build_option_items(p, &self.settings, &self.context);
            if let Some(Widget::Options(opts)) = top.widget_mut("rows") {
                // A reset can remove the VR slider and restart button above this row.
                let sel = opts.items.get(opts.selected)
                    .and_then(|old| {
                        // F11 can disable MONITOR and RESOLUTION while the player is on it.
                        let id = if crate::options::needs_fullscreen(&old.id) && !self.settings.get_bool("fullscreen") {
                            "fullscreen"
                        } else {
                            old.id.as_str()
                        };
                        new_items.iter().position(|row| row.id == id)
                    })
                    .unwrap_or_else(|| opts.selected.min(new_items.len().saturating_sub(1)));
                let first = opts.first;
                opts.items = new_items;
                opts.selected = sel;
                opts.first = first;
                // Recompute visible row capacity for `surface_height` and ensure `selected` is in view.
                opts.update_shown(self.context.surface_height);
                opts.reveal();
            }
        } else if screen_id == "options-controls" {
            // On `CONTROL OPTIONS`, refresh the top sensitivity rows, the bindings list, and tab state.
            // Three rows above the list on the vehicle and starfighter tabs, two on infantry.
            let flying = self.controls_tab != "infantry";
            let new_top = build_controls_top_items(&self.controls_tab, &self.settings, &self.context.strings);
            if let Some(Widget::Options(opts)) = top.widget_mut("rows") {
                let sel = opts.selected.min(new_top.len().saturating_sub(1));
                opts.items = new_top;
                opts.selected = sel;
            }
            // Rebuild the two-column hotkey rows for the active tab and adjust list box height (`extra`).
            let new_bindings = build_controls_binding_entries(
                &self.controls_tab,
                &self.settings,
                &self.context.strings,
            );
            if let Some(Widget::List(list)) = top.widget_mut("bindings") {
                let sel = list.selected.min(new_bindings.len().saturating_sub(1));
                let first = list.first;
                list.rows = new_bindings;
                list.look = bindings_look_for_tab(self.context.surface_height, flying);
                list.selected = sel;
                list.first = first;
                list.reveal();
            }
            // Synchronize the `TabsWidget` active id and highlighted tab index.
            if let Some(Widget::Tabs(tabs)) = top.widget_mut("tabs") {
                tabs.active = self.controls_tab.clone();
                if let Some(pos) = tabs.tabs.iter().position(|t| t.id == self.controls_tab) {
                    tabs.selected = pos;
                }
            }
        }
    }

    /// Counts down a resolution or monitor trial (see [`Self::display_trial`]): the question's text follows the
    /// seconds left, and at zero the old choice comes back and the question closes. Returns whether the
    /// screen changed. The host calls it every frame the options are open, and once more when they close.
    pub fn tick_display_trial(&mut self, dt: f64) -> bool {
        let Some((key, _, left)) = &mut self.display_trial else { return false };
        let shown = left.ceil();
        *left -= dt.max(0.0);
        if *left > 0.0 {
            if left.ceil() != shown {
                let text = display_trial_message(key, *left);
                if let Some(top) = self.stack.top_mut().filter(|s| s.id == "confirm") {
                    if let Some(Widget::Text(message)) = top.widget_mut("message") {
                        message.text = text;
                    }
                }
                return true;
            }
            return false;
        }
        self.cancel_display_trial();
        true
    }

    /// Timeout or leaving fullscreen before confirming the new resolution or monitor.
    pub fn cancel_display_trial(&mut self) {
        let Some((key, before, _)) = self.display_trial.take() else { return };
        self.settings.set(key, before);
        if self.stack.top().is_some_and(|s| s.id == "confirm") {
            self.stack.pop();
        }
        self.refresh_active_screen();
    }

    /// Dispatches a [`MenuInputEvent`] produced by [`MenuInput`].
    fn apply_released_event(&mut self, event: MenuInputEvent) {
        match event {
            MenuInputEvent::None => {}
            MenuInputEvent::SelectionChanged => {
                // Selection and wheel handlers already updated their widgets.
                // Rebuilding here would restore classic row capacity and undo
                // wheel scrolling when its selected row stays off-screen.
            }
            // Left/Right arrow or click on a choice, toggle, or slider row.
            MenuInputEvent::StepOption { key, dir } => {
                if let Some(spec) = option_entry(&key).and_then(|spec| self.context.visible_option(spec)) {
                    let before = self.settings.get(spec.key);
                    if step_option(&spec, &mut self.settings, dir) {
                        self.refresh_active_screen();
                        if matches!(spec.key, "displayMode" | "monitor") && self.display_trial.is_none() {
                            self.display_trial = Some((spec.key, before, DISPLAY_TRIAL_SECONDS));
                            self.stack.push(confirm_popup(&display_trial_message(spec.key, DISPLAY_TRIAL_SECONDS), &self.context.strings));
                        }
                    }
                }
            }
            // Mouse drag or click along a slider bar.
            MenuInputEvent::SetOptionRatio { key, ratio } => {
                if let Some(spec) = option_entry(&key) {
                    if spec.kind == OptionKind::Slider {
                        let raw = spec.min + ratio.clamp(0.0, 1.0) * (spec.max - spec.min);
                        let stepped =
                            ((raw / spec.step).round() * spec.step * 1000.0).round() / 1000.0;
                        self.settings
                            .set(spec.key, stepped.clamp(spec.min, spec.max));
                        self.refresh_active_screen();
                    }
                }
            }
            // Button activation, row action, tab switch, or rebind trigger.
            MenuInputEvent::Action(action) => match action {
                // Push one of the four option sub-pages (`game`, `video`, `audio`, `controls`).
                WidgetAction::OpenPage(page) => self.open_page(&page),
                // Pop the current sub-page or modal popup and refresh the newly exposed top screen.
                WidgetAction::Back => {
                    // NO (or Escape) on the resolution or monitor question goes back to the old one.
                    if let Some((key, before, _)) = self.display_trial.take() {
                        self.settings.set(key, before);
                    }
                    self.stack.pop();
                    self.refresh_active_screen();
                }
                // Restore all settings on `page` back to `DEFAULTS`.
                WidgetAction::ResetPage(page) => {
                    // Resetting `controls` also restores the active tab's binding map to defaults.
                    if page == "controls" {
                        reset_page("controls", &mut self.settings);
                        let key = if self.controls_tab == "starfighter" {
                            "flightBindings"
                        } else {
                            "keyBindings"
                        };
                        self.settings.reset_keys([key]);
                    } else if page == "audio" {
                        let keys = options_for("audio").into_iter()
                            .filter_map(|spec| self.context.visible_option(spec).map(|s| s.key));
                        self.settings.reset_keys(keys);
                    } else {
                        reset_page(&page, &mut self.settings);
                    }
                    self.refresh_active_screen();
                }
                // Open the `PRESS NEW KEY, ESC TO CANCEL` modal popup for a rebindable row.
                WidgetAction::StartRebind { tab, action, label } => {
                    let popup = key_popup(&tab, &action, &label, &self.context.strings);
                    self.stack.push(popup);
                }
                // Switch active `CONTROL OPTIONS` tab and reset bindings list scroll to row 0.
                WidgetAction::SelectTab(tab) => {
                    self.controls_tab = tab;
                    if let Some(top) = self.stack.top_mut() {
                        if let Some(Widget::List(list)) = top.widget_mut("bindings") {
                            list.selected = 0;
                            list.first = 0;
                        }
                    }
                    self.refresh_active_screen();
                }
                // Handle in-battle viewpoint toggle, credits modal popup, or external host actions.
                WidgetAction::Named(name) => {
                    if self.renderer_action(&name) {
                        return;
                    }
                    if name == "yes" && self.display_trial.take().is_some() {
                        self.stack.pop();
                        self.refresh_active_screen();
                    } else if name == "toggle_viewpoint" {
                        if let Some(vp) = &mut self.context.viewpoint {
                            *vp = !*vp;
                        }
                        self.refresh_active_screen();
                    } else if let Some(help) = audio_language::help(&name) {
                        let mut popup = ok_popup(help, &self.context.strings);
                        popup.modal = true;
                        self.stack.push(popup);
                    } else if name == "audioPanel" {
                        let panel = audio_panel_page(&self.context);
                        self.stack.push(panel);
                    } else if name == FIELD_OF_VIEW_RESET {
                        self.settings.reset_keys(FIELD_OF_VIEW_KEYS);
                        self.refresh_active_screen();
                    } else if name == "credits" {
                        let mut popup = ok_popup(
                            "BATTLEFRONT ETERNAL\nA fan-made mod for the Steam versions of\nStar Wars: Battlefront (2004) and Battlefront II (2005).\nBattlefront II support is planned.",
                            &self.context.strings,
                        );
                        // Credits overlays the hub, as ScreenView.buildPopup
                        // does, so its paragraph and OK button share a modal box.
                        popup.modal = true;
                        self.stack.push(popup);
                    } else {
                        self.last_named_action = Some(name);
                    }
                }
            },
            // Key capture popup result (`Escape` cancels, bindable key assigns, `Delete` clears).
            MenuInputEvent::KeyCapture(outcome) => match outcome {
                // `Escape` dismisses the key capture popup without changing bindings.
                KeyCaptureOutcome::Cancelled => {
                    self.stack.pop();
                }
                // A bindable key assigns `[code]` exclusively to `action` and closes the popup.
                KeyCaptureOutcome::Bound { tab, action, code } => {
                    self.apply_rebind(&tab, &action, Some(&code));
                    self.stack.pop();
                    self.refresh_active_screen();
                }
                // Clear gesture unbinds `action` (`[]`) and closes the popup.
                KeyCaptureOutcome::Cleared { tab, action } => {
                    self.apply_rebind(&tab, &action, None);
                    self.stack.pop();
                    self.refresh_active_screen();
                }
                // Reserved keys (such as `Tab` or `F12`) are ignored while the popup stays open.
                KeyCaptureOutcome::Ignored => {}
            },
        }
    }

    /// Applies a single-key rebind (or clear when `code` is `None`) to `flightBindings`
    /// on the `"starfighter"` tab or `keyBindings` on `"infantry"` / `"vehicle"`.
    ///
    /// Mirrors the `assign` callback in `controlsPage`,
    /// computing the diff against `default_flight_bindings()` or `flat_bindings()`
    /// via [`rebind`] and persisting the updated map in `self.settings`.
    fn apply_rebind(&mut self, tab: &str, action: &str, code: Option<&str>) {
        if tab == "starfighter" {
            // Starfighter tab stores its custom binding overrides under `flightBindings`.
            let defaults = default_flight_bindings();
            let cur = self.settings.get("flightBindings");
            let next = rebind(&defaults, cur.as_bindings(), action, code);
            self.settings
                .set("flightBindings", SettingValue::Bindings(next));
        } else {
            // Infantry and vehicle tabs share the ground/vehicle `keyBindings` setting.
            let defaults = flat_bindings();
            let cur = self.settings.get("keyBindings");
            let next = rebind(&defaults, cur.as_bindings(), action, code);
            self.settings
                .set("keyBindings", SettingValue::Bindings(next));
        }
    }

    /// Processes a keyboard key press through [`MenuInput`] and applies the resulting event.
    fn on_released_key_down(&mut self, code: &str, shift: bool) {
        let ev = self.input.on_key_down(&mut self.stack, code, shift);
        self.apply_event(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkeys::ControlContext;

    #[test]
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    fn vr_hud_size_is_live_only_for_a_headset_and_does_not_change_the_preset() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let ctx = OptionsContext {
                in_battle: family.is_some(),
                battle_family: family,
                ..Default::default()
            };
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            let visible = |ctrl: &OptionsController| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else {
                    panic!("missing video options");
                };
                opts.items.iter().find(|item| item.id == "vrHudScale").map(|item| item.value_text.clone())
            };
            ctrl.settings.set("performancePreset", "balanced");
            ctrl.open_page("video");
            assert_eq!(visible(&ctrl), None);
            ctrl.on_key_down("ArrowDown", false);
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(visible(&ctrl), None);
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(visible(&ctrl).as_deref(), Some("100%"));
            ctrl.on_key_down("ArrowDown", false);
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(visible(&ctrl).as_deref(), Some("105%"));
            assert_eq!(ctrl.settings.get_string("performancePreset"), "balanced");
            assert!(ctrl.display_trial.is_none());
            ctrl.on_key_down("ArrowUp", false);
            ctrl.on_key_down("ArrowLeft", false);
            assert_eq!(visible(&ctrl), None);
            assert!((ctrl.settings.get_f64("vrHudScale") - 1.05).abs() < 1e-6);
        }
    }

    #[test]
    fn video_selects_the_next_renderer_in_the_shell_and_both_pause_menus() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let context = OptionsContext {
                in_battle: family.is_some(),
                battle_family: family,
                ..Default::default()
            };
            let mut ctrl = OptionsController::new(Settings::new(), context);
            ctrl.open_page("video");
            ctrl.on_key_down("ArrowDown", false);
            let renderer = |ctrl: &OptionsController| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else {
                    panic!("missing video options");
                };
                let row = &opts.items[opts.selected];
                assert_eq!(row.id, "renderer");
                assert!(row.note.contains("USING OPENGL"));
                assert!(row.note.contains("RESTART"));
                if row.value_text != "OPENGL" {
                    assert!(row.note.ends_with(&format!("SWITCH TO {}", row.value_text)));
                }
                row.value_text.clone()
            };
            assert_eq!(renderer(&ctrl), "OPENGL");
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(ctrl.settings.get_string("renderer"), "modern");
            assert_eq!(renderer(&ctrl), if cfg!(target_os = "macos") {
                "WGPU METAL (EXPERIMENTAL)"
            } else {
                "WGPU VULKAN (EXPERIMENTAL)"
            });
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            {
                ctrl.on_key_down("ArrowRight", false);
                assert_eq!(ctrl.settings.get_string("renderer"), "openxr");
                assert_eq!(renderer(&ctrl), "WGPU VR (EXPERIMENTAL)");
            }
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(renderer(&ctrl), "OPENGL");
            assert!(ctrl.display_trial.is_none());
        }
    }

    #[test]
    fn a_battle_shows_engine_exhaust_only_for_the_2005_game() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let context = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let rows = build_option_items("video", &Settings::new(), &context);
            assert_eq!(rows.iter().any(|row| row.id == "exhaustEffects"), family == Some(GameFamily::Swbf2));
            assert_eq!(rows.iter().any(|row| row.id == "saberEffects"), family == Some(GameFamily::Swbf2));
            assert_eq!(rows.iter().any(|row| row.id == "rocketEffects"), family == Some(GameFamily::Swbf2));
            // One AIMING RETICLE for both games' reticles.
            assert!(rows.iter().any(|row| row.id == "reticleEffects"));
            assert_eq!(rows.iter().any(|row| row.id == "spawnCountEffects"), family != Some(GameFamily::Swbf1));
            assert_eq!(rows.iter().any(|row| row.id == "footCamera"), family != Some(GameFamily::Swbf2));
        }
    }

    #[test]
    fn gameplay_tooltips_switch_off_and_on_in_the_menu_and_both_battles() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let ctx = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            ctrl.open_page("game");
            let row = |ctrl: &OptionsController| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
                opts.items.iter().find(|item| item.id == "gameplayTips").unwrap().clone()
            };
            let shown = row(&ctrl);
            assert_eq!((shown.label.as_str(), shown.value_text.as_str()), ("GAMEPLAY TOOLTIPS", "ON"));
            assert!(shown.note.contains("WARNINGS"));
            for (on, text) in [(false, "OFF"), (true, "ON"), (false, "OFF")] {
                ctrl.apply_event(MenuInputEvent::StepOption { key: "gameplayTips".into(), dir: 1 });
                assert_eq!(ctrl.settings.get_bool("gameplayTips"), on);
                assert_eq!(row(&ctrl).value_text, text);
            }
            reset_page("game", &mut ctrl.settings);
            assert!(ctrl.settings.get_bool("gameplayTips"));
        }
    }

    #[test]
    fn kill_feed_switches_between_all_and_own_in_the_menu_and_both_battles() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let ctx = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            ctrl.open_page("game");
            let row = |ctrl: &OptionsController| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
                opts.items.iter().find(|item| item.id == "killFeed").unwrap().clone()
            };
            let shown = row(&ctrl);
            assert_eq!((shown.label.as_str(), shown.value_text.as_str()), ("KILL FEED", "ALL"));
            assert!(shown.note.contains("CHAT AND OBJECTIVES"));
            for (dir, mode, text) in [(1, "own", "MY KILLS AND DEATHS"), (1, "all", "ALL"), (-1, "own", "MY KILLS AND DEATHS")] {
                ctrl.apply_event(MenuInputEvent::StepOption { key: "killFeed".into(), dir });
                assert_eq!(ctrl.settings.get_string("killFeed"), mode);
                assert_eq!(row(&ctrl).value_text, text);
            }
            reset_page("game", &mut ctrl.settings);
            assert_eq!(ctrl.settings.get_string("killFeed"), "all");
        }
    }

    #[test]
    fn chat_duration_follows_the_kill_feed_in_the_menu_and_both_battles() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let ctx = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            ctrl.open_page("game");
            let row = |ctrl: &OptionsController| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
                let at = opts.items.iter().position(|item| item.id == "chatDuration").unwrap();
                assert_eq!(opts.items[at - 1].id, "killFeed");
                opts.items[at].clone()
            };
            let shown = row(&ctrl);
            assert_eq!((shown.label.as_str(), shown.value_text.as_str()), ("CHAT DURATION", "STANDARD"));
            assert!(shown.note.contains("KILLS, NOTICES AND SERVER MESSAGES"));
            for (dir, value, text) in [(1, "long", "30 SECONDS"), (1, "standard", "STANDARD"), (-1, "long", "30 SECONDS")] {
                ctrl.apply_event(MenuInputEvent::StepOption { key: "chatDuration".into(), dir });
                assert_eq!(ctrl.settings.get_string("chatDuration"), value);
                assert_eq!(row(&ctrl).value_text, text);
            }
            reset_page("game", &mut ctrl.settings);
            assert_eq!(ctrl.settings.get_string("chatDuration"), "standard");
        }
    }

    #[test]
    fn picture_sliders_work_in_the_menu_and_both_battles() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let ctx = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let rows = build_option_items("video", &Settings::new(), &ctx);
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            ctrl.open_page("video");
            for key in ["brightness", "contrast"] {
                let row = rows.iter().find(|row| row.id == key).unwrap();
                assert_eq!(row.kind, OptionKind::Slider);
                assert_eq!(row.value_text, "100%");
                assert_eq!(row.ratio, 0.5);
                ctrl.apply_event(MenuInputEvent::StepOption { key: key.into(), dir: 1 });
                assert_eq!(ctrl.settings.get_f64(key), 1.01);
                for (ratio, value) in [(0., 0.5), (1., 1.5), (0.5, 1.)] {
                    ctrl.apply_event(MenuInputEvent::SetOptionRatio { key: key.into(), ratio });
                    assert_eq!(ctrl.settings.get_f64(key), value);
                }
            }
        }
    }

    // The video page's field of view rows: in order, stepped by the keyboard or a
    // pad one degree (5%) at a time inside their range, set by the pointer along
    // the bar, live, with their own reset row.
    #[test]
    fn the_video_page_steps_and_resets_the_field_of_view() {
        let rows = |settings: &Settings| build_option_items("video", settings, &OptionsContext::default());
        let ids = |settings: &Settings| rows(settings).into_iter().map(|row| row.id).collect::<Vec<_>>();
        let first = ids(&Settings::new()).iter().position(|id| id == "fieldOfView").unwrap();
        assert_eq!(
            ids(&Settings::new())[first..first + 5],
            ["fieldOfView", "vehicleFieldOfView", "flightFieldOfView", "weaponFieldOfView", FIELD_OF_VIEW_RESET]
        );
        let shown = rows(&Settings::new());
        assert_eq!(shown[first].value_text, "81");
        assert_eq!(shown[first + 1].value_text, "100%");
        assert_eq!(shown[first + 3].value_text, "OFF");
        assert!(shown[first + 4].dim);

        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.open_page("video");
        let step = |ctrl: &mut OptionsController, key: &str, dir: i32| {
            ctrl.apply_event(MenuInputEvent::StepOption { key: key.into(), dir });
        };
        step(&mut ctrl, "fieldOfView", 1);
        assert_eq!(ctrl.settings.get_f64("fieldOfView"), 82.0);
        for _ in 0..80 {
            step(&mut ctrl, "fieldOfView", 1);
        }
        assert_eq!(ctrl.settings.get_f64("fieldOfView"), 120.0);
        for _ in 0..80 {
            step(&mut ctrl, "fieldOfView", -1);
        }
        assert_eq!(ctrl.settings.get_f64("fieldOfView"), 65.0);
        step(&mut ctrl, "vehicleFieldOfView", 1);
        assert!((ctrl.settings.get_f64("vehicleFieldOfView") - 1.05).abs() < 1e-9);
        ctrl.apply_event(MenuInputEvent::SetOptionRatio { key: "flightFieldOfView".into(), ratio: 1.0 });
        assert_eq!(ctrl.settings.get_f64("flightFieldOfView"), 1.5);
        step(&mut ctrl, "weaponFieldOfView", 1);
        assert!(ctrl.settings.get_bool("weaponFieldOfView"));
        let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
        let reset = opts.items.iter().find(|row| row.id == FIELD_OF_VIEW_RESET).unwrap();
        assert!(!reset.dim);
        let action = reset.action.clone().unwrap();
        let revision = ctrl.settings.revision;
        ctrl.apply_event(MenuInputEvent::Action(action));
        assert_ne!(ctrl.settings.revision, revision);
        assert_eq!(ctrl.settings.get_f64("fieldOfView"), 81.0);
        assert_eq!(ctrl.settings.get_f64("vehicleFieldOfView"), 1.0);
        assert_eq!(ctrl.settings.get_f64("flightFieldOfView"), 1.0);
        assert!(!ctrl.settings.get_bool("weaponFieldOfView"));
        // Back at the defaults, the profile writes none of them.
        let written = ctrl.settings.to_desktop_snapshot().values;
        assert!(FIELD_OF_VIEW_KEYS.iter().all(|key| !written.contains_key(*key)));
    }

    #[test]
    fn controls_selector_gates_pages_and_edits_only_the_selected_game() {
        let mut ctx = OptionsContext::default();
        ctx.strings.insert("ifs.Controls.SoldierTab".into(), "old tab".into());
        ctx.swbf2_control_strings.insert("ifs.Controls.SoldierTab".into(), "new tab".into());
        let mut ctrl = OptionsController::new(Settings::new(), ctx);
        let switch = || MenuInputEvent::StepOption { key: "controlsFamily".into(), dir: 1 };
        ctrl.open_page("controls");
        assert_eq!(ctrl.game_selector, GameFamily::Swbf2.is_available());
        if !ctrl.game_selector {
            ctrl.apply_event(switch());
            assert_eq!(ctrl.controls_family, GameFamily::Swbf1);
            let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
            assert!(opts.items.iter().all(|r| r.id != "controlsFamily"));
        }
        // Exercise the same controller and menu events with both games available.
        ctrl.game_selector = true;
        ctrl.stack.replace(ctrl.controls_screen());
        ctrl.apply_rebind("infantry", "presses.jump", Some("KeyI"));
        ctrl.apply_rebind("starfighter", "takeoff", Some("KeyJ"));
        ctrl.on_key_down("Tab", false); // From the tab strip to the game selector.
        ctrl.on_key_down("ArrowRight", false);
        assert_eq!(ctrl.controls_family, GameFamily::Swbf2);
        ctrl.on_key_down("ArrowLeft", false);
        assert_eq!(ctrl.controls_family, GameFamily::Swbf1);
        ctrl.on_key_down("ArrowRight", false);
        let Some(Widget::Tabs(tabs)) = ctrl.stack.top().unwrap().widget("tabs") else { panic!() };
        assert_eq!(tabs.tabs.len(), 6);
        assert_eq!(tabs.tabs[5].id, "utility");
        assert_eq!(tabs.tabs[0].label, "new tab");
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab("jedi".into())));
        let Some(Widget::List(list)) = ctrl.stack.top().unwrap().widget("bindings") else { panic!() };
        let block = list.rows.iter().find(|r| r.id == "holds.block").unwrap().action.clone().unwrap();
        ctrl.apply_event(MenuInputEvent::Action(block));
        ctrl.on_key_down("KeyW", false);
        ControlContext::Starfighter.rebind(&mut ctrl.settings, "takeoff", Some("KeyI"));
        let ground = ControlContext::Jedi.bindings(&ctrl.settings);
        assert_eq!(ground["holds.block"], ["KeyW"]);
        assert_eq!(ground["axes.forward+"], ["ArrowUp"]);
        assert_eq!(ControlContext::Infantry.bindings(&ctrl.settings)["axes.forward+"], ["KeyW", "ArrowUp"]);
        assert_eq!(ControlContext::Infantry.bindings(&ctrl.settings)["presses.zoom"], ["KeyZ", "Mouse1"]);
        ctrl.apply_event(switch());
        assert_eq!(ctrl.controls_tab, "infantry");
        assert_eq!(player_bindings(ctrl.settings.get_bindings_ref("keyBindings"))["presses.jump"], ["KeyI"]);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("controls".into())));
        assert_eq!(ControlContext::Jedi.bindings(&ctrl.settings), ground);
        ctrl.apply_rebind("starfighter", "takeoff", Some("KeyJ"));
        ctrl.apply_event(switch());
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab("jedi".into())));
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("controls".into())));
        assert_eq!(ControlContext::Jedi.bindings(&ctrl.settings), ControlContext::Jedi.defaults());
        assert_eq!(ControlContext::Starfighter.bindings(&ctrl.settings)["takeoff"], ["KeyI"]);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab("starfighter".into())));
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("controls".into())));
        for context in ControlContext::ALL {
            assert_eq!(context.bindings(&ctrl.settings), context.defaults());
        }
        assert_eq!(flight_bindings(ctrl.settings.get_bindings_ref("flightBindings"))["takeoff"], ["KeyJ"]);
    }

    #[test]
    fn mouse_sensitivity_reaches_0_1_in_both_games_and_paused_battles() {
        let row_for = |ctrl: &OptionsController| -> OptionsItem {
            let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else {
                panic!("expected controls rows widget");
            };
            opts.items
                .iter()
                .find(|item| item.id == "mouseSensitivity")
                .expect("mouseSensitivity row")
                .clone()
        };

        // Main menu and in-match pause Controls for both BF1 and BF2.
        for (in_battle, family) in [
            (false, GameFamily::Swbf1),
            (false, GameFamily::Swbf2),
            (true, GameFamily::Swbf1),
            (true, GameFamily::Swbf2),
        ] {
            let ctx = OptionsContext {
                in_battle,
                battle_family: in_battle.then_some(family),
                ..Default::default()
            };
            let mut ctrl = OptionsController::new(Settings::new(), ctx);
            ctrl.game_selector = true;
            ctrl.controls_family = family;
            if in_battle && family.is_available() {
                ctrl.open_battle_controls(family);
            } else {
                ctrl.open_page("controls");
            }

            // Default is 5.0 ("5.0").
            let initial = row_for(&ctrl);
            assert_eq!(initial.value_text, "5.0");
            assert_eq!(initial.min, 0.1);
            assert_eq!(initial.max, 10.0);
            assert_eq!(initial.step, 0.1);

            // Dragging slider to far left reaches 0.1 cleanly.
            ctrl.apply_event(MenuInputEvent::SetOptionRatio {
                key: "mouseSensitivity".into(),
                ratio: 0.0,
            });
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 0.1);
            let at_min = row_for(&ctrl);
            assert_eq!(at_min.value_text, "0.1");
            assert_eq!(at_min.ratio, 0.0);
            assert!(ctrl.settings.mouse_scale() < 0.2);

            // Stepping up and back down moves in exact 0.1 increments.
            ctrl.apply_event(MenuInputEvent::StepOption {
                key: "mouseSensitivity".into(),
                dir: 1,
            });
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 0.2);
            assert_eq!(row_for(&ctrl).value_text, "0.2");

            ctrl.apply_event(MenuInputEvent::StepOption {
                key: "mouseSensitivity".into(),
                dir: -1,
            });
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 0.1);
            assert_eq!(row_for(&ctrl).value_text, "0.1");

            // Extra left step clamps cleanly at 0.1; right edge still reaches 10.0.
            ctrl.apply_event(MenuInputEvent::StepOption {
                key: "mouseSensitivity".into(),
                dir: -1,
            });
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 0.1);

            ctrl.apply_event(MenuInputEvent::SetOptionRatio {
                key: "mouseSensitivity".into(),
                ratio: 1.0,
            });
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 10.0);
            assert_eq!(row_for(&ctrl).value_text, "10.0");
            assert_eq!(row_for(&ctrl).ratio, 1.0);

            // Vehicle (and Jedi/Turret in BF2) display the same 0.1 value.
            ctrl.apply_event(MenuInputEvent::SetOptionRatio {
                key: "mouseSensitivity".into(),
                ratio: 0.0,
            });
            let tabs: &[&str] = match family {
                GameFamily::Swbf1 => &["infantry", "vehicle"],
                GameFamily::Swbf2 => &["infantry", "vehicle", "jedi", "turret"],
            };
            for &tab in tabs {
                ctrl.apply_event(MenuInputEvent::Action(WidgetAction::SelectTab(tab.into())));
                let shown = row_for(&ctrl);
                assert_eq!(shown.value_text, "0.1", "{family:?} in_battle={in_battle} tab={tab}");
                assert_eq!(shown.ratio, 0.0, "{family:?} in_battle={in_battle} tab={tab}");
            }

            // Reset restores the 5.0 default.
            ctrl.apply_event(MenuInputEvent::Action(WidgetAction::ResetPage("controls".into())));
            assert_eq!(ctrl.settings.get_f64("mouseSensitivity"), 5.0);
            assert_eq!(row_for(&ctrl).value_text, "5.0");
        }
    }



    #[test]
    fn fullscreen_toggles_live_in_the_menu_and_both_paused_battles() {
        for family in [None, Some(GameFamily::Swbf1), Some(GameFamily::Swbf2)] {
            let context = OptionsContext { in_battle: family.is_some(), battle_family: family, ..Default::default() };
            let mut ctrl = OptionsController::new(Settings::new(), context);
            ctrl.settings.set("performancePreset", "balanced");
            ctrl.open_page("video");
            let row = |ctrl: &OptionsController, key: &str| {
                let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
                opts.items.iter().find(|item| item.id == key).unwrap().clone()
            };
            let fullscreen = row(&ctrl, "fullscreen");
            assert_eq!(fullscreen.kind, OptionKind::Toggle);
            assert_eq!(fullscreen.value_text, "ON");
            assert!(fullscreen.note.contains("F11"));
            ctrl.on_key_down("ArrowDown", false);
            ctrl.on_key_down("ArrowDown", false);
            ctrl.on_key_down("Enter", false);
            assert_eq!(row(&ctrl, "fullscreen").value_text, "OFF");
            assert!(row(&ctrl, "displayMode").disabled);
            assert_eq!(row(&ctrl, "displayMode").value_text, "WINDOWED");
            ctrl.apply_event(MenuInputEvent::StepOption { key: "displayMode".into(), dir: 1 });
            assert!(ctrl.display_trial.is_none());
            ctrl.on_key_down("ArrowRight", false);
            assert_eq!(row(&ctrl, "fullscreen").value_text, "ON");
            assert!(!row(&ctrl, "displayMode").disabled);
            assert_eq!(ctrl.settings.get_string("performancePreset"), "balanced");
            assert!(ctrl.display_trial.is_none());
        }
    }

    #[test]
    fn the_monitor_is_chosen_in_fullscreen_and_saved_by_name() {
        crate::options::set_monitors(&[("HDMI-1".into(), "HDMI-1 2560x1440 60 HZ".into()), ("DP-8".into(), "DP-8 2560x1440 144 HZ".into())]);
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.open_page("video");
        let step = |ctrl: &mut OptionsController, dir| ctrl.apply_event(MenuInputEvent::StepOption { key: "monitor".into(), dir });
        let shown = |ctrl: &OptionsController| {
            let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
            opts.items.iter().find(|item| item.id == "monitor").unwrap().value_text.clone()
        };
        assert_eq!(shown(&ctrl), "AUTOMATIC");
        assert!(!ctrl.settings.to_desktop_snapshot().values.contains_key("monitor"), "an untouched profile keeps its bytes");
        // A monitor that is off or on another input: without an answer the old choice comes back.
        step(&mut ctrl, -1);
        assert_eq!(ctrl.settings.get_string("monitor"), "DP-8");
        assert_eq!(ctrl.stack.top().unwrap().id, "confirm");
        assert!(ctrl.tick_display_trial(DISPLAY_TRIAL_SECONDS));
        assert_eq!(shown(&ctrl), "AUTOMATIC");
        step(&mut ctrl, -1);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::Named("yes".into())));
        assert!(ctrl.display_trial.is_none());
        assert_eq!(shown(&ctrl), "DP-8 2560x1440 144 HZ");
        assert_eq!(ctrl.settings.to_desktop_snapshot().values["monitor"], "DP-8");
        // Not plugged in: the desktop picks, and the choice stays for its return.
        ctrl.settings.set("monitor", "DP-9");
        ctrl.refresh_active_screen();
        assert_eq!(shown(&ctrl), "AUTOMATIC");
        assert_eq!(ctrl.settings.get_string("monitor"), "DP-9");
        ctrl.settings.set("fullscreen", false);
        step(&mut ctrl, 1);
        assert_eq!(ctrl.settings.get_string("monitor"), "DP-9", "a window is placed by the desktop");
        ctrl.refresh_active_screen();
        assert_eq!(shown(&ctrl), "WINDOWED");
    }

    #[test]
    fn a_new_resolution_goes_back_unless_the_player_keeps_it() {
        crate::options::set_display_modes(&[(1920, 1080), (1280, 720)], (1920, 1080));
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.open_page("video");
        // The default names the display's own size; what is saved does not change.
        let shown = |ctrl: &OptionsController| {
            let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
            let row = opts.items.iter().find(|item| item.id == "displayMode").unwrap();
            (row.value_text.clone(), row.note.clone())
        };
        assert_eq!(ctrl.settings.get_string("displayMode"), "desktop");
        assert!(shown(&ctrl).1.starts_with("AUTOMATIC USES"));
        for (size, label) in [
            (None, "AUTOMATIC"),
            (Some([1920, 1080]), "AUTOMATIC (1920x1080)"),
            // Undocked: the window's new size, without the list of modes being read again.
            (Some([1280, 800]), "AUTOMATIC (1280x800)"),
        ] {
            ctrl.context.viewport = size;
            ctrl.refresh_active_screen();
            assert_eq!(shown(&ctrl).0, label);
        }
        // A mode saved on another display runs as AUTOMATIC here and stays saved.
        ctrl.settings.set("displayMode", "2560x1440");
        ctrl.refresh_active_screen();
        assert_eq!(shown(&ctrl).0, "AUTOMATIC (1280x800)");
        assert!(shown(&ctrl).1.starts_with("AUTOMATIC USES"));
        assert_eq!(ctrl.settings.get_string("displayMode"), "2560x1440");
        ctrl.settings.set("displayMode", "desktop");
        ctrl.settings.set("fullscreen", false);
        ctrl.refresh_active_screen();
        assert_eq!(shown(&ctrl).0, "WINDOWED");
        assert!(!shown(&ctrl).1.contains("AUTOMATIC"));
        ctrl.settings.set("fullscreen", true);
        ctrl.refresh_active_screen();
        ctrl.apply_event(MenuInputEvent::StepOption { key: "displayMode".into(), dir: 1 });
        assert_eq!(ctrl.settings.get_string("displayMode"), "1920x1080");
        assert_eq!(ctrl.stack.top().unwrap().id, "confirm");
        assert!(ctrl.tick_display_trial(1.0));
        assert!(ctrl.tick_display_trial(DISPLAY_TRIAL_SECONDS));
        assert_eq!(ctrl.settings.get_string("displayMode"), "desktop");
        assert_eq!(ctrl.stack.top().unwrap().id, "options-video");
        // YES keeps it.
        ctrl.apply_event(MenuInputEvent::StepOption { key: "displayMode".into(), dir: -1 });
        assert_eq!(ctrl.settings.get_string("displayMode"), "1280x720");
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::Named("yes".into())));
        assert!(ctrl.display_trial.is_none() && !ctrl.tick_display_trial(DISPLAY_TRIAL_SECONDS));
        assert_eq!(ctrl.settings.get_string("displayMode"), "1280x720");
        assert_eq!(ctrl.stack.top().unwrap().id, "options-video");
        crate::options::set_display_modes(&[(1920, 1080), (1280, 720), (1280, 960)], (1920, 1080));
        let spec = crate::options::option_entry("displayMode").unwrap();
        let labels: Vec<_> = crate::options::choices_of(spec).iter().map(|c| c.label).collect();
        assert_eq!(labels, ["AUTOMATIC", "1920x1080", "1280x720", "1280x960 4:3"]);

        // Leaving fullscreen via F11 while trying a mode keeps the last confirmed
        // choice and returns focus to the toggle above the now-disabled resolution.
        for _ in 0..4 {
            ctrl.on_key_down("ArrowDown", false);
        }
        ctrl.on_key_down("ArrowRight", false);
        assert!(ctrl.display_trial.is_some());
        ctrl.settings.set("fullscreen", false);
        ctrl.cancel_display_trial();
        assert!(ctrl.display_trial.is_none());
        assert_eq!(ctrl.settings.get_string("displayMode"), "1280x720");
        let Some(Widget::Options(opts)) = ctrl.stack.top().unwrap().widget("rows") else { panic!() };
        assert_eq!(opts.items[opts.selected].id, "fullscreen");
        assert_eq!(opts.items[opts.selected].value_text, "OFF");
    }

    #[test]
    fn options_root_swallows_backspace_but_escape_and_back_button_leave() {
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.on_key_down("Backspace", false);
        assert_eq!(ctrl.stack.top().unwrap().id, "options");
        ctrl.open_page("game");
        ctrl.on_key_down("Backspace", false);
        assert_eq!(ctrl.stack.top().unwrap().id, "options-game");
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().unwrap().id, "options");
        ctrl.on_key_down("Escape", false);
        assert!(ctrl.stack.is_empty());
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::Back));
        assert!(ctrl.stack.is_empty());
    }

    #[test]
    fn credits_is_modal_and_back_preserves_the_options_hub() {
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.stack.update(2.);
        ctrl.apply_event(MenuInputEvent::Action(WidgetAction::Named(
            "credits".into(),
        )));
        assert!(ctrl.stack.top().unwrap().modal);
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().unwrap().id, "options");
        assert_eq!(ctrl.stack.top().unwrap().elapsed, 2.);
    }

    // Down from the last row of an options page lands on RESET TO DEFAULTS, Down again
    // wraps to the first row, and Up from the first row goes back to RESET.
    #[test]
    fn down_from_the_last_row_stops_on_reset_then_wraps() {
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        ctrl.open_page("video");
        let count = match ctrl.stack.top().unwrap().widget("rows") {
            Some(Widget::Options(o)) => o.items.iter().filter(|i| !i.hidden).count(),
            _ => 0,
        };
        assert!(count > 10);
        if let Some(Widget::Options(o)) = ctrl.stack.top_mut().unwrap().widget_mut("rows") {
            o.shown = 13;
        }
        let state = |ctrl: &OptionsController| {
            let top = ctrl.stack.top().unwrap();
            let selected = match top.widget("rows") { Some(Widget::Options(o)) => o.selected, _ => 99 };
            let on_reset = matches!(top.focused_widget(), Some(Widget::Button(b)) if b.place == "middle");
            (selected, on_reset)
        };
        for _ in 0..count - 1 {
            ctrl.on_key_down("ArrowDown", false);
        }
        assert_eq!(state(&ctrl), (count - 1, false), "on the last row");
        ctrl.on_key_down("ArrowDown", false);
        assert!(state(&ctrl).1, "next Down stops on RESET TO DEFAULTS");
        ctrl.on_key_down("ArrowDown", false);
        assert_eq!(state(&ctrl), (0, false), "then wraps to the first row");
        ctrl.on_key_down("ArrowUp", false);
        assert!(state(&ctrl).1, "Up from the first row goes to RESET");
        ctrl.on_key_down("ArrowUp", false);
        assert_eq!(state(&ctrl), (count - 1, false), "and Up again to the last row");
    }

    #[test]
    fn online_options_change_independently_and_reset_without_opening_the_browser() {
        let mut ctrl = OptionsController::new(Settings::new(), OptionsContext::default());
        let Some(Widget::Rows(hub)) = ctrl.stack.top().unwrap().widget("options") else {
            panic!("options hub missing");
        };
        let action = hub.visible_rows().find(|r| r.id == "online").unwrap().action.clone().unwrap();
        ctrl.apply_event(MenuInputEvent::Action(action));
        assert!(ctrl.last_named_action.is_none());
        assert_eq!(ctrl.stack.top().unwrap().id, "options-online");
        let rows = |controller: &OptionsController| {
            let Some(Widget::Options(list)) = controller.stack.top().unwrap().widget("rows") else {
                panic!("options rows missing");
            };
            list.items.clone()
        };
        let initial = rows(&ctrl);
        assert_eq!(initial[0].value_text, "STANDARD");
        assert!(initial[0].note.contains("REVEAL YOUR IP"));
        assert_eq!(initial[1].value_text, "OFF");
        ctrl.on_key_down("ArrowRight", false);
        assert_eq!(rows(&ctrl)[0].value_text, "PRIVATE");
        ctrl.on_key_down("Enter", false);
        assert_eq!(rows(&ctrl)[0].value_text, "DISABLED");
        ctrl.on_key_down("ArrowLeft", false);
        ctrl.on_key_down("ArrowDown", false);
        ctrl.on_key_down("Enter", false);
        let changed = rows(&ctrl);
        assert_eq!(changed[0].value_text, "PRIVATE");
        assert_eq!(changed[1].value_text, "ON");
        assert!(changed[1].note.contains("DIRECT-ONLY"));
        ctrl.apply_event(MenuInputEvent::Action(changed[2].action.clone().unwrap()));
        assert_eq!(rows(&ctrl)[0].value_text, "STANDARD");
        assert_eq!(rows(&ctrl)[1].value_text, "OFF");
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().unwrap().id, "options");

        let paused = OptionsContext { in_battle: true, ..OptionsContext::default() };
        let mut ctrl = OptionsController::new(Settings::new(), paused);
        ctrl.open_page("online");
        assert_eq!(ctrl.stack.top().unwrap().id, "options");
    }

    // The cockpit row moves a flying camera, and VIEWPOINT then shows the camera's view, not the one it opened with.
    #[test]
    fn the_viewpoint_row_follows_the_battle_camera() {
        let ctx = OptionsContext { in_battle: true, viewpoint: Some(false), ..Default::default() };
        let mut ctrl = OptionsController::new(Settings::new(), ctx);
        ctrl.open_page("game");
        let shown = |ctrl: &OptionsController| match ctrl.stack.top().and_then(|top| top.widget("rows")) {
            Some(Widget::Options(rows)) => rows.items[0].value_text.clone(),
            _ => panic!("no rows"),
        };
        assert_eq!(shown(&ctrl), "3RD PERSON");
        ctrl.show_viewpoint(true);
        assert_eq!((shown(&ctrl), ctrl.context.viewpoint), ("1ST PERSON".to_string(), Some(true)));
    }

    // Verifies that all four option sub-pages build with expected row counts and navigate back with Escape.
    #[test]
    fn option_pages_build_and_navigate_all_four_pages() -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::new();
        let ctx = OptionsContext::default();
        let mut ctrl = OptionsController::new(settings, ctx);

        assert_eq!(ctrl.stack.top().ok_or("missing options top")?.id, "options");

        // Open GAME OPTIONS
        ctrl.open_page("game");
        let top = ctrl.stack.top().ok_or("missing options-game top")?;
        assert_eq!(top.id, "options-game");
        if let Some(Widget::Options(opts)) = top.widget("rows") {
            // 11 game options + 1 RESET TO DEFAULTS row = 12 rows
            assert_eq!(opts.items.len(), 12);
            assert_eq!(opts.items[0].id, "flightFirstPerson");
            assert_eq!(opts.items[11].id, "reset");
        } else {
            return Err("expected Options widget on gamePage".into());
        }
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().ok_or("missing options top")?.id, "options");

        // Open VIDEO OPTIONS and verify the front-end rendering rows.
        ctrl.open_page("video");
        let top = ctrl.stack.top().ok_or("missing options-video top")?;
        assert_eq!(top.id, "options-video");
        if let Some(Widget::Options(opts)) = top.widget("rows") {
            assert_eq!(opts.items.len(), 48);
            assert!(opts.items.windows(2).any(|w| w[0].id == "rainEffects" && w[1].id == "lightningFlashes"));
            assert_eq!(opts.items[0].id, "performancePreset");
            assert_eq!(opts.items[1].id, "renderer");
            assert_eq!(opts.items[2].id, "fullscreen");
            assert_eq!(opts.items[3].id, "monitor");
            assert_eq!(opts.items[4].id, "displayMode");
            assert_eq!(opts.items[5].id, "interfaceScale");
            assert_eq!(opts.items[6].id, "brightness");
            assert_eq!(opts.items[7].id, "contrast");
            assert_eq!(opts.items[8].id, "fieldOfView");
            assert_eq!(opts.items[12].id, FIELD_OF_VIEW_RESET);
            assert!(opts.items.windows(2).any(|w| w[0].id == "bloom" && w[1].id == "bloomSwbf2"));
            assert!(!opts.items.iter().any(|row| matches!(&*row.id, "exhaustEffects" | "rocketEffects" | "saberEffects")));
            assert_eq!(opts.items[44].id, "footCamera");
            assert_eq!(opts.items[45].id, "deathCamera");
            assert_eq!(opts.items[46].id, "reticleEffects");
        } else {
            return Err("expected Options widget on videoPage".into());
        }
        // Pressing `Escape` pops `options-video` and returns to `options`.
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().ok_or("missing options top")?.id, "options");

        // Open AUDIO OPTIONS and verify all 12 audio rows (`masterVolume`..`enhanceModAudio`).
        ctrl.open_page("audio");
        let top = ctrl.stack.top().ok_or("missing options-audio top")?;
        assert_eq!(top.id, "options-audio");
        if let Some(Widget::Options(opts)) = top.widget("rows") {
            // 12 audio options when `has_audio_panel` is false.
            assert_eq!(opts.items.len(), 12);
            assert_eq!(opts.items[0].id, "masterVolume");
            assert_eq!(opts.items[10].id, "audioClarity");
            assert_eq!(opts.items[11].id, "enhanceModAudio");
        } else {
            return Err("expected Options widget on audioPage".into());
        }
        // Pressing `Escape` pops `options-audio` and returns to `options`.
        ctrl.on_key_down("Escape", false);
        assert_eq!(ctrl.stack.top().ok_or("missing options top")?.id, "options");

        // Open CONTROL OPTIONS and verify the bindings list is populated.
        ctrl.open_page("controls");
        let top = ctrl.stack.top().ok_or("missing options-controls top")?;
        assert_eq!(top.id, "options-controls");
        // Default tab is `infantry`, which populates the two-column bindings list widget.
        if let Some(Widget::List(list)) = top.widget("bindings") {
            assert!(!list.rows.is_empty());
        } else {
            return Err("expected bindings list on controlsPage".into());
        }
        Ok(())
    }

    #[test]
    fn options_menu_includes_game_content_on_frontend_and_hides_it_in_battle() {
        let ctx = OptionsContext {
            has_content: true,
            ..OptionsContext::default()
        };
        let screen = options_menu(&ctx);
        let Some(Widget::Rows(rows)) = screen.widget("options") else {
            panic!("expected options rows");
        };
        let row = rows
            .rows
            .iter()
            .find(|r| r.id == "content")
            .expect("GAME CONTENT row present on front-end");
        assert!(!row.hidden);
        assert_eq!(row.label, "GAME CONTENT");
        assert_eq!(row.action, Some(WidgetAction::Named("content".to_string())));

        let battle_ctx = OptionsContext {
            in_battle: true,
            has_content: false,
            ..OptionsContext::default()
        };
        let battle_screen = options_menu(&battle_ctx);
        let Some(Widget::Rows(brows)) = battle_screen.widget("options") else {
            panic!("expected battle options rows");
        };
        let brow = brows.rows.iter().find(|r| r.id == "content").unwrap();
        assert!(brow.hidden);
    }
}
