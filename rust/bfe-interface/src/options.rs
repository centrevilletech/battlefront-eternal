//! Option pages, schema, notes, and row builders.

use crate::settings::{
    SettingValue, Settings, MOUSE_SENSITIVITY_RANGE, MOUSE_SENSITIVITY_STEP, PERFORMANCE_PRESETS,
    PICTURE_RANGE, VR_HUD_RANGE,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

mod upscaling;
pub use upscaling::{set_available_upscalers, DeviceUpscaler};

/// Option page descriptor (`PAGES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageDef {
    /// Internal page identifier (`"game"`, `"video"`, `"audio"`, or `"controls"`).
    pub id: &'static str,
    /// Fallback uppercase English page title.
    pub title: &'static str,
    /// Localization string key looked up in `common.json` (`strings`).
    pub title_key: &'static str,
}

/// The option sub-pages (`PAGES`).
pub const PAGES: [PageDef; 5] = [
    // Gameplay rules, bot difficulty/mode/size, HUD stats line, and 60 Hz simulation rate.
    PageDef {
        id: "game",
        title: "GAME OPTIONS",
        title_key: "ifs.GameOpt.title",
    },
    // Rendering preset, frame pacing, upscaling, shadows, water, terrain, and visual effects.
    PageDef {
        id: "video",
        title: "VIDEO OPTIONS",
        title_key: "ifs.VideoOpt.title",
    },
    // Master/category volume sliders and sound stage/output/dynamics settings.
    PageDef {
        id: "audio",
        title: "AUDIO OPTIONS",
        title_key: "ifs.SoundOpt.title",
    },
    // Mouse/starfighter sensitivity, Y-axis inversion, and key binding tables.
    PageDef {
        id: "controls",
        title: "CONTROL OPTIONS",
        title_key: "ifs.GameOpt.pc_optionstitle",
    },
    PageDef {
        id: "online",
        title: "ONLINE OPTIONS",
        title_key: "ifs.onlineopt.title",
    },
];

/// Widget control kind for an entry in [`OPTIONS`] (`kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    /// Multi-value selector cycled with Left/Right arrows or mouse clicks (`"choice"`).
    Choice,
    /// Boolean two-state selector (`"toggle"`, displaying `OFF`/`ON` or `NO`/`YES`).
    Toggle,
    /// Numeric range bar stepped with arrows or dragged with the mouse (`"slider"`).
    Slider,
    /// Non-interactive informational or externally edited setting (`"fixed"`).
    Fixed,
    /// Clickable command row such as `RESET TO DEFAULTS` or `SPEAKER TEST` (`"action"`).
    Action,
}

impl OptionKind {
    /// Returns the `src/menus/options.js` string identifier (`"choice"`, `"toggle"`, `"slider"`, `"fixed"`, `"action"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Choice => "choice",
            Self::Toggle => "toggle",
            Self::Slider => "slider",
            Self::Fixed => "fixed",
            Self::Action => "action",
        }
    }
}

/// When an option change takes effect (`apply`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyMode {
    /// Applies immediately (`"live"`).
    Live,
    /// Applies on the next map load (`"map"`).
    Map,
    /// Applies on the next battle / mission restart (`"battle"`).
    Battle,
    /// The window and its graphics device are created at game startup.
    Restart,
    /// Fixed constant that does not change (`"fixed"`).
    Fixed,
}

impl ApplyMode {
    /// Returns the timing identifier for this setting.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Map => "map",
            Self::Battle => "battle",
            Self::Restart => "restart",
            Self::Fixed => "fixed",
        }
    }
}

/// Value stored in a [`ChoiceItem`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceVal {
    /// String setting value (used by most `choice` options).
    Text(&'static str),
    /// Integer setting value (used by `anisotropy`: `1`, `2`, `4`, `8`, `16`).
    Int(i64),
}

impl ChoiceVal {
    /// Converts this choice literal into a [`SettingValue`].
    #[inline]
    pub fn to_setting_value(self) -> SettingValue {
        match self {
            Self::Text(s) => SettingValue::Text(s.to_string()),
            Self::Int(i) => SettingValue::Int(i),
        }
    }

    /// Returns true if `val` matches this choice literal (comparing `Int` and whole `Number` values).
    #[inline]
    pub fn matches(self, val: &SettingValue) -> bool {
        match (self, val) {
            (Self::Text(a), SettingValue::Text(b)) => a == b,
            (Self::Int(a), SettingValue::Int(b)) => a == *b,
            (Self::Int(a), SettingValue::Number(b)) => (a as f64 - *b).abs() <= 1e-9,
            _ => false,
        }
    }
}

/// One selectable value in a `Choice` option (`choices`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChoiceItem {
    /// Stored setting value when this choice is selected.
    pub value: ChoiceVal,
    /// Fallback uppercase English label displayed for this choice.
    pub label: &'static str,
    /// Optional localization key in `common.json` (`strings`).
    pub label_key: Option<&'static str>,
}

impl ChoiceItem {
    /// Constructs a string choice item without a localization key.
    const fn s(value: &'static str, label: &'static str) -> Self {
        Self {
            value: ChoiceVal::Text(value),
            label,
            label_key: None,
        }
    }

    /// Constructs a string choice item with a `common.json` localization key.
    const fn sk(value: &'static str, label: &'static str, label_key: &'static str) -> Self {
        Self {
            value: ChoiceVal::Text(value),
            label,
            label_key: Some(label_key),
        }
    }

    /// Constructs an integer choice item without a localization key.
    const fn i(value: i64, label: &'static str) -> Self {
        Self {
            value: ChoiceVal::Int(value),
            label,
            label_key: None,
        }
    }
}

/// Numeric formatting style for a `Slider` option (`format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderFormat {
    /// `format: percent` -> `"{round(v * 100)}%"`.
    Percent,
    /// `format: (v) => "${v.toFixed(2)}X"`.
    ScaleX,
    /// `format: (v) => v.toFixed(1)`.
    OneDecimal,
    /// Whole degrees (`81`).
    Degrees,
}

impl SliderFormat {
    /// Formats a slider value `v` according to `src/menus/options.js`.
    pub fn format(self, v: f64) -> String {
        match self {
            Self::Percent => format!("{}%", (v * 100.0).round() as i64),
            Self::ScaleX => format!("{v:.2}X"),
            Self::OneDecimal => format!("{v:.1}"),
            Self::Degrees => format!("{v:.0}"),
        }
    }
}

/// Schema specification for one entry in [`OPTIONS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OptionSpec {
    /// Setting key in [`crate::settings::DEFAULTS`].
    pub key: &'static str,
    /// Owning sub-page id (`"game"`, `"video"`, `"audio"`, or `"controls"`).
    pub page: &'static str,
    /// Fallback uppercase English label shown on the left side of the row.
    pub label: &'static str,
    /// Optional localization key in `common.json` (`strings`).
    pub label_key: Option<&'static str>,
    /// Interactive control kind (`Choice`, `Toggle`, `Slider`, `Fixed`, `Action`).
    pub kind: OptionKind,
    /// When changes to this setting take effect (`Live`, `Map`, `Battle`, `Fixed`).
    pub apply: ApplyMode,
    /// Optional URL query parameter name that overrides this setting for a single session.
    pub url: Option<&'static str>,
    /// Allowed choice items when `kind == OptionKind::Choice`.
    pub choices: &'static [ChoiceItem],
    /// Fallback `[false_label, true_label]` strings when `kind == OptionKind::Toggle`.
    pub toggle_labels: [&'static str; 2],
    /// Optional `[false_key, true_key]` localization keys for toggle labels.
    pub toggle_label_keys: [Option<&'static str>; 2],
    /// Minimum slider value when `kind == OptionKind::Slider`.
    pub min: f64,
    /// Maximum slider value when `kind == OptionKind::Slider`.
    pub max: f64,
    /// Discrete arrow-key step increment when `kind == OptionKind::Slider`.
    pub step: f64,
    /// Display formatting rule for slider values.
    pub format: SliderFormat,
    /// Optional static display string for `OptionKind::Fixed` rows (such as `"60 HZ"`).
    pub display: Option<&'static str>,
}

/// Empty choice slice used by non-`Choice` option specs.
const CHOICES_EMPTY: [ChoiceItem; 0] = [];

/// `CLASSIC` (`[["classic", "CLASSIC"], ["enhanced", "ENHANCED"]]`).
///
/// Used by visual effect options (`environmentEffects`, `oceanEffects`, `rainEffects`,
/// `boltEffects`, `arcCasterEffects`, `sniperEffects`, `jetpackEffects`, `droidekaEffects`,
/// `destructionEffects`, `footCamera`, `deathCamera`).
const CHOICES_CLASSIC: [ChoiceItem; 2] = [
    // 2004 Battlefront visual representation.
    ChoiceItem::s("classic", "CLASSIC"),
    // Rebuilt shader/particle visual representation.
    ChoiceItem::s("enhanced", "ENHANCED"),
];

/// `ORIGINAL` (`[["original", "CLASSIC"], ["enhanced", "ENHANCED"]]`).
///
/// Used by `terrainDetail` and `treeDetail`, whose classic setting value is `"original"`.
const CHOICES_ORIGINAL: [ChoiceItem; 2] = [
    // Original 2004 terrain/foliage detail (`"original"` displayed as `"CLASSIC"`).
    ChoiceItem::s("original", "CLASSIC"),
    // Enhanced slope shading and foliage detail (`"enhanced"`).
    ChoiceItem::s("enhanced", "ENHANCED"),
];

/// Bot difficulty choices (`aiDifficulty`).
const CHOICES_DIFFICULTY: [ChoiceItem; 3] = [
    // Easy difficulty (`ifs.difficulty.easy`).
    ChoiceItem::sk("easy", "EASY", "ifs.difficulty.easy"),
    // Default balanced difficulty (`"medium"` -> `"NORMAL"`).
    ChoiceItem::s("medium", "NORMAL"),
    // Highest bot difficulty (`"hard"` -> `"ELITE"`).
    ChoiceItem::s("hard", "ELITE"),
];

/// Battle bot mode choices (`aiMode`).
const CHOICES_AI_MODE: [ChoiceItem; 3] = [
    // No autonomous bot combat (`"off"`).
    ChoiceItem::sk("off", "OFF", "common.off"),
    // Recovered 2004 bot behavior (`"classic"`).
    ChoiceItem::s("classic", "CLASSIC"),
    // Rebalanced objective focus and fairer aim (`"enhanced"`).
    ChoiceItem::s("enhanced", "ENHANCED"),
];

/// Single-player team unit count scale choices (`battleSize`).
const CHOICES_BATTLE_SIZE: [ChoiceItem; 3] = [
    // Full 2004 unit count (scale `1.0`, up to 32 per team).
    ChoiceItem::s("full", "FULL"),
    // Reduced 3/4 unit count (`"large"` displayed as `"REDUCED"`).
    ChoiceItem::s("large", "REDUCED"),
    // Half unit count for older CPUs (`"small"`).
    ChoiceItem::s("small", "SMALL"),
];

/// Rendering quality preset choices (`performancePreset`).
const CHOICES_PERFORMANCE_PRESET: [ChoiceItem; 5] = [
    // Selected automatically whenever an individual `PRESET_KEYS` setting is customized.
    ChoiceItem::s("custom", "CUSTOM"),
    // Half-resolution preset for legacy integrated GPUs (`"minimum"`).
    ChoiceItem::s("minimum", "MINIMUM"),
    // 0.75x scale + fast FXAA preset for older PCs (`"performance"`).
    ChoiceItem::s("performance", "PERFORMANCE"),
    // 1.0x temporal + medium shadows preset (`"balanced"`).
    ChoiceItem::s("balanced", "BALANCED"),
    // High-quality 4x MSAA + high shadows preset (`"quality"`).
    ChoiceItem::s("quality", "HIGH QUALITY"),
];

// OpenGL is the default and the only renderer a profile gets without the
// player choosing another. Every wgpu choice is opt-in and says in its own
// name that it is experimental, here and in the notes and questions that
// repeat the name.
const CHOICES_RENDERER: &[ChoiceItem] = &[
    ChoiceItem::s("opengl", "OPENGL"),
    #[cfg(target_os = "macos")]
    ChoiceItem::s("modern", "WGPU METAL (EXPERIMENTAL)"),
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    ChoiceItem::s("modern", "WGPU VULKAN (EXPERIMENTAL)"),
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    ChoiceItem::s("openxr", "WGPU VR (EXPERIMENTAL)"),
];

// The saved preference can differ from the running device after a change,
// a startup fallback or a headset disconnect. Only the window host updates
// these display facts. Neither publishes any device state to other threads.
// One index into the Cartesian product of requested and active choices.
// Zero is the normal OpenGL session even on a build without VR.
static RENDERER_SESSION: AtomicUsize = AtomicUsize::new(0);

fn renderer_index(id: &str) -> usize {
    CHOICES_RENDERER
        .iter()
        .position(|choice| matches!(choice.value, ChoiceVal::Text(value) if value == id))
        .unwrap_or(0)
}

pub(crate) fn renderer_choice(id: &str) -> ChoiceItem {
    CHOICES_RENDERER[renderer_index(id)]
}

/// Report the renderer that is actually presenting the game.
pub fn set_active_renderer(id: &str) {
    set_renderer_session(id, id);
}

/// Preserve the backend that actually tried to start. The profile may
/// contain a different selection after a command-line override or an edit.
pub fn set_renderer_session(requested: &str, active: &str) {
    let index = renderer_index(requested) * CHOICES_RENDERER.len() + renderer_index(active);
    RENDERER_SESSION.store(index, Ordering::Relaxed);
}

fn renderer_session() -> (ChoiceItem, ChoiceItem) {
    let index = RENDERER_SESSION.load(Ordering::Relaxed);
    let count = CHOICES_RENDERER.len();
    (CHOICES_RENDERER[index / count], CHOICES_RENDERER[index % count])
}

/// Renderer in use this frame, independent of the next-launch preference.
pub fn active_renderer_id() -> &'static str {
    match renderer_session().1.value {
        ChoiceVal::Text(id) => id,
        ChoiceVal::Int(_) => unreachable!("renderer choices are text"),
    }
}

/// Full-screen display resolution choices (`displayMode`): AUTOMATIC (the display's own mode), then the monitor's modes as
/// the host lists them at run time ([`set_display_modes`]), as the 2004 game's RESOLUTION option offered them.
/// The saved value stays `"desktop"`. The page writes the size it gives beside it.
pub(crate) const AUTOMATIC_MODE: ChoiceItem = ChoiceItem::s("desktop", "AUTOMATIC");
const CHOICES_DISPLAY_MODE: [ChoiceItem; 1] = [AUTOMATIC_MODE];
static DISPLAY_MODES: std::sync::RwLock<Option<&'static [ChoiceItem]>> = std::sync::RwLock::new(None);

/// Installs the monitor's full-screen modes (width, height) as the `displayMode` choices, after AUTOMATIC. A
/// platform that cannot change the display mode lists none. A mode shaped unlike the desktop's (`desktop`)
/// is labelled with its shape ("1280x960 4:3"): the monitor stretches it to the screen. The list lives for the
/// process (a few entries).
pub fn set_display_modes(modes: &[(u32, u32)], desktop: (u32, u32)) {
    let mut items = vec![AUTOMATIC_MODE];
    for &(w, h) in modes {
        let value: &'static str = Box::leak(format!("{w}x{h}").into_boxed_str());
        let label: &'static str = match mode_shape(w, h, desktop) {
            Some(shape) => Box::leak(format!("{w}x{h} {shape}").into_boxed_str()),
            None => value,
        };
        items.push(ChoiceItem { value: ChoiceVal::Text(value), label, label_key: None });
    }
    if let Ok(mut list) = DISPLAY_MODES.write() {
        *list = Some(Box::leak(items.into_boxed_slice()));
    }
}

/// A mode's shape when it differs from the desktop's by more than 1%: "4:3", "5:4", "16:10", "16:9", or w:h.
fn mode_shape(w: u32, h: u32, desktop: (u32, u32)) -> Option<String> {
    if w == 0 || h == 0 || desktop.0 == 0 || desktop.1 == 0 {
        return None;
    }
    let (ratio, own) = (w as f64 / h as f64, desktop.0 as f64 / desktop.1 as f64);
    if (ratio / own - 1.0).abs() <= 0.01 {
        return None;
    }
    let named = [(4.0 / 3.0, "4:3"), (5.0 / 4.0, "5:4"), (16.0 / 10.0, "16:10"), (16.0 / 9.0, "16:9")];
    Some(named.iter().find(|(r, _)| (ratio / r - 1.0).abs() <= 0.01).map_or_else(
        || {
            let g = (1..=h).rev().find(|&d| w.is_multiple_of(d) && h.is_multiple_of(d)).unwrap_or(1);
            format!("{}:{}", w / g, h / g)
        },
        |(_, n)| n.to_string(),
    ))
}

/// Monitors for the full screen (`monitor`): the desktop's own pick, then those the host lists ([`set_monitors`]).
const CHOICES_MONITOR: [ChoiceItem; 1] = [ChoiceItem::s("auto", "AUTOMATIC")];
static MONITORS: std::sync::RwLock<Option<&'static [ChoiceItem]>> = std::sync::RwLock::new(None);

/// Installs the plugged-in monitors (name, label) as the `monitor` choices, after AUTOMATIC. Called once at start.
pub fn set_monitors(monitors: &[(String, String)]) {
    let leak = |text: &str| -> &'static str { Box::leak(text.to_owned().into_boxed_str()) };
    let mut items = CHOICES_MONITOR.to_vec();
    items.extend(monitors.iter().map(|(name, label)| ChoiceItem::s(leak(name), leak(label))));
    if let Ok(mut list) = MONITORS.write() {
        *list = Some(Box::leak(items.into_boxed_slice()));
    }
}

/// Rows that only act on the full screen: a windowed game shows them dimmed.
pub(crate) fn needs_fullscreen(key: &str) -> bool {
    matches!(key, "monitor" | "displayMode")
}

/// Choices available on the current display and graphics device.
pub fn choices_of(spec: &OptionSpec) -> &'static [ChoiceItem] {
    if spec.key == "upscaler" {
        return upscaling::choices();
    }
    if spec.key == "displayMode" {
        if let Some(list) = DISPLAY_MODES.read().ok().and_then(|l| *l) {
            return list;
        }
    }
    if spec.key == "monitor" {
        if let Some(list) = MONITORS.read().ok().and_then(|l| *l) {
            return list;
        }
    }
    spec.choices
}

/// Interface scale choices (`interfaceScale`).
const CHOICES_INTERFACE_SCALE: [ChoiceItem; 7] = [
    ChoiceItem::s("auto", "AUTOMATIC"),
    ChoiceItem::s("0.75", "75%"),
    ChoiceItem::s("1", "100%"),
    ChoiceItem::s("1.25", "125%"),
    ChoiceItem::s("1.5", "150%"),
    ChoiceItem::s("1.75", "175%"),
    ChoiceItem::s("2", "200%"),
];

/// Frame rate cap choices (`frameLimit` / `FPS("DISPLAY")`).
const CHOICES_FRAME_LIMIT: [ChoiceItem; 6] = [
    // Paced to the display's native refresh rate (`"0"` -> `"DISPLAY"`).
    ChoiceItem::s("0", "DISPLAY"),
    ChoiceItem::s("30", "30 FPS"),
    ChoiceItem::s("60", "60 FPS"),
    ChoiceItem::s("120", "120 FPS"),
    ChoiceItem::s("144", "144 FPS"),
    ChoiceItem::s("240", "240 FPS"),
];

/// Adaptive resolution target frame rate choices (`dynamicResolution` / `FPS("OFF")`).
const CHOICES_DYNAMIC_RESOLUTION: [ChoiceItem; 6] = [
    // Adaptive resolution disabled (`"0"` -> `"OFF"`).
    ChoiceItem::s("0", "OFF"),
    ChoiceItem::s("30", "30 FPS"),
    ChoiceItem::s("60", "60 FPS"),
    ChoiceItem::s("120", "120 FPS"),
    ChoiceItem::s("144", "144 FPS"),
    ChoiceItem::s("240", "240 FPS"),
];

/// 3D frame upscaler mode choices (`upscaler`).
const CHOICES_UPSCALER: [ChoiceItem; 4] = [
    // Browser canvas stretch (`"off"`).
    ChoiceItem::s("off", "OFF"),
    // Linear texture stretch keeping the 2D HUD at native resolution (`"bilinear"`).
    ChoiceItem::s("bilinear", "BILINEAR"),
    // Single-pass spatial upscale + sharpening (`"spatial"`).
    ChoiceItem::s("spatial", "SPATIAL"),
    // Multi-frame jittered temporal reconstruction (`"temporal"`).
    ChoiceItem::s("temporal", "TEMPORAL"),
];

/// Display and cycle from the running fallback without rewriting a profile.
fn row_value(spec: &OptionSpec, settings: &Settings) -> SettingValue {
    let value = settings.get(spec.key);
    if spec.key == "upscaler" {
        if let Some(active) = value.as_str().and_then(DeviceUpscaler::from_id).and_then(DeviceUpscaler::fallback) {
            return SettingValue::from(active);
        }
    }
    value
}

/// Edge antialiasing choices (`antialiasing`).
const CHOICES_ANTIALIASING: [ChoiceItem; 6] = [
    ChoiceItem::s("off", "OFF"),
    // FXAA 3.11 console path for older GPUs (`"fxaa-fast"`).
    ChoiceItem::s("fxaa-fast", "FXAA (FAST)"),
    // Full FXAA 3.11 quality path (`"fxaa"`).
    ChoiceItem::s("fxaa", "FXAA"),
    // Hardware multisampling + FXAA (`"2x"`, `"4x"`, `"8x"`).
    ChoiceItem::s("2x", "2X MSAA"),
    ChoiceItem::s("4x", "4X MSAA"),
    ChoiceItem::s("8x", "8X MSAA"),
];

/// Cascaded shadow map quality choices (`shadows`).
const CHOICES_SHADOWS: [ChoiceItem; 5] = [
    ChoiceItem::s("off", "OFF"),
    ChoiceItem::s("low", "LOW"),
    ChoiceItem::s("medium", "MEDIUM"),
    ChoiceItem::s("high", "HIGH"),
    ChoiceItem::s("ultra", "ULTRA"),
];

const CHOICES_OCCLUSION: [ChoiceItem; 4] = [
    ChoiceItem::s("map", "MAP DEFAULT"),
    ChoiceItem::s("low", "LOW"),
    ChoiceItem::s("high", "HIGH"),
    ChoiceItem::s("off", "OFF"),
];

/// Texture filtering anisotropy choices (`anisotropy`).
const CHOICES_ANISOTROPY: [ChoiceItem; 5] = [
    // Isotropic mipmapped trilinear filtering (`1`).
    ChoiceItem::i(1, "TRILINEAR"),
    ChoiceItem::i(2, "2X ANISOTROPIC"),
    ChoiceItem::i(4, "4X ANISOTROPIC"),
    ChoiceItem::i(8, "8X ANISOTROPIC"),
    ChoiceItem::i(16, "16X ANISOTROPIC"),
];

/// Water reflection quality choices (`waterQuality`).
const CHOICES_WATER_QUALITY: [ChoiceItem; 3] = [
    // Original 2004 water without scene reflections (`"low"`).
    ChoiceItem::s("low", "LOW"),
    // Half-resolution screen-space reflections (`"high"`).
    ChoiceItem::s("high", "HIGH"),
    // Full-resolution planar reflections (`"ultra"`).
    ChoiceItem::s("ultra", "ULTRA"),
];

/// Near-scene full-detail view distance multiplier choices (`viewDistance`).
const CHOICES_VIEW_DISTANCE: [ChoiceItem; 4] = [
    // The 2004 game's shortest near-scene range (`"short"`): the cheapest.
    ChoiceItem::s("short", "SHORT"),
    // Map's native 2004 near-scene range (`"original"`).
    ChoiceItem::s("original", "ORIGINAL"),
    // Twice the map's near-scene range (`"far"`).
    ChoiceItem::s("far", "FAR (2X)"),
    // Four times the map's near-scene range (`"max"`).
    ChoiceItem::s("max", "MAXIMUM (4X)"),
];

/// Far-scene terrain mesh density choices (`farTerrain`).
const CHOICES_FAR_TERRAIN: [ChoiceItem; 2] = [
    // Every distant terrain triangle (`"full"`).
    ChoiceItem::s("full", "FULL"),
    // Quarter triangle count for weak GPUs (`"reduced"`).
    ChoiceItem::s("reduced", "REDUCED"),
];

const ORIGINAL: ChoiceItem = ChoiceItem::s("", "ORIGINAL");
const GERMAN: ChoiceItem = ChoiceItem::s("de", "GERMAN");
const FRENCH: ChoiceItem = ChoiceItem::s("fr", "FRENCH");

const VOICES_2004: [ChoiceItem; 6] = [
    ORIGINAL,
    ChoiceItem::s("en", "ENGLISH"),
    GERMAN,
    FRENCH,
    ChoiceItem::s("it", "ITALIAN"),
    ChoiceItem::s("es", "SPANISH"),
];

pub(crate) fn audio_language_choices(prepared: [bool; 5]) -> &'static [ChoiceItem] {
    use std::sync::OnceLock;

    // Like the upscaler menu, each distinct set of available choices has a
    // stable slice for the option schema. Both games can use the same lists.
    static LISTS: [OnceLock<Vec<ChoiceItem>>; 32] = [const { OnceLock::new() }; 32];
    let mask = prepared.into_iter().fold(0usize, |bits, ready| (bits << 1) | usize::from(ready));
    LISTS[mask].get_or_init(|| {
        let mut choices = vec![ORIGINAL];
        for (ready, choice) in prepared.into_iter().zip(&VOICES_2004[1..]) {
            if ready {
                choices.push(*choice);
            }
        }
        choices
    })
}

/// Sound stage engine quality choices (`audioQuality`).
const CHOICES_AUDIO_QUALITY: [ChoiceItem; 2] = [
    // 3D positional sound stage with distance and room acoustics (`"enhanced"`).
    ChoiceItem::s("enhanced", "ENHANCED"),
    // Lightweight 2004 stereo mix (`"original"` displayed as `"CLASSIC"`).
    ChoiceItem::s("original", "CLASSIC"),
];

/// Speaker/headphone channel layout choices (`audioOutput`).
const CHOICES_AUDIO_OUTPUT: [ChoiceItem; 6] = [
    // Queries the output device layout automatically (`"auto"`).
    ChoiceItem::s("auto", "AUTOMATIC"),
    // Binaural headphone panning (`"headphones"`).
    ChoiceItem::s("headphones", "HEADPHONES"),
    // 2.0 stereo speakers (`"stereo"`).
    ChoiceItem::s("stereo", "STEREO"),
    // Multichannel surround speaker layouts (`"5.1"`, `"7.1"`, `"7.1.4"`).
    ChoiceItem::s("5.1", "5.1"),
    ChoiceItem::s("7.1", "7.1"),
    ChoiceItem::s("7.1.4", "7.1.4"),
];

/// Dynamic range compression profile choices (`audioDynamics`).
const CHOICES_AUDIO_DYNAMICS: [ChoiceItem; 3] = [
    // Wide dynamic range for home theater speakers (`"home"`).
    ChoiceItem::s("home", "HOME THEATER"),
    // Balanced desktop dynamic range (`"normal"`).
    ChoiceItem::s("normal", "NORMAL"),
    // Compressed dynamic range for quiet listening (`"night"`).
    ChoiceItem::s("night", "NIGHT"),
];

impl OptionSpec {
    /// Constructs a boolean `OFF` / `ON` toggle row in the 57-entry [`OPTIONS`] schema table.
    const fn toggle(
        key: &'static str,
        page: &'static str,
        label: &'static str,
        label_key: Option<&'static str>,
        apply: ApplyMode,
        url: Option<&'static str>,
    ) -> Self {
        Self {
            key,
            page,
            label,
            label_key,
            kind: OptionKind::Toggle,
            apply,
            url,
            choices: &CHOICES_EMPTY,
            toggle_labels: ["OFF", "ON"],
            toggle_label_keys: [Some("common.off"), Some("common.on")],
            min: 0.0,
            max: 1.0,
            step: 1.0,
            format: SliderFormat::Percent,
            display: None,
        }
    }

    /// Constructs a boolean `NO` / `YES` toggle row (used by `invertMouse`).
    const fn toggle_yes_no(
        key: &'static str,
        page: &'static str,
        label: &'static str,
        label_key: Option<&'static str>,
        apply: ApplyMode,
        url: Option<&'static str>,
    ) -> Self {
        Self {
            key,
            page,
            label,
            label_key,
            kind: OptionKind::Toggle,
            apply,
            url,
            choices: &CHOICES_EMPTY,
            toggle_labels: ["NO", "YES"],
            toggle_label_keys: [Some("common.no"), Some("common.yes")],
            min: 0.0,
            max: 1.0,
            step: 1.0,
            format: SliderFormat::Percent,
            display: None,
        }
    }

    /// Constructs a multi-value `Choice` row in the 57-entry [`OPTIONS`] schema table.
    const fn choice(
        key: &'static str,
        page: &'static str,
        label: &'static str,
        label_key: Option<&'static str>,
        apply: ApplyMode,
        url: Option<&'static str>,
        choices: &'static [ChoiceItem],
    ) -> Self {
        Self {
            key,
            page,
            label,
            label_key,
            kind: OptionKind::Choice,
            apply,
            url,
            choices,
            toggle_labels: ["OFF", "ON"],
            toggle_label_keys: [Some("common.off"), Some("common.on")],
            min: 0.0,
            max: 1.0,
            step: 1.0,
            format: SliderFormat::Percent,
            display: None,
        }
    }

    // Constructs `Slider` rows of the 57-entry `OPTIONS` schema table with range, step, and format metadata.
    #[allow(clippy::too_many_arguments)]
    const fn slider(
        key: &'static str,
        page: &'static str,
        label: &'static str,
        label_key: Option<&'static str>,
        apply: ApplyMode,
        url: Option<&'static str>,
        min: f64,
        max: f64,
        step: f64,
        format: SliderFormat,
    ) -> Self {
        Self {
            key,
            page,
            label,
            label_key,
            kind: OptionKind::Slider,
            apply,
            url,
            choices: &CHOICES_EMPTY,
            toggle_labels: ["OFF", "ON"],
            toggle_label_keys: [Some("common.off"), Some("common.on")],
            min,
            max,
            step,
            format,
            display: None,
        }
    }

    /// Constructs a read-only or externally bound `Fixed` row in the 57-entry [`OPTIONS`] schema table.
    const fn fixed(
        key: &'static str,
        page: &'static str,
        label: &'static str,
        apply: ApplyMode,
        display: Option<&'static str>,
    ) -> Self {
        Self {
            key,
            page,
            label,
            label_key: None,
            kind: OptionKind::Fixed,
            apply,
            url: None,
            choices: &CHOICES_EMPTY,
            toggle_labels: ["OFF", "ON"],
            toggle_label_keys: [Some("common.off"), Some("common.on")],
            min: 0.0,
            max: 1.0,
            step: 1.0,
            format: SliderFormat::Percent,
            display,
        }
    }
}

/// `KILL_FEED` (`[["all", "ALL"], ["own", "MY KILLS AND DEATHS"]]`).
const CHOICES_KILL_FEED: [ChoiceItem; 2] = [
    ChoiceItem::s("all", "ALL"),
    ChoiceItem::s("own", "MY KILLS AND DEATHS"),
];

/// The flying pilot's mouse styles (`flightMouseStyle`).
const CHOICES_MOUSE_STYLE: [ChoiceItem; 2] = [
    ChoiceItem::s("classic", "CLASSIC"),
    ChoiceItem::s("modern", "MODERN"),
];

/// `CHAT_DURATION` (`[["standard", "STANDARD"], ["long", "30 SECONDS"]]`).
const CHOICES_CHAT_DURATION: [ChoiceItem; 2] = [
    ChoiceItem::s("standard", "STANDARD"),
    ChoiceItem::s("long", "30 SECONDS"),
];

/// Option specifications in menu order.
pub static OPTIONS: [OptionSpec; 90] = [
    // 1..6: Starfighter & key bindings
    // 1. `flightFirstPerson`: starfighter cockpit camera preference (`game` page, live toggle).
    // Default: `false` (3rd-person chase camera); toggles cockpit view in starfighters.
    // Displayed as the first row on `GAME OPTIONS` (`page: "game"`, `apply: "live"`).
    OptionSpec::toggle(
        "flightFirstPerson",
        "game",
        "STARFIGHTER COCKPIT VIEW",
        None,
        ApplyMode::Live,
        None,
    ),
    // 2. `keyBindings`: infantry and vehicle custom key map (`controls` page, edited via `hotkey_rows`).
    // Default: `{}` (uses `flat_bindings()`); stores custom ground/vehicle key bindings.
    // Edited via the `INFANTRY` and `VEHICLE` tabs on `CONTROL OPTIONS`.
    OptionSpec::fixed("keyBindings", "controls", "KEY BINDINGS", ApplyMode::Live, None),
    // 3. `flightBindings`: starfighter custom key map (`controls` page, edited on `STARFIGHTER` tab).
    // Default: `{}` (uses `default_flight_bindings()`); stores custom starfighter bindings.
    // Edited via the `STARFIGHTER` tab on `CONTROL OPTIONS`.
    OptionSpec::fixed(
        "flightBindings",
        "controls",
        "STARFIGHTER BINDINGS",
        ApplyMode::Live,
        None,
    ),
    // The Utilities tab has its own reset, independent of flight and ground controls.
    OptionSpec::fixed("utilityBindings", "utility", "BATTLE HOTKEYS", ApplyMode::Live, None),
    // 4. `flightSensitivity`: starfighter pitch/yaw turn sensitivity multiplier (`0.2..3.0`).
    // Default: `1.0`, range `0.2..3.0` in `0.1` steps (`SliderFormat::OneDecimal`).
    // Displayed at the top of `CONTROL OPTIONS` when the `STARFIGHTER` tab is active.
    OptionSpec::slider(
        "flightSensitivity",
        "controls",
        "STARFIGHTER SENSITIVITY",
        None,
        ApplyMode::Live,
        None,
        0.2,
        3.0,
        0.1,
        SliderFormat::OneDecimal,
    ),
    // 5. `invertFlightY`: inverts the mouse's pitch when piloting a starfighter.
    // Default: `false` (`OFF` / `ON`): mouse up raises the nose, as in both games; `true` lowers it.
    // Named anew when the default direction was put right: the old `flightInvertY` meant the opposite.
    // Displayed as the second top row on the `STARFIGHTER` tab of `CONTROL OPTIONS`.
    OptionSpec::toggle(
        "invertFlightY",
        "controls",
        "STARFIGHTER INVERT Y",
        None,
        ApplyMode::Live,
        None,
    ),
    // `flightMouseStyle`: what the mouse does in a flying pilot's seat. `"classic"` (default) turns
    // the craft by the mouse's movement; `"modern"` moves a cursor held in a circle about the reticle,
    // which the craft turns toward. Shown on the `STARFIGHTER` tab.
    OptionSpec::choice(
        "flightMouseStyle",
        "controls",
        "MOUSE CONTROL STYLE",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_MOUSE_STYLE,
    ),
    // `flightCursorBounds`: the radius of the `"modern"` cursor's circle, as a multiple of the
    // standard one. A wider circle takes more mouse travel to reach its edge. Default: `1.0`, range
    // `1.0..3.0`. Takes the place of `flightResponseCurve` on the tab in that style.
    OptionSpec::slider(
        "flightCursorBounds",
        "controls",
        "CURSOR BOUNDS",
        None,
        ApplyMode::Live,
        None,
        1.0,
        3.0,
        0.1,
        SliderFormat::Percent,
    ),
    // 6. `flightResponseCurve`: exponent shaping small vs. large starfighter steering inputs (`1.0..3.0`).
    // Default: `1.35`, range `1.0..3.0` in `0.1` steps (`SliderFormat::OneDecimal`).
    // Displayed as the third top row on the `STARFIGHTER` tab of `CONTROL OPTIONS`.
    OptionSpec::slider(
        "flightResponseCurve",
        "controls",
        "STARFIGHTER RESPONSE",
        None,
        ApplyMode::Live,
        None,
        1.0,
        3.0,
        0.1,
        SliderFormat::OneDecimal,
    ),
    // 7..13: Game options
    // 7. `friendlyFire`: whether weapons damage human teammates (`WORLD_SETTINGS`, live toggle).
    // Default: `true` (`ON`, matching the 2004 game); belongs to `WORLD_SETTINGS`.
    // Controls whether friendly human fire and self-splash deal damage.
    OptionSpec::toggle(
        "friendlyFire",
        "game",
        "FRIENDLY FIRE",
        Some("ifs.gameopt.friendlyfire"),
        ApplyMode::Live,
        None,
    ),
    // 8. `aiHeroes`: spawns faction hero NPCs in Instant Action battles (applies on next battle, `?heroes=`).
    // Default: `false` (`OFF`); spawns faction hero NPCs (such as Luke or Vader) in Instant Action.
    // Takes effect when a battle starts (`ApplyMode::Battle`, URL override `?heroes=`).
    OptionSpec::toggle(
        "aiHeroes",
        "game",
        "INSTANT ACTION HEROES",
        Some("ifs.gameopt.hero"),
        ApplyMode::Battle,
        Some("heroes"),
    ),
    // 9. `aiDifficulty`: bot skill tier (`easy`, `medium`, `hard`; applies on next battle, `?tier=`).
    // Default: `"medium"` (`NORMAL`); chooses between `EASY`, `NORMAL`, and `ELITE`.
    // Takes effect when a battle starts (`ApplyMode::Battle`, URL override `?tier=`).
    OptionSpec::choice(
        "aiDifficulty",
        "game",
        "DIFFICULTY",
        Some("ifs.gameopt.diff"),
        ApplyMode::Battle,
        Some("tier"),
        &CHOICES_DIFFICULTY,
    ),
    // 10. `aiMode`: bot behavior mode (`off`, `classic`, `enhanced`; applies on next battle, `?ai=`).
    // Default: `"enhanced"`; selects `OFF`, `CLASSIC` (2004 AI), or `ENHANCED` (objective/fair-aim AI).
    // Takes effect when a battle starts (`ApplyMode::Battle`, URL override `?ai=`).
    OptionSpec::choice(
        "aiMode",
        "game",
        "BATTLE AI",
        None,
        ApplyMode::Battle,
        Some("ai"),
        &CHOICES_AI_MODE,
    ),
    // 11. `battleSize`: active unit count per team (`full` 32, `large` reduced, `small`; `?size=`).
    // Default: `"full"` (32 units per team); scales team unit caps (`FULL`, `REDUCED`, `SMALL`).
    // Takes effect when a battle starts (`ApplyMode::Battle`, URL override `?size=`).
    OptionSpec::choice(
        "battleSize",
        "game",
        "BATTLE SIZE (MAX 32 PER TEAM)",
        None,
        ApplyMode::Battle,
        Some("size"),
        &CHOICES_BATTLE_SIZE,
    ),
    // `gameplayTips`: both games' control hints in battle (default `true`). Warnings, objectives and
    // messages are not hints and always show.
    OptionSpec::toggle("gameplayTips", "game", "GAMEPLAY TOOLTIPS", None, ApplyMode::Live, None),
    // `killFeed`: which kill messages show in battle (`"all"` default, or `"own"` for only the local
    // player's kills and deaths). Chat, objectives and mission notices always show.
    OptionSpec::choice(
        "killFeed",
        "game",
        "KILL FEED",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_KILL_FEED,
    ),
    // `chatDuration`: how long global and team chat stays on screen with chat closed (`"standard"`
    // default, each game's own time, or `"long"`). Kills, notices and server messages keep theirs.
    OptionSpec::choice(
        "chatDuration",
        "game",
        "CHAT DURATION",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CHAT_DURATION,
    ),
    // 12. `showStats`: toggles the top-right FPS / frame-timing telemetry line.
    // Default: `true` (`ON`); shows or hides the live performance telemetry line.
    // Applies immediately (`ApplyMode::Live`) on the `GAME OPTIONS` page.
    OptionSpec::toggle("showStats", "game", "STATS LINE", None, ApplyMode::Live, None),
    // 13. `physicsRate`: simulation tick rate locked at `"60 HZ"`.
    // Default: `"60"` (`60 HZ`); read-only fixed row indicating the 60 Hz world simulation tick.
    // Cannot be modified (`OptionKind::Fixed`, `ApplyMode::Fixed`).
    OptionSpec::fixed(
        "physicsRate",
        "game",
        "SIMULATION RATE",
        ApplyMode::Fixed,
        Some("60 HZ"),
    ),
    // 14..44: Video options
    // 14. `performancePreset`: master quality preset (`custom`, `minimum`, `performance`, `balanced`, `quality`).
    // Default: `"custom"`; cascades across all 27 `PRESET_KEYS` when a named preset is chosen.
    // Automatically reverts to `"custom"` when any individual preset key is modified.
    OptionSpec::choice(
        "performancePreset",
        "video",
        "QUALITY PRESET",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_PERFORMANCE_PRESET,
    ),
    OptionSpec::choice(
        "renderer",
        "video",
        "RENDERER",
        None,
        ApplyMode::Restart,
        None,
        CHOICES_RENDERER,
    ),
    OptionSpec::slider(
        "vrHudScale",
        "video",
        "VR HUD SIZE",
        None,
        ApplyMode::Live,
        None,
        VR_HUD_RANGE[0],
        VR_HUD_RANGE[1],
        0.05,
        SliderFormat::Percent,
    ),
    OptionSpec::toggle("fullscreen", "video", "FULLSCREEN", None, ApplyMode::Live, None),
    // `monitor`: the one the full screen fills (`auto`, or its name). Default: `"auto"`, the desktop picks.
    OptionSpec::choice("monitor", "video", "MONITOR", None, ApplyMode::Live, None, &CHOICES_MONITOR),
    // 14b. `displayMode`: full-screen output resolution (`desktop`, or one of the monitor's modes as `WxH`).
    // Default: `"desktop"`; another mode switches the display while the game is full screen, with a
    // 15-second keep-or-revert confirmation (OptionsController).
    OptionSpec::choice(
        "displayMode",
        "video",
        "RESOLUTION",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_DISPLAY_MODE,
    ),
    // 14b2. `interfaceScale`: logical UI scale (`auto` follows display scale and high-density panels).
    OptionSpec::choice(
        "interfaceScale",
        "video",
        "INTERFACE SCALE",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_INTERFACE_SCALE,
    ),
    OptionSpec::slider(
        "brightness", "video", "BRIGHTNESS", None, ApplyMode::Live, None,
        PICTURE_RANGE[0], PICTURE_RANGE[1], 0.01, SliderFormat::Percent,
    ),
    OptionSpec::slider(
        "contrast", "video", "CONTRAST", None, ApplyMode::Live, None,
        PICTURE_RANGE[0], PICTURE_RANGE[1], 0.01, SliderFormat::Percent,
    ),
    // 14c. `fieldOfView`: the degrees a 16:9 window shows across a soldier's chase view (`65..120`).
    // Default: `81`, both games' 4:3 view keeping its height on a wider window; 65 is the
    // picture both games show on a 16:9 window. First person and zoom follow by the same factor.
    OptionSpec::slider(
        "fieldOfView",
        "video",
        "FIELD OF VIEW",
        None,
        ApplyMode::Live,
        None,
        65.0,
        120.0,
        1.0,
        SliderFormat::Degrees,
    ),
    // 14d. `vehicleFieldOfView`: a scale on every ground vehicle seat's and turret's own angle.
    OptionSpec::slider(
        "vehicleFieldOfView",
        "video",
        "VEHICLE FIELD OF VIEW",
        None,
        ApplyMode::Live,
        None,
        0.75,
        1.5,
        0.05,
        SliderFormat::Percent,
    ),
    // 14e. `flightFieldOfView`: a scale on every flying craft's own angle, cockpit and chase.
    OptionSpec::slider(
        "flightFieldOfView",
        "video",
        "STARFIGHTER FIELD OF VIEW",
        None,
        ApplyMode::Live,
        None,
        0.75,
        1.5,
        0.05,
        SliderFormat::Percent,
    ),
    // 14f. `weaponFieldOfView`: first-person weapon and arms follow the on-foot field of view.
    // Default: `false`, they keep the class's own angle, so the gun neither stretches nor shrinks.
    OptionSpec::toggle(
        "weaponFieldOfView",
        "video",
        "WEAPON FOLLOWS FIELD OF VIEW",
        None,
        ApplyMode::Live,
        None,
    ),
    // 15. `frameLimit`: frame pacing cap (`0` display refresh, `30`, `60`, `120`, `144`, `240` FPS).
    // Default: `"0"` (`DISPLAY`); caps frame presentation rate or follows display refresh.
    // Applies immediately (`ApplyMode::Live`) on `VIDEO OPTIONS`.
    OptionSpec::choice(
        "frameLimit",
        "video",
        "FRAME LIMIT",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_FRAME_LIMIT,
    ),
    // 16. `dynamicResolution`: target frame rate for automatic render scale adjustment.
    // Default: `"0"` (`OFF`); dynamically lowers 3D render scale to maintain target FPS.
    // Applies immediately (`ApplyMode::Live`) on `VIDEO OPTIONS`.
    OptionSpec::choice(
        "dynamicResolution",
        "video",
        "ADAPTIVE RESOLUTION",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_DYNAMIC_RESOLUTION,
    ),
    // 17. `renderScale`: 3D viewport resolution multiplier (`0.25X..2.00X` in `0.05` steps, `?scale=`).
    // Default: `1.0` (`1.00X`), range `0.25..2.0` in `0.05` steps (URL override `?scale=`).
    // Footer note displays the resulting pixel dimensions (`render_resolution`).
    OptionSpec::slider(
        "renderScale",
        "video",
        "RENDER SCALE",
        None,
        ApplyMode::Live,
        Some("scale"),
        0.25,
        2.0,
        0.05,
        SliderFormat::ScaleX,
    ),
    // 18. `upscaler`: reconstruction pass. The running device can add temporal upscalers.
    // Default: `"temporal"`; selects how sub-native 3D frames are reconstructed to window size.
    // Keeps the 2D HUD at native window resolution whenever an upscaler is active.
    OptionSpec::choice(
        "upscaler",
        "video",
        "UPSCALER",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_UPSCALER,
    ),
    // 19. `upscaleSharpness`: contrast-adaptive sharpening strength (`0%..100%`).
    // Default: `0.4` (`40%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Adjusts sharpening pass strength for the `spatial` and `temporal` upscalers.
    OptionSpec::slider(
        "upscaleSharpness",
        "video",
        "SHARPENING",
        None,
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 20. `antialiasing`: edge smoothing mode (`off`, `fxaa-fast`, `fxaa`, `2x`, `4x`, `8x` MSAA).
    // Default: `"4x"` (`4X MSAA`); chooses `OFF`, `FXAA (FAST)`, `FXAA`, or `2X`/`4X`/`8X` MSAA.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "antialiasing",
        "video",
        "ANTIALIASING",
        Some("ifs.videopt.multisample"),
        ApplyMode::Live,
        None,
        &CHOICES_ANTIALIASING,
    ),
    // 21. `shadows`: cascaded shadow map preset (`off`, `low`, `medium`, `high`, `ultra`, `?shadows=`).
    // Default: `"high"`; configures cascaded shadow map resolution and cascade distance (`?shadows=`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "shadows",
        "video",
        "SHADOW QUALITY",
        Some("ifs.videopt.shadows"),
        ApplyMode::Live,
        Some("shadows"),
        &CHOICES_SHADOWS,
    ),
    OptionSpec::choice(
        "ambientOcclusion",
        "video",
        "AMBIENT OCCLUSION",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_OCCLUSION,
    ),
    // 22. `anisotropy`: texture filtering sample count (`1` trilinear up to `16`x anisotropic).
    // Default: `16` (`16X ANISOTROPIC`); selects texture filtering sample count (`1..16`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "anisotropy",
        "video",
        "TEXTURE FILTERING",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_ANISOTROPY,
    ),
    // 23. `textureCompression`: GPU-compressed KTX2/Basis textures (applies on next map load).
    // Default: `true` (`ON`); uploads KTX2/Basis GPU-compressed textures to save VRAM bandwidth.
    // Takes effect on the next map load (`ApplyMode::Map`).
    OptionSpec::toggle(
        "textureCompression",
        "video",
        "COMPRESSED TEXTURES",
        None,
        ApplyMode::Map,
        None,
    ),
    // 24. `waterQuality`: water surface reflection tier (`low`, `high` screen-space, `ultra` planar).
    // Default: `"high"` (screen-space reflections); chooses `LOW`, `HIGH`, or `ULTRA` (planar).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "waterQuality",
        "video",
        "WATER QUALITY",
        Some("ifs.videoopt.waterquality"),
        ApplyMode::Live,
        None,
        &CHOICES_WATER_QUALITY,
    ),
    // 25. `viewDistance`: near-scene full-detail draw distance multiplier (`original`, `far` 2x, `max` 4x).
    // Default: `"original"` (1x near-scene range); chooses `ORIGINAL`, `FAR (2X)`, or `MAXIMUM (4X)`.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "viewDistance",
        "video",
        "VIEW DISTANCE",
        Some("ifs.videopt.viewdistance"),
        ApplyMode::Live,
        None,
        &CHOICES_VIEW_DISTANCE,
    ),
    // 26. `farTerrain`: distant terrain mesh density (`full` or `reduced` quarter-triangle LOD).
    // Default: `"full"`; selects `FULL` or `REDUCED` (quarter-triangle) distant terrain patches.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "farTerrain",
        "video",
        "FAR TERRAIN",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_FAR_TERRAIN,
    ),
    // 27. `bumpMapping`: normal-mapped surface detail on models and terrain.
    // Default: `true` (`ON`); enables normal-map surface relief on characters, vehicles, and ground.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle(
        "bumpMapping",
        "video",
        "BUMPMAPPING",
        Some("ifs.videopt.bumpmapping"),
        ApplyMode::Live,
        None,
    ),
    // 28. `softFocus`: original 2004 map-configured soft-focus post-process blur.
    // Default: `true` (`ON`); preserves the 2004 map-authored soft-focus glow pass.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle("softFocus", "video", "SOFT FOCUS", None, ApplyMode::Live, None),
    // 29. `bloom`: emissive bloom and weapon/explosion glow post-processing.
    // Default: `true` (`ON`); enables HDR emissive bloom around blaster fire, sabers, and lamps.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle(
        "bloom",
        "video",
        "BLOOM AND GLOW",
        None,
        ApplyMode::Live,
        None,
    ),
    // 29b. `bloomSwbf2`: the 2005 game's Light Bloom option, the bloom a 2005 map declares.
    // Default: `true` (`ON`), as the 2005 game starts; not a `PRESET_KEYS` entry, so the quality
    // preset a new install measures leaves it on. A 2004 battle does not read it.
    OptionSpec::toggle("bloomSwbf2", "video", "LIGHT BLOOM", None, ApplyMode::Live, None),
    // 30. `vehicleMotionBlur`: high-speed radial blur when boosting in vehicles/starfighters.
    // Default: `true` (`ON`); enables speed-dependent motion blur while piloting vehicles.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle(
        "vehicleMotionBlur",
        "video",
        "MOTION BLUR",
        Some("ifs.videoopt.motionblur"),
        ApplyMode::Live,
        None,
    ),
    // 31. `softParticles`: depth-feathered particle billboards against scene geometry.
    // Default: `true` (`ON`); softens particle intersections against depth buffer geometry.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle(
        "softParticles",
        "video",
        "SOFT PARTICLES",
        None,
        ApplyMode::Live,
        None,
    ),
    // 32. `lampLighting`: dynamic point-light illumination on characters from nearby lamps/ordnance.
    // Default: `true` (`ON`); illuminates nearby soldiers and droids with dynamic point lights.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::toggle(
        "lampLighting",
        "video",
        "LAMP LIGHT ON CHARACTERS",
        None,
        ApplyMode::Live,
        None,
    ),
    // 33. `terrainDetail`: sun-and-slope terrain shading (`original` vs. `enhanced`).
    // Default: `"enhanced"`; switches between `CLASSIC` (`"original"`) and `ENHANCED` slope shading.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "terrainDetail",
        "video",
        "TERRAIN",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_ORIGINAL,
    ),
    // 34. `treeDetail`: foliage and canopy rendering fidelity (`original` vs. `enhanced`).
    // Default: `"enhanced"`; switches between `CLASSIC` (`"original"`) and `ENHANCED` foliage.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "treeDetail",
        "video",
        "TREES",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_ORIGINAL,
    ),
    // 35. `environmentEffects`: water splashes, mist, and steam emitters (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches water splashes and steam between `CLASSIC` and `ENHANCED`.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "environmentEffects",
        "video",
        "WATER AND STEAM",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 36. `oceanEffects`: ocean wave and sky horizon shaders (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches Kamino/Naboo ocean and sky shaders (`CLASSIC` vs. `ENHANCED`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "oceanEffects",
        "video",
        "OCEAN AND SKY",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 37. `rainEffects`: Kamino/weather rain streaks and ripples (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches weather rain streaks and splashes (`CLASSIC` vs. `ENHANCED`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "rainEffects",
        "video",
        "RAIN",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 37b. `lightningFlashes`: a map's lightning, for players whom flashing light harms.
    // Default: `true` (`ON`), as both games; off, the thunder stays and the light holds steady.
    // Not a `PRESET_KEYS` entry: no quality preset turns flashes back on.
    OptionSpec::toggle("lightningFlashes", "video", "LIGHTNING FLASHES", None, ApplyMode::Live, None),
    // 38. `boltEffects`: blaster bolt rendering (`classic` strips vs. `enhanced` lit plasma bolts).
    // Default: `"enhanced"`; switches blaster bolts between 2004 strips and lit plasma bolts.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "boltEffects",
        "video",
        "BLASTER BOLTS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 39. `arcCasterEffects`: Dark Trooper arc caster lightning (`classic` ribbons vs. `enhanced` arcs).
    // Default: `"enhanced"`; switches DN bolt caster arcs between 2004 ribbons and chaining lightning.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "arcCasterEffects",
        "video",
        "BOLT CASTER",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 40. `sniperEffects`: sniper beam trails and impact sparks (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches sniper trails between 2004 streaks and ion rail traces.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "sniperEffects",
        "video",
        "SNIPER SHOTS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 41. `jetpackEffects`: jetpack thruster plumes and exhaust lighting (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches jetpack exhaust plumes (`CLASSIC` vs. `ENHANCED`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "jetpackEffects",
        "video",
        "JETPACKS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `exhaustEffects`: craft engine exhaust (`classic` vs. `enhanced`).
    // Enhanced on the Balanced and High Quality presets, Classic on Minimum and Performance.
    // Enhanced adds a speed-reactive plume, a boost
    // streak and the heat haze of the engines' hot air.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "exhaustEffects",
        "video",
        "ENGINE EXHAUST",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `rocketEffects`: 2005 rockets, missiles, torpedoes and bombs and their explosions
    // (`classic` vs. `enhanced`). Enhanced on the Balanced and High Quality presets, Classic
    // on Minimum and Performance. Enhanced gives a round a hot bright core and a tight glow
    // in its own colour, an exhaust flame and a smoke trail that lingers (a Space torpedo
    // or bomb a glowing orb with a trail), and its explosion a flash, sparks, lingering
    // smoke and a brief light. Shown in 2005 battles only.
    OptionSpec::choice(
        "rocketEffects",
        "video",
        "ROCKETS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `saberEffects`: 2005 lightsaber glow and swing trails (`classic` vs. `enhanced`).
    // Classic on every preset is the game's look. Enhanced tints the glow with the
    // blade's colour and lengthens the swing trail; the blade keeps the game's width.
    OptionSpec::choice(
        "saberEffects",
        "video",
        "LIGHTSABERS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 42. `droidekaEffects`: droideka bubble shield refraction and shimmer (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches droideka personal shield envelopes (`CLASSIC` vs. `ENHANCED`).
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "droidekaEffects",
        "video",
        "DROIDEKAS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 43. `destructionEffects`: droid/vehicle debris and electrical shorting (`classic` vs. `enhanced`).
    // Default: `"enhanced"`; switches droid/vehicle destruction sparks and hot debris.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "destructionEffects",
        "video",
        "DESTRUCTION",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `footCamera`: the third-person camera on foot in 2004 battles (`classic` vs. `enhanced`).
    // Classic trails the soldier as the original does; Enhanced keeps up with him at once.
    // Default `"enhanced"`; not part of `PRESET_KEYS`. Not shown in 2005 battles.
    OptionSpec::choice(
        "footCamera",
        "video",
        "ON-FOOT CAMERA",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 44. `deathCamera`: post-death camera framing (`classic` vs. `enhanced` kill-shot replay).
    // Default: `"enhanced"`; switches post-death camera between 2004 framing and kill-shot replay.
    // Part of `PRESET_KEYS` and applies immediately (`ApplyMode::Live`).
    OptionSpec::choice(
        "deathCamera",
        "video",
        "DEATH CAMERA",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `reticleEffects`: both games' aiming reticles and hit marks (`classic` vs. `enhanced`). Classic
    // is the game's pictures; Enhanced draws them as sharp outlines (the 2004 textures traced, the
    // 2005 HUD models' own outlines) from the player's own files at the screen's size, and moves
    // them briefly when the aim's state changes. Default `"enhanced"`; not part of `PRESET_KEYS`.
    OptionSpec::choice(
        "reticleEffects",
        "video",
        "AIMING RETICLE",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // `spawnCountEffects`: the seconds to a server battle's spawn wave on the 2005 spawn screen
    // (`classic` vs. `enhanced`). Classic shows the number still, as the game does; Enhanced
    // moves it (each second pops in, a ring drains over the wave, the last three seconds glow).
    // Default `"enhanced"`; not part of `PRESET_KEYS`. Not shown in 2004 battles.
    OptionSpec::choice(
        "spawnCountEffects",
        "video",
        "SPAWN COUNTDOWN",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_CLASSIC,
    ),
    // 45..55: Audio options
    // 45. `masterVolume`: overall audio output gain (`0%..100%`, default `80%`).
    // Default: `0.8` (`80%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Scales overall audio output across all buses (`ifs.soundopt.mastervol`).
    OptionSpec::slider(
        "masterVolume",
        "audio",
        "MASTER VOLUME",
        Some("ifs.soundopt.mastervol"),
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 46. `musicVolume`: battle and menu soundtrack gain (`0%..100%`).
    // Default: `1.0` (`100%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Controls John Williams soundtrack gain (`ifs.soundopt.musicvol`).
    OptionSpec::slider(
        "musicVolume",
        "audio",
        "MUSIC VOLUME",
        Some("ifs.soundopt.musicvol"),
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 47. `effectsVolume`: weapon, explosion, and vehicle SFX gain (`0%..100%`).
    // Default: `1.0` (`100%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Controls blasters, explosions, footsteps, and vehicle engines (`ifs.soundopt.sfxvol`).
    OptionSpec::slider(
        "effectsVolume",
        "audio",
        "SFX VOLUME",
        Some("ifs.soundopt.sfxvol"),
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 48. `voiceVolume`: unit command chatter and announcer speech gain (`0%..100%`).
    // Default: `1.0` (`100%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Controls faction command post announcements and soldier chatter (`ifs.soundopt.speechvol`).
    OptionSpec::slider(
        "voiceVolume",
        "audio",
        "SPEECH VOLUME",
        Some("ifs.soundopt.speechvol"),
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    OptionSpec::choice(
        "audioLanguage2004",
        "audio",
        "BFI AUDIO LANGUAGE",
        None,
        ApplyMode::Battle,
        None,
        &VOICES_2004,
    ),
    OptionSpec::choice(
        "audioLanguage",
        "audio",
        "BFII AUDIO LANGUAGE",
        None,
        ApplyMode::Battle,
        None,
        &[ORIGINAL, GERMAN, FRENCH],
    ),
    // 49. `ambienceVolume`: environmental background beds and wind/crowd gain (`0%..100%`).
    // Default: `1.0` (`100%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Controls environmental wind, wildlife, and distant battle ambience.
    OptionSpec::slider(
        "ambienceVolume",
        "audio",
        "AMBIENCE VOLUME",
        None,
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 50. `interfaceVolume`: menu navigation and HUD beep gain (`0%..100%`).
    // Default: `1.0` (`100%`), range `0.0..1.0` in `0.05` steps (`SliderFormat::Percent`).
    // Controls front-end and pause menu button/selection sound effects.
    OptionSpec::slider(
        "interfaceVolume",
        "audio",
        "INTERFACE VOLUME",
        None,
        ApplyMode::Live,
        None,
        0.0,
        1.0,
        0.05,
        SliderFormat::Percent,
    ),
    // 51. `audioQuality`: sound engine mode (`enhanced` 3D acoustics vs. `original` 2004 stereo mix).
    // Default: `"enhanced"` (or `"original"` on low-end CPUs via `adopt_hardware_defaults`).
    // Footer note explains the active sound stage (`sound_note`).
    OptionSpec::choice(
        "audioQuality",
        "audio",
        "SOUND",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_AUDIO_QUALITY,
    ),
    // 52. `audioOutput`: speaker/headphone layout (`auto`, `headphones`, `stereo`, `5.1`, `7.1`, `7.1.4`).
    // Default: `"auto"` (`AUTOMATIC`); selects speaker/headphone channel layout.
    // Footer note warns when `audioQuality` is set to `"original"` (`enhanced_sound_note`).
    OptionSpec::choice(
        "audioOutput",
        "audio",
        "OUTPUT MODE",
        Some("ifs.soundopt.outputmode.title"),
        ApplyMode::Live,
        None,
        &CHOICES_AUDIO_OUTPUT,
    ),
    // 53. `audioDynamics`: dynamic range profile (`home` theater, `normal`, `night`).
    // Default: `"normal"` (`NORMAL`); selects `HOME THEATER`, `NORMAL`, or `NIGHT` dynamics.
    // Footer note warns when `audioQuality` is set to `"original"` (`enhanced_sound_note`).
    OptionSpec::choice(
        "audioDynamics",
        "audio",
        "DYNAMICS",
        None,
        ApplyMode::Live,
        None,
        &CHOICES_AUDIO_DYNAMICS,
    ),
    // 54. `audioMono`: folds all output channels down to mono.
    // Default: `false` (`OFF`); downmixes stereo/surround output to a single mono channel.
    // Applies immediately (`ApplyMode::Live`, `ifs.soundopt.outputmode.mono`).
    OptionSpec::toggle(
        "audioMono",
        "audio",
        "MONO",
        Some("ifs.soundopt.outputmode.mono"),
        ApplyMode::Live,
        None,
    ),
    // 55. `audioClarity`: enables the high-frequency clarity stage in enhanced sound mode.
    // Default: `true` (`ON`); enables high-frequency clarity processing in enhanced audio.
    // Footer note warns when `audioQuality` is set to `"original"` (`enhanced_sound_note`).
    OptionSpec::toggle("audioClarity", "audio", "CLARITY", None, ApplyMode::Live, None),
    OptionSpec::toggle("enhanceModAudio", "audio", "UPSCALE BFII MOD AUDIO", None, ApplyMode::Live, None),
    // 56..57: Controls options
    // 56. `mouseSensitivity`: ground/vehicle mouse turn sensitivity (`0.1..10.0` in tenths, `?sens=`).
    // Default: `5.0`, range `0.1..10.0` in `0.1` steps (`Settings::mouse_scale`, `?sens=`).
    OptionSpec::slider(
        "mouseSensitivity",
        "controls",
        "MOUSE SENSITIVITY",
        Some("ifs.GameOpt.pc_mousesens"),
        ApplyMode::Live,
        Some("sens"),
        MOUSE_SENSITIVITY_RANGE[0],
        MOUSE_SENSITIVITY_RANGE[1],
        MOUSE_SENSITIVITY_STEP,
        SliderFormat::OneDecimal,
    ),
    // 57. `invertMouse`: inverts vertical mouse look on foot and in ground vehicles (`NO`/`YES`, `?invert=`).
    // Default: `false` (`NO`); toggles `NO` / `YES` (`common.no` / `common.yes`, `?invert=`).
    // Inverts vertical mouse look on foot and in ground vehicles.
    OptionSpec::toggle_yes_no(
        "invertMouse",
        "controls",
        "INVERT Y AXIS",
        Some("ifs.gameopt.pc_invert"),
        ApplyMode::Live,
        Some("invert"),
    ),
    // `turretTurnAssist`: the 2005 game's turret "Mouse Turn Assist" (`NO`/`YES`). Default: `true`
    // (`YES`), the game's own: a mouse swept faster than a 2005 turret turns is kept, and the
    // turret turns on after the mouse stops until it has turned that far. `NO`: the turret
    // follows the mouse up to its speed and nothing beyond it is kept. Shown on the `VEHICLE` tab.
    OptionSpec::toggle_yes_no(
        "turretTurnAssist",
        "controls",
        "MOUSE TURN ASSIST",
        None,
        ApplyMode::Live,
        None,
    ),
    OptionSpec::choice(
        "serverBrowserPrivacy", "online", "SERVER BROWSER PRIVACY", None, ApplyMode::Live, None,
        &[
            ChoiceItem::s("standard", "STANDARD"),
            ChoiceItem::s("private", "PRIVATE"),
            ChoiceItem::s("disabled", "DISABLED"),
        ],
    ),
    OptionSpec::toggle("alwaysUseRelay", "online", "ALWAYS USE RELAY", None, ApplyMode::Live, None),
];

/// Keys in [`OPTIONS`] (`OPTION_KEYS`), in exact table order.
pub const OPTION_KEYS: [&str; 90] = [
    // 1..6: Starfighter camera, key binding maps, and flight controls.
    "flightFirstPerson",
    "keyBindings",
    "flightBindings",
    "utilityBindings",
    "flightSensitivity",
    "invertFlightY",
    "flightMouseStyle",
    "flightCursorBounds",
    "flightResponseCurve",
    // 7..13: Game rules, Instant Action bots, battle size, stats line, and 60 Hz tick rate.
    "friendlyFire",
    "aiHeroes",
    "aiDifficulty",
    "aiMode",
    "battleSize",
    "gameplayTips",
    "killFeed",
    "chatDuration",
    "showStats",
    "physicsRate",
    // 14..26: Video quality preset, frame pacing, upscaling, shadows, textures, water, and distance.
    "performancePreset",
    "renderer",
    "vrHudScale",
    "fullscreen",
    "monitor",
    "displayMode",
    "interfaceScale",
    "brightness",
    "contrast",
    "fieldOfView",
    "vehicleFieldOfView",
    "flightFieldOfView",
    "weaponFieldOfView",
    "frameLimit",
    "dynamicResolution",
    "renderScale",
    "upscaler",
    "upscaleSharpness",
    "antialiasing",
    "shadows",
    "ambientOcclusion",
    "anisotropy",
    "textureCompression",
    "waterQuality",
    "viewDistance",
    "farTerrain",
    // 27..32: Surface shading, post-processing, particles, and dynamic character lamp lighting.
    "bumpMapping",
    "softFocus",
    "bloom",
    "bloomSwbf2",
    "vehicleMotionBlur",
    "softParticles",
    "lampLighting",
    // 33..44: Classic vs. Enhanced terrain, foliage, weather, weapons, shields, and death camera.
    "terrainDetail",
    "treeDetail",
    "environmentEffects",
    "oceanEffects",
    "rainEffects",
    "lightningFlashes",
    "boltEffects",
    "arcCasterEffects",
    "sniperEffects",
    "jetpackEffects",
    "exhaustEffects",
    "rocketEffects",
    "saberEffects",
    "droidekaEffects",
    "destructionEffects",
    "footCamera",
    "deathCamera",
    "reticleEffects",
    "spawnCountEffects",
    // 45..55: Master and category volume sliders plus sound engine, output, dynamics, mono, clarity.
    "masterVolume",
    "musicVolume",
    "effectsVolume",
    "voiceVolume",
    "audioLanguage2004",
    "audioLanguage",
    "ambienceVolume",
    "interfaceVolume",
    "audioQuality",
    "audioOutput",
    "audioDynamics",
    "audioMono",
    "audioClarity",
    "enhanceModAudio",
    // 56..57: Ground/vehicle mouse sensitivity and Y-axis inversion.
    "mouseSensitivity",
    "invertMouse",
    "turretTurnAssist",
    "serverBrowserPrivacy",
    "alwaysUseRelay",
];

/// Settings keys edited by the profile screen (`PROFILE_KEYS`).
pub const PROFILE_KEYS: [&str; 1] = ["playerName"];

/// Settings keys edited by the menu theme selector (`THEME_KEYS`).
pub const THEME_KEYS: [&str; 1] = ["menuTheme"];

/// Returns all [`OptionSpec`]s belonging to `page` (`optionsFor(page)`).
///
/// Preserves the declaration order in [`OPTIONS`] for `"game"`, `"video"`, `"audio"`, and `"controls"`.
pub fn options_for(page: &str) -> Vec<&'static OptionSpec> {
    OPTIONS.iter().filter(|o| o.page == page).collect()
}

/// Looks up an [`OptionSpec`] by setting `key` (`optionEntry(key)`).
#[inline]
pub fn option_entry(key: &str) -> Option<&'static OptionSpec> {
    OPTIONS.iter().find(|o| o.key == key)
}

/// Returns when changes to `key` apply (`applies(key)`).
#[inline]
pub fn applies(key: &str) -> Option<ApplyMode> {
    option_entry(key).map(|o| o.apply)
}

/// Resolves a localized string from `strings`, collapsing newlines (`say`).
///
/// Falls back to `fallback` when `key` is `None` or absent from `strings`.
pub fn say(strings: &HashMap<String, String>, key: Option<&str>, fallback: &str) -> String {
    let raw = key
        .and_then(|k| strings.get(k))
        .map(String::as_str)
        .unwrap_or(fallback);
    raw.replace("\r\n", " ").replace('\n', " ").trim().to_string()
}

/// Computes the scaled render resolution string (`"WIDTHxHEIGHT"`, e.g. `"1024x768"`)
/// for `renderScale` (`renderResolution`).
///
/// Multiplies the viewport dimensions `[vw, vh]` by the current `renderScale` setting,
/// clamping each dimension to at least `1` pixel.
pub fn render_resolution(settings: &Settings, viewport: Option<[u32; 2]>) -> Option<String> {
    let [vw, vh] = viewport?;
    if vw == 0 || vh == 0 {
        return None;
    }
    let scale = settings.get_f64("renderScale");
    let s = if scale.is_finite() { scale } else { 1.0 };
    let w = ((vw as f64) * s).round().max(1.0) as u32;
    let h = ((vh as f64) * s).round().max(1.0) as u32;
    Some(format!("{w}x{h}"))
}

/// Evaluates the footer note for `key` (`note` and `NOTES`).
///
/// Checks option-specific dynamic notes first (`renderScale`, `upscaler`, `upscaleSharpness`,
/// `audioQuality`, `audioOutput`, `audioDynamics`, `audioClarity`) and falls back to the
/// [`ApplyMode`] timing note (`Map` or `Battle`) when empty.
pub fn option_note(
    key: &str,
    settings: &Settings,
    _strings: &HashMap<String, String>,
    in_battle: bool,
    viewport: Option<[u32; 2]>,
) -> String {
    let Some(spec) = option_entry(key) else {
        return String::new();
    };
    // The notes of rows with their own (`note`).
    let custom = match key {
        "fullscreen" => "PRESS F11 TO SWITCH BETWEEN FULLSCREEN AND WINDOWED MODE".to_string(),
        "gameplayTips" => "SHOWS CONTROL HINTS IN BATTLE. WARNINGS AND OBJECTIVES ALWAYS SHOW".to_string(),
        "killFeed" => "SHOWS ALL KILL MESSAGES OR ONLY YOUR OWN KILLS AND DEATHS. CHAT AND OBJECTIVES ALWAYS SHOW".to_string(),
        "chatDuration" => "HOW LONG PLAYER CHAT STAYS WITH CHAT CLOSED. KILLS, NOTICES AND SERVER MESSAGES KEEP THEIR TIME".to_string(),
        "enhanceModAudio" => "USE EXTRA DISK SPACE FOR MOD SOUND WHEN INSTALLING OR PREPARING AGAIN. REQUIRES ENHANCED SOUND".to_string(),
        "serverBrowserPrivacy" => match settings.get_string(key).as_str() {
            "standard" => "PING CHECKS CAN REVEAL YOUR IP TO SERVERS EVEN IF YOU RELAY GAMEPLAY",
            "private" => "PING THROUGH A RELAY TO HIDE YOUR IP FROM HOSTS. DIRECT-ONLY PINGS STAY BLANK",
            _ => "SKIP AUTOMATIC PING CHECKS IN THE ONLINE SERVER LIST",
        }.to_string(),
        "alwaysUseRelay" if settings.get_bool(key) =>
            "RELAY ONLINE JOINS. DIRECT-ONLY SERVERS ARE UNAVAILABLE. PINGS ARE SEPARATE".to_string(),
        "alwaysUseRelay" =>
            "ALLOW DIRECT OR RELAYED ONLINE JOINS. A RELAY CAN ADD LAG".to_string(),
        "vrHudScale" => "LARGER PANELS MOVE TOWARD THE EDGES. AIM AND WORLD MARKERS STAY IN PLACE".to_string(),
        "ambientOcclusion" => "SOFT CONTACT SHADOWS ON WGPU. MAP DEFAULT FOLLOWS MOD SETTINGS AND IS OFF ON STOCK MAPS".to_string(),
        "renderScale" if active_renderer_id() == "openxr" =>
            "SCALES THE 3D VIEW FOR EACH EYE. HUD USES THE HEADSET RESOLUTION".to_string(),
        "renderScale" => match (render_resolution(settings, viewport), viewport) {
            (Some(size), Some([vw, vh])) => format!("3D VIEW {}, WINDOW {vw}X{vh}", size.to_uppercase()),
            _ => String::new(),
        },
        "upscaler" => match settings.get_string("upscaler").as_str() {
            "off" | "bilinear" if matches!(active_renderer_id(), "modern" | "openxr") =>
                "LINEAR SCALING OF THE 3D VIEW. HUD STAYS SHARP",
            "spatial" if active_renderer_id() == "openxr" =>
                "SHARPENS EACH EYE AT HEADSET RESOLUTION",
            "temporal" if active_renderer_id() == "openxr" =>
                "REBUILDS DETAIL OVER TIME FOR EACH EYE SEPARATELY",
            "off" => "STRETCHES THE WHOLE PICTURE, HUD INCLUDED: THE CHEAPEST",
            "bilinear" => "STRETCHES THE 3D VIEW, HUD STAYS SHARP: ALMOST AS CHEAP AS OFF",
            "spatial" => "SHARPER STRETCH: ONE EXTRA PASS AT WINDOW SIZE",
            "temporal" => "REBUILDS DETAIL OVER FRAMES: SEVERAL PASSES AT WINDOW SIZE, HEAVY ON OLD GPUS",
            id => DeviceUpscaler::from_id(id).map_or("", |kind| kind.note(settings.get_f64("renderScale"))),
        }
        .to_string(),
        "brightness" => "LIGHTEN OR DARKEN THE GAME WORLD. 100% RESTORES THE ORIGINAL BRIGHTNESS".to_string(),
        "contrast" => "ADJUST THE DIFFERENCE BETWEEN LIGHT AND DARK. 100% RESTORES THE ORIGINAL CONTRAST".to_string(),
        "fieldOfView" => "DEGREES ACROSS A 16:9 SCREEN. 81 IS THE GAME VIEW, WIDER ON WIDE SCREENS".to_string(),
        "footCamera" if settings.get_string(key) == "classic" =>
            "2004 ONLY. TRAILS YOUR SOLDIER LIKE THE ORIGINAL. SHOTS LAND BESIDE THE RETICLE IN FAST TURNS".to_string(),
        "footCamera" => "2004 ONLY. KEEPS UP WITH YOUR SOLDIER AT ONCE. SHOTS LAND ON THE RETICLE".to_string(),
        "monitor" => "THE SCREEN THE GAME FILLS IN FULLSCREEN".to_string(),
        "interfaceScale" => {
            // Keep showing the saved step when the current screen cannot fit it.
            let step = settings.get_string(key);
            let limited = viewport.is_some_and(|size| {
                step.parse::<f64>().is_ok_and(|requested| {
                    requested > crate::effective_interface_scale(size.map(|v| v as i32), 1., &step)
                })
            });
            if limited {
                "SCALE LIMITED TO KEEP THE MENU ON SCREEN".to_string()
            } else {
                "AUTOMATIC FOLLOWS DISPLAY SCALE AND KEEPS HIGH-DENSITY SCREENS READABLE".to_string()
            }
        }
        "vehicleFieldOfView" => "100%: EACH VEHICLE AND TURRET AS THE GAME HAS IT".to_string(),
        "flightFieldOfView" => "100%: EACH STARFIGHTER AS THE GAME HAS IT".to_string(),
        "weaponFieldOfView" => "OFF: YOUR WEAPON KEEPS ITS OWN SIZE IN FIRST PERSON".to_string(),
        _ => String::new(),
    };
    if !custom.is_empty() {
        return custom;
    }
    // The timing note of a change that does not take effect at once (`NOTES`).
    match spec.apply {
        ApplyMode::Map => "TAKES EFFECT WHEN A MAP NEXT LOADS".to_string(),
        ApplyMode::Battle => if in_battle {
            "TAKES EFFECT WHEN A BATTLE STARTS (RESTART MISSION)".to_string()
        } else {
            "TAKES EFFECT WHEN A BATTLE STARTS".to_string()
        },
        ApplyMode::Restart => {
            let (requested, active) = renderer_session();
            let selected = renderer_choice(&settings.get_string("renderer"));
            if selected == active {
                format!("USING {}. RESTART THE GAME TO SWITCH RENDERERS", active.label)
            } else if selected == requested {
                if selected.value == ChoiceVal::Text("openxr") {
                    format!("OPENXR UNAVAILABLE. USING {}. START THE HEADSET AND RESTART", active.label)
                } else {
                    format!("{} UNAVAILABLE. USING {} FOR THIS SESSION", requested.label, active.label)
                }
            } else {
                format!("USING {}. RESTART TO SWITCH TO {}", active.label, selected.label)
            }
        }
        ApplyMode::Fixed => "THE BATTLE ALWAYS RUNS AT 60 HZ".to_string(),
        ApplyMode::Live => String::new(),
    }
}

/// Formats the current value of `spec` in `settings` as display text (`valueText` in `optionRow`).
pub fn format_option_value(
    spec: &OptionSpec,
    settings: &Settings,
    strings: &HashMap<String, String>,
) -> String {
    if needs_fullscreen(spec.key) && !settings.get_bool("fullscreen") {
        return "WINDOWED".into();
    }
    let val = row_value(spec, settings);
    match spec.kind {
        // Look up the matching choice item's localized label, or format raw value as fallback.
        OptionKind::Choice => {
            if let Some(choice) = choices_of(spec).iter().find(|c| c.value.matches(&val)) {
                say(strings, choice.label_key, choice.label)
            } else if spec.key == "displayMode" {
                // The saved mode may belong to another monitor or platform.
                AUTOMATIC_MODE.label.into()
            } else if spec.key == "monitor" {
                // The saved monitor is not plugged in: the desktop picks.
                "AUTOMATIC".into()
            } else if matches!(spec.key, "audioLanguage" | "audioLanguage2004") {
                // A profile may have come from a different installation.
                ORIGINAL.label.to_string()
            } else {
                match val {
                    SettingValue::Text(s) => s.to_ascii_uppercase(),
                    SettingValue::Int(i) => i.to_string(),
                    SettingValue::Number(n) => n.to_string(),
                    SettingValue::Bool(b) => if b { "ON" } else { "OFF" }.to_string(),
                    SettingValue::Bindings(_) => String::new(),
                }
            }
        }
        // Index `0` (`false`) or `1` (`true`) into the spec's toggle labels (`OFF`/`ON` or `NO`/`YES`).
        OptionKind::Toggle => {
            let idx = usize::from(val.as_bool().unwrap_or(false));
            say(strings, spec.toggle_label_keys[idx], spec.toggle_labels[idx])
        }
        // Format numeric slider values via `Percent`, `ScaleX`, or `OneDecimal`.
        OptionKind::Slider => spec.format.format(val.as_f64().unwrap_or(spec.min)),
        // Fixed rows use their static `display` text (e.g. `"60 HZ"`) when provided.
        OptionKind::Fixed => spec
            .display
            .map(str::to_string)
            .unwrap_or_else(|| match val {
                SettingValue::Text(s) => s,
                SettingValue::Int(i) => i.to_string(),
                SettingValue::Number(n) => n.to_string(),
                _ => String::new(),
            }),
        OptionKind::Action => String::new(),
    }
}

/// Steps `spec` in `settings` by `dir` (`-1` or `+1`), matching `optionRow.step`.
///
/// - `Choice`: wraps around `spec.choices` modulo `choices.len()`.
/// - `Toggle`: negates the current boolean value.
/// - `Slider`: increments by `dir * spec.step`, rounds to the nearest step, and clamps to `[min, max]`.
/// - `Fixed` / `Action`: no-op (`returns false`).
pub fn step_option(spec: &OptionSpec, settings: &mut Settings, dir: i32) -> bool {
    let step_dir = if dir < 0 { -1 } else { 1 };
    match spec.kind {
        OptionKind::Choice => {
            if needs_fullscreen(spec.key) && !settings.get_bool("fullscreen") {
                return false;
            }
            let choices = choices_of(spec);
            if choices.len() < 2 {
                return false;
            }
            let current = row_value(spec, settings);
            let idx = choices
                .iter()
                .position(|c| c.value.matches(&current))
                .unwrap_or(0) as isize;
            let len = choices.len() as isize;
            let next = (idx + (step_dir as isize)).rem_euclid(len) as usize;
            settings.set(spec.key, choices[next].value.to_setting_value());
            true
        }
        OptionKind::Toggle => {
            let cur = settings.get_bool(spec.key);
            settings.set(spec.key, !cur);
            true
        }
        OptionKind::Slider => {
            let cur = settings.get_f64(spec.key);
            let next = (cur + (step_dir as f64) * spec.step).clamp(spec.min, spec.max);
            let rounded = ((next / spec.step).round() * spec.step * 1000.0).round() / 1000.0;
            let clamped = rounded.clamp(spec.min, spec.max);
            settings.set(spec.key, clamped);
            true
        }
        OptionKind::Fixed | OptionKind::Action => false,
    }
}

/// Resets all settings on `page` back to their [`crate::settings::DEFAULTS`] values
/// (`resetPage(page, settings)`).
pub fn reset_page(page: &str, settings: &mut Settings) {
    let keys: Vec<&'static str> = options_for(page).into_iter().map(|o| o.key).collect();
    settings.reset_keys(keys);
}

/// Returns true if every preset in `PERFORMANCE_PRESETS` is represented in the
/// `performancePreset` choice list (`PRESET_CHOICES`).
pub fn all_performance_presets_in_choices() -> bool {
    let Some(spec) = option_entry("performancePreset") else {
        return false;
    };
    PERFORMANCE_PRESETS.iter().all(|p| {
        spec.choices
            .iter()
            .any(|c| c.value == ChoiceVal::Text(p.id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{default_for, DEFAULTS};

    #[test]
    fn explains_when_the_saved_scale_is_limited_on_the_current_screen() {
        let mut settings = Settings::new();
        settings.set("interfaceScale", "2");
        let note = |size| option_note("interfaceScale", &settings, &HashMap::new(), false, Some(size));
        assert!(note([1280, 800]).contains("LIMITED"));
        assert!(!note([2560, 1440]).contains("LIMITED"));
        assert_eq!(settings.get_string("interfaceScale"), "2");
    }

    #[test]
    fn every_settings_key_is_present_with_default_and_page() {
        assert_eq!(DEFAULTS.len(), 92);
        for def in DEFAULTS {
            assert!(
                default_for(def.key).is_some(),
                "missing default_for({})",
                def.key
            );
            let in_options = option_entry(def.key).is_some();
            let in_profile = PROFILE_KEYS.contains(&def.key);
            let in_theme = THEME_KEYS.contains(&def.key);
            assert!(
                in_options || in_profile || in_theme,
                "key {} is missing from OPTIONS / PROFILE_KEYS / THEME_KEYS",
                def.key
            );
        }
        assert_eq!(OPTION_KEYS, OPTIONS.each_ref().map(|spec| spec.key));
        for opt in &OPTIONS {
            assert!(
                default_for(opt.key).is_some(),
                "option {} missing in DEFAULTS",
                opt.key
            );
            assert!(!opt.page.is_empty());
            assert!(!opt.kind.as_str().is_empty());
            assert!(!opt.apply.as_str().is_empty());
        }
        assert!(all_performance_presets_in_choices());
    }

    #[test]
    fn mouse_sensitivity_slider_steps_and_formats_down_to_0_1() {
        let spec = option_entry("mouseSensitivity").unwrap();
        assert_eq!(spec.min, 0.1);
        assert_eq!(spec.max, 10.0);
        assert_eq!(spec.step, 0.1);
        assert_eq!(spec.format, SliderFormat::OneDecimal);

        let strings = HashMap::new();
        let mut settings = Settings::new();
        assert_eq!(settings.get_f64("mouseSensitivity"), 5.0);
        assert_eq!(format_option_value(spec, &settings, &strings), "5.0");

        // Step down from 0.5 to 0.1 in exact 0.1 increments and verify clamping at 0.1.
        settings.set("mouseSensitivity", 0.5);
        for (expected, text) in [(0.4, "0.4"), (0.3, "0.3"), (0.2, "0.2"), (0.1, "0.1"), (0.1, "0.1")] {
            assert!(step_option(spec, &mut settings, -1));
            assert_eq!(settings.get_f64("mouseSensitivity"), expected);
            assert_eq!(format_option_value(spec, &settings, &strings), text);
        }
        // Step back up from 0.1 and verify upper bound remains 10.0.
        assert!(step_option(spec, &mut settings, 1));
        assert_eq!(settings.get_f64("mouseSensitivity"), 0.2);
        assert_eq!(format_option_value(spec, &settings, &strings), "0.2");

        settings.set("mouseSensitivity", 9.9);
        assert!(step_option(spec, &mut settings, 1));
        assert_eq!(settings.get_f64("mouseSensitivity"), 10.0);
        assert_eq!(format_option_value(spec, &settings, &strings), "10.0");
        assert!(step_option(spec, &mut settings, 1));
        assert_eq!(settings.get_f64("mouseSensitivity"), 10.0);
    }
}
