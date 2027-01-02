//! Persistent player, video, audio, and control settings (`src/settings.js`,
//! `src/gpu-info.js`, `src/gpu-policy.json`).
//!
//! Ports all 59 keys of `DEFAULTS`, `BATTLE_SIZES`, `PHYSICS_RATES`,
//! `RENDER_SCALE_MIN`, `WORLD_SETTINGS`, `PERFORMANCE_PRESETS`, `PRESET_KEYS`,
//! `ANTIALIASING`, `WATER_QUALITIES`, `VIEW_DISTANCES`, `SHADOW_PRESETS`,
//! `Settings` (`get`, `get_saved`, `set`, `override_value`, `clear_overrides`,
//! `reset`, `reset_keys`, `adopt_hardware_defaults`, `mouse_scale`, desktop
//! `{ complete, values }` and JSON file persistence), and the GPU/CPU hardware
//! classification rules (`classify_gpu`, `is_low_end_cpu`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Minimum render scale slider value (`RENDER_SCALE_MIN = 0.25`).
pub const RENDER_SCALE_MIN: f64 = 0.25;

/// Supported simulation tick rates (`PHYSICS_RATES = ["60"]`).
pub const PHYSICS_RATES: [&str; 1] = ["60"];

/// Settings that belong to the shared battle world rather than an individual client
/// (`WORLD_SETTINGS = ["friendlyFire"]`).
pub const WORLD_SETTINGS: [&str; 1] = ["friendlyFire"];

/// Antialiasing mode identifiers (`ANTIALIASING`).
pub const ANTIALIASING: [&str; 6] = ["off", "fxaa-fast", "fxaa", "2x", "4x", "8x"];

/// Water quality tier identifiers (`WATER_QUALITIES`).
pub const WATER_QUALITIES: [&str; 3] = ["low", "high", "ultra"];

/// View distance multipliers (`VIEW_DISTANCES`).
pub const VIEW_DISTANCES: [(&str, u32); 3] = [("original", 1), ("far", 2), ("max", 4)];

/// Battle size unit caps per team (`BATTLE_SIZES`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BattleSizeCap {
    /// Preset identifier (`"full"`, `"large"`, or `"small"`).
    pub id: &'static str,
    /// Active unit cap per team in Clone Wars (`cw`) era missions.
    pub cw: u32,
    /// Active unit cap per team in Galactic Civil War (`gcw`) era missions.
    pub gcw: u32,
}

/// Battle size presets (`BATTLE_SIZES`).
pub const BATTLE_SIZES: [BattleSizeCap; 3] = [
    // Full 2004 unit count (32 active units per team).
    BattleSizeCap {
        id: "full",
        cw: 32,
        gcw: 32,
    },
    // Reduced battle size (16 active units per team).
    BattleSizeCap {
        id: "large",
        cw: 16,
        gcw: 16,
    },
    // Small battle size for older CPUs (8 active units per team).
    BattleSizeCap {
        id: "small",
        cw: 8,
        gcw: 8,
    },
];

/// Shadow quality preset parameters (`SHADOW_PRESETS`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowPreset {
    /// Preset tier identifier (`"off"`, `"low"`, `"medium"`, `"high"`, or `"ultra"`).
    pub id: &'static str,
    /// Whether shadow map rendering is active.
    pub enabled: bool,
    /// Shadow map resolution in texels (`0`, `512`, `1024`, `2048`, or `4096`).
    pub map_size: u32,
    /// PCF filtering kernel radius multiplier.
    pub radius: f64,
    /// Whether terrain receives and casts cascaded shadows.
    pub terrain: bool,
    /// Whether static scene props cast full-resolution shadows.
    pub objects: bool,
}

/// Shadow quality presets (`SHADOW_PRESETS`).
pub const SHADOW_PRESETS: [ShadowPreset; 5] = [
    // Shadows disabled (`null`).
    ShadowPreset {
        id: "off",
        enabled: false,
        map_size: 0,
        radius: 1.0,
        terrain: false,
        objects: false,
    },
    // Low shadow tier (`512` map size, unit/vehicle casters only).
    ShadowPreset {
        id: "low",
        enabled: true,
        map_size: 512,
        radius: 0.75,
        terrain: false,
        objects: false,
    },
    // Medium shadow tier (`1024` map size, includes terrain shadows).
    ShadowPreset {
        id: "medium",
        enabled: true,
        map_size: 1024,
        radius: 1.0,
        terrain: true,
        objects: false,
    },
    // High shadow tier (`2048` map size, wider filter radius).
    ShadowPreset {
        id: "high",
        enabled: true,
        map_size: 2048,
        radius: 1.5,
        terrain: true,
        objects: false,
    },
    // Ultra shadow tier (`4096` map size, terrain + static object casters).
    ShadowPreset {
        id: "ultra",
        enabled: true,
        map_size: 4096,
        radius: 2.5,
        terrain: true,
        objects: true,
    },
];

/// Quality preset bundle (`PERFORMANCE_PRESETS`).
///
/// Selecting a named preset in [`Settings::set`] cascades all 27 fields below
/// onto their corresponding keys in [`PRESET_KEYS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerformancePreset {
    /// Preset identifier (`"minimum"`, `"performance"`, `"balanced"`, or `"quality"`).
    pub id: &'static str,
    /// 3D viewport resolution multiplier (`renderScale`).
    pub render_scale: f64,
    /// Upscaling preference. The active renderer determines which options are available.
    pub upscaler: &'static str,
    /// Adaptive resolution target (`dynamicResolution`: `"0"`, `"30"` or `"60"`).
    pub dynamic_resolution: &'static str,
    /// Antialiasing mode (`antialiasing`: `"off"`, `"fxaa-fast"`, `"fxaa"`, `"4x"`).
    pub antialiasing: &'static str,
    /// Shadow map quality tier (`shadows`: `"off"`, `"low"`, `"medium"`, `"high"`).
    pub shadows: &'static str,
    /// Texture anisotropic filtering level (`anisotropy`: `1`, `2`, `8`, `16`).
    pub anisotropy: i64,
    /// Normal-mapped surface relief (`bumpMapping`).
    pub bump_mapping: bool,
    /// 2004 map soft-focus blur pass (`softFocus`).
    pub soft_focus: bool,
    /// HDR emissive bloom (`bloom`).
    pub bloom: bool,
    /// High-speed vehicle radial blur (`vehicleMotionBlur`).
    pub vehicle_motion_blur: bool,
    /// Depth-feathered soft particles (`softParticles`).
    pub soft_particles: bool,
    /// Dynamic point lights on characters (`lampLighting`).
    pub lamp_lighting: bool,
    /// Water reflection quality (`waterQuality`: `"low"`, `"high"`, `"ultra"`).
    pub water_quality: &'static str,
    /// Tree foliage detail (`treeDetail`: `"original"` or `"enhanced"`).
    pub tree_detail: &'static str,
    /// Droideka shield shader (`droidekaEffects`: `"classic"` or `"enhanced"`).
    pub droideka_effects: &'static str,
    /// Droid/vehicle destruction debris (`destructionEffects`: `"classic"` or `"enhanced"`).
    pub destruction_effects: &'static str,
    /// Jetpack thruster plumes (`jetpackEffects`: `"classic"` or `"enhanced"`).
    pub jetpack_effects: &'static str,
    /// Craft engine exhaust (`exhaustEffects`: `"classic"` or `"enhanced"`).
    pub exhaust_effects: &'static str,
    /// 2005 rockets, missiles, torpedoes and bombs in flight and their explosions
    /// (`rocketEffects`: `"classic"` or `"enhanced"`).
    pub rocket_effects: &'static str,
    /// 2005 lightsaber glow and swing trails (`saberEffects`: `"classic"` or `"enhanced"`).
    pub saber_effects: &'static str,
    /// Water splashes and steam (`environmentEffects`: `"classic"` or `"enhanced"`).
    pub environment_effects: &'static str,
    /// Weather rain streaks (`rainEffects`: `"classic"` or `"enhanced"`).
    pub rain_effects: &'static str,
    /// Ocean and sky horizon shaders (`oceanEffects`: `"classic"` or `"enhanced"`).
    pub ocean_effects: &'static str,
    /// Blaster bolt rendering (`boltEffects`: `"classic"` or `"enhanced"`).
    pub bolt_effects: &'static str,
    /// Arc caster lightning (`arcCasterEffects`: `"classic"` or `"enhanced"`).
    pub arc_caster_effects: &'static str,
    /// Sniper beam trails (`sniperEffects`: `"classic"` or `"enhanced"`).
    pub sniper_effects: &'static str,
    /// Terrain sun-and-slope shading (`terrainDetail`: `"original"` or `"enhanced"`).
    pub terrain_detail: &'static str,
    /// Near-scene full-detail view distance (`viewDistance`: `"short"`, `"original"`, `"far"`, `"max"`).
    pub view_distance: &'static str,
    /// Distant terrain triangle density (`farTerrain`: `"full"` or `"reduced"`).
    pub far_terrain: &'static str,
}

impl PerformancePreset {
    /// Returns the preset value for `key` if `key` is one of [`PRESET_KEYS`].
    pub fn value_for(&self, key: &str) -> Option<SettingValue> {
        Some(match key {
            "renderScale" => SettingValue::Number(self.render_scale),
            "upscaler" => SettingValue::Text(self.upscaler.to_string()),
            "dynamicResolution" => SettingValue::Text(self.dynamic_resolution.to_string()),
            "antialiasing" => SettingValue::Text(self.antialiasing.to_string()),
            "shadows" => SettingValue::Text(self.shadows.to_string()),
            "anisotropy" => SettingValue::Int(self.anisotropy),
            "bumpMapping" => SettingValue::Bool(self.bump_mapping),
            "softFocus" => SettingValue::Bool(self.soft_focus),
            "bloom" => SettingValue::Bool(self.bloom),
            "vehicleMotionBlur" => SettingValue::Bool(self.vehicle_motion_blur),
            "softParticles" => SettingValue::Bool(self.soft_particles),
            "lampLighting" => SettingValue::Bool(self.lamp_lighting),
            "waterQuality" => SettingValue::Text(self.water_quality.to_string()),
            "treeDetail" => SettingValue::Text(self.tree_detail.to_string()),
            "droidekaEffects" => SettingValue::Text(self.droideka_effects.to_string()),
            "destructionEffects" => SettingValue::Text(self.destruction_effects.to_string()),
            "jetpackEffects" => SettingValue::Text(self.jetpack_effects.to_string()),
            "exhaustEffects" => SettingValue::Text(self.exhaust_effects.to_string()),
            "rocketEffects" => SettingValue::Text(self.rocket_effects.to_string()),
            "saberEffects" => SettingValue::Text(self.saber_effects.to_string()),
            "environmentEffects" => SettingValue::Text(self.environment_effects.to_string()),
            "rainEffects" => SettingValue::Text(self.rain_effects.to_string()),
            "oceanEffects" => SettingValue::Text(self.ocean_effects.to_string()),
            "boltEffects" => SettingValue::Text(self.bolt_effects.to_string()),
            "arcCasterEffects" => SettingValue::Text(self.arc_caster_effects.to_string()),
            "sniperEffects" => SettingValue::Text(self.sniper_effects.to_string()),
            "terrainDetail" => SettingValue::Text(self.terrain_detail.to_string()),
            "viewDistance" => SettingValue::Text(self.view_distance.to_string()),
            "farTerrain" => SettingValue::Text(self.far_terrain.to_string()),
            _ => return None,
        })
    }
}

/// All four named quality presets (`minimum`, `performance`, `balanced`, `quality`)
/// from `PERFORMANCE_PRESETS`.
pub const PERFORMANCE_PRESETS: [PerformancePreset; 4] = [
    PerformancePreset {
        id: "minimum",
        render_scale: 0.5,
        upscaler: "off",
        dynamic_resolution: "30",
        antialiasing: "off",
        shadows: "off",
        // 4x anisotropic filtering keeps floors and roads sharp into the distance; on an Intel HD 2000 it
        // costs about 1.4 ms a frame at 960x540, and 2x costs nearly as much for less.
        anisotropy: 4,
        bump_mapping: false,
        soft_focus: false,
        bloom: false,
        vehicle_motion_blur: false,
        soft_particles: false,
        lamp_lighting: false,
        water_quality: "low",
        tree_detail: "original",
        droideka_effects: "classic",
        destruction_effects: "classic",
        jetpack_effects: "classic",
        exhaust_effects: "classic",
        rocket_effects: "classic",
        saber_effects: "classic",
        environment_effects: "classic",
        rain_effects: "classic",
        ocean_effects: "classic",
        bolt_effects: "classic",
        arc_caster_effects: "classic",
        sniper_effects: "classic",
        terrain_detail: "original",
        // The 2004 game's shortest view distance: the map's geometry hands over to the far scene at its short
        // range; units, vehicles and posts still draw out to the authored range.
        view_distance: "short",
        far_terrain: "reduced",
    },
    PerformancePreset {
        id: "performance",
        render_scale: 0.75,
        upscaler: "bilinear",
        dynamic_resolution: "30",
        antialiasing: "fxaa-fast",
        shadows: "off",
        anisotropy: 4,
        bump_mapping: false,
        soft_focus: false,
        bloom: false,
        vehicle_motion_blur: false,
        soft_particles: false,
        lamp_lighting: false,
        water_quality: "low",
        tree_detail: "original",
        droideka_effects: "classic",
        destruction_effects: "classic",
        jetpack_effects: "classic",
        exhaust_effects: "classic",
        rocket_effects: "classic",
        saber_effects: "classic",
        environment_effects: "classic",
        rain_effects: "classic",
        ocean_effects: "classic",
        bolt_effects: "classic",
        arc_caster_effects: "classic",
        sniper_effects: "classic",
        terrain_detail: "original",
        view_distance: "original",
        far_terrain: "full",
    },
    PerformancePreset {
        id: "balanced",
        render_scale: 1.0,
        upscaler: "temporal",
        dynamic_resolution: "60",
        antialiasing: "fxaa",
        shadows: "low",
        anisotropy: 8,
        bump_mapping: true,
        soft_focus: true,
        bloom: true,
        vehicle_motion_blur: false,
        soft_particles: true,
        lamp_lighting: true,
        water_quality: "low",
        tree_detail: "original",
        droideka_effects: "enhanced",
        destruction_effects: "enhanced",
        jetpack_effects: "enhanced",
        exhaust_effects: "enhanced",
        rocket_effects: "enhanced",
        saber_effects: "classic",
        environment_effects: "classic",
        rain_effects: "classic",
        ocean_effects: "classic",
        bolt_effects: "enhanced",
        arc_caster_effects: "enhanced",
        sniper_effects: "enhanced",
        terrain_detail: "enhanced",
        view_distance: "original",
        far_terrain: "full",
    },
    PerformancePreset {
        id: "quality",
        render_scale: 1.0,
        upscaler: "temporal",
        dynamic_resolution: "0",
        antialiasing: "4x",
        shadows: "high",
        anisotropy: 16,
        bump_mapping: true,
        soft_focus: true,
        bloom: true,
        vehicle_motion_blur: true,
        soft_particles: true,
        lamp_lighting: true,
        water_quality: "high",
        tree_detail: "enhanced",
        droideka_effects: "enhanced",
        destruction_effects: "enhanced",
        jetpack_effects: "enhanced",
        exhaust_effects: "enhanced",
        rocket_effects: "enhanced",
        saber_effects: "classic",
        environment_effects: "enhanced",
        rain_effects: "enhanced",
        ocean_effects: "enhanced",
        bolt_effects: "enhanced",
        arc_caster_effects: "enhanced",
        sniper_effects: "enhanced",
        terrain_detail: "enhanced",
        view_distance: "original",
        far_terrain: "full",
    },
];

/// Looks up a [`PerformancePreset`] by id (`"minimum"`, `"performance"`, `"balanced"`, `"quality"`).
#[inline]
pub fn performance_preset(id: &str) -> Option<&'static PerformancePreset> {
    PERFORMANCE_PRESETS.iter().find(|p| p.id == id)
}

/// Keys governed by [`PERFORMANCE_PRESETS`] (`PRESET_KEYS`).
///
/// Modifying any key in this list while `performancePreset` is set to a named
/// preset (`minimum`, `performance`, `balanced`, `quality`) flips `performancePreset`
/// back to `"custom"`.
pub const PRESET_KEYS: [&str; 29] = [
    // Resolution scaling, upscaling, antialiasing, shadows, and texture filtering.
    "renderScale",
    "upscaler",
    "dynamicResolution",
    "antialiasing",
    "shadows",
    "anisotropy",
    // Surface normal mapping, post-process blur/bloom, soft particles, and character lights.
    "bumpMapping",
    "softFocus",
    "bloom",
    "vehicleMotionBlur",
    "softParticles",
    "lampLighting",
    // Water reflections, foliage, shields, destruction, jetpacks, and weather/sky shaders.
    "waterQuality",
    "treeDetail",
    "droidekaEffects",
    "destructionEffects",
    "jetpackEffects",
    "exhaustEffects",
    "rocketEffects",
    "saberEffects",
    "environmentEffects",
    "rainEffects",
    "oceanEffects",
    // Weapon traces, terrain shading, death camera, near view distance, and far terrain.
    "boltEffects",
    "arcCasterEffects",
    "sniperEffects",
    "terrainDetail",
    "viewDistance",
    "farTerrain",
];

/// Static default value in [`DEFAULTS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DefaultVal {
    /// Boolean default (`true` or `false`).
    Bool(bool),
    /// Integer default (such as `anisotropy: 16`).
    Int(i64),
    /// Floating-point default (such as `renderScale: 1.0` or `masterVolume: 0.8`).
    Number(f64),
    /// Static string literal default (such as `"custom"`, `"high"`, or `"PLAYER 1"`).
    Text(&'static str),
    /// Empty custom key-binding map (`{}`).
    Bindings,
}

impl DefaultVal {
    /// Converts this static default into an owned [`SettingValue`].
    #[inline]
    pub fn to_setting_value(self) -> SettingValue {
        match self {
            Self::Bool(v) => SettingValue::Bool(v),
            Self::Int(v) => SettingValue::Int(v),
            Self::Number(v) => SettingValue::Number(v),
            Self::Text(v) => SettingValue::Text(v.to_string()),
            Self::Bindings => SettingValue::Bindings(BTreeMap::new()),
        }
    }
}

/// Entry in [`DEFAULTS`] pairing a setting key with its default value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingDefault {
    /// Setting identifier in `src/settings.js` `DEFAULTS`.
    pub key: &'static str,
    /// Typed compile-time default value.
    pub value: DefaultVal,
}

impl SettingDefault {
    /// Constructs a boolean setting default.
    const fn b(key: &'static str, v: bool) -> Self {
        Self {
            key,
            value: DefaultVal::Bool(v),
        }
    }
    /// Constructs an integer setting default.
    const fn i(key: &'static str, v: i64) -> Self {
        Self {
            key,
            value: DefaultVal::Int(v),
        }
    }
    /// Constructs a floating-point setting default.
    const fn n(key: &'static str, v: f64) -> Self {
        Self {
            key,
            value: DefaultVal::Number(v),
        }
    }
    /// Constructs a string setting default.
    const fn s(key: &'static str, v: &'static str) -> Self {
        Self {
            key,
            value: DefaultVal::Text(v),
        }
    }
    /// Constructs an empty bindings-map setting default (`{}`).
    const fn map(key: &'static str) -> Self {
        Self {
            key,
            value: DefaultVal::Bindings,
        }
    }
}

/// Ground/vehicle mouse sensitivity slider bounds (`0.1..=10.0`, default `5.0`, step `0.1`).
pub const MOUSE_SENSITIVITY_RANGE: [f64; 2] = [0.1, 10.0];
pub const MOUSE_SENSITIVITY_DEFAULT: f64 = 5.0;
pub const MOUSE_SENSITIVITY_STEP: f64 = 0.1;

/// Shared scene controls. A value of 1 preserves the original picture.
pub const PICTURE_RANGE: [f64; 2] = [0.5, 1.5];

fn picture_value(value: f64) -> f64 {
    if value.is_finite() { value.clamp(PICTURE_RANGE[0], PICTURE_RANGE[1]) } else { 1. }
}

/// Scale of the instruments relative to the headset's usable field of view.
pub const VR_HUD_RANGE: [f64; 2] = [0.8, 1.2];

pub fn vr_hud_scale(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(VR_HUD_RANGE[0], VR_HUD_RANGE[1])
    } else {
        1.
    }
}

/// Settings a complete record writes only when changed, so an untouched
/// profile keeps the released build's bytes.
pub const UNWRITTEN_AT_DEFAULT: [&str; 29] = [
    "flightMouseStyle",
    "flightCursorBounds",
    "utilityBindings",
    "monitor",
    "enhanceModAudio",
    "serverBrowserPrivacy",
    "alwaysUseRelay",
    "bloomSwbf2",
    "lightningFlashes",
    "footCamera",
    "reticleEffects",
    "spawnCountEffects",
    "saberEffects",
    "fieldOfView",
    "vehicleFieldOfView",
    "flightFieldOfView",
    "weaponFieldOfView",
    "interfaceScale",
    "brightness",
    "contrast",
    "turretTurnAssist",
    "renderer",
    "vrHudScale",
    "ambientOcclusion",
    "audioLanguage2004",
    "audioLanguage",
    "gameplayTips",
    "killFeed",
    "chatDuration",
];

/// Resolves the effective logical UI scale factor from physical window dimensions,
/// compositor display scale, and the `interfaceScale` setting (`"auto"` or a step
/// such as `"0.75"`, `"1"`, `"1.25"`, `"1.5"`, `"1.75"`, `"2"`).
///
/// Under `"auto"`, windows up to 1080 lines tall at display scale 1 keep `1.0` so
/// 4:3 and 16:9 1080p layouts keep their exact proportions, while HiDPI compositor
/// scales and unscaled high-resolution panels above 1080p scale proportionally.
pub fn effective_interface_scale(phys_size: [i32; 2], display_scale: f64, setting: &str) -> f64 {
    let phys_w = phys_size[0].max(1) as f64;
    let phys_h = phys_size[1].max(1) as f64;
    let display = if display_scale.is_finite() && display_scale > 0.0 {
        display_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    // Keep room for the server filters, the battle picker and the controls list.
    // A 1280x800 handheld reporting 2x would otherwise get a 640x400 menu.
    // Limit the *effective* scale, so docking restores the player's choice.
    // A window already smaller than the layout keeps its native pixels.
    let max_safe = (phys_w / 1024.0).min(phys_h / 640.0).max(1.0);
    let auto_scale = display.max((phys_h / 1080.0).max(1.0));
    let chosen = if setting.is_empty() || setting.eq_ignore_ascii_case("auto") {
        auto_scale
    } else if let Ok(v) = setting.parse::<f64>() {
        if v.is_finite() && v > 0.0 {
            v
        } else {
            auto_scale
        }
    } else {
        auto_scale
    };
    chosen.clamp(0.75, max_safe)
}

/// 2005 looks a profile takes from its video preset until the player chooses one, and
/// writes only once they differ from the preset's (engine exhaust, rockets).
pub const PRESET_FOLLOWERS: [&str; 2] = ["exhaustEffects", "rocketEffects"];

/// The field of view settings, which a profile writes only once the player changes them.
pub const FIELD_OF_VIEW_KEYS: [&str; 4] = ["fieldOfView", "vehicleFieldOfView", "flightFieldOfView", "weaponFieldOfView"];

pub const DEFAULTS: [SettingDefault; 92] = [
    SettingDefault::b("enhanceModAudio", false),
    SettingDefault::s("serverBrowserPrivacy", "standard"),
    SettingDefault::b("alwaysUseRelay", false),
    // Simulation rate (`"60"` Hz fixed tick) and video preset / pacing / upscaling.
    // 1. Fixed 60 Hz gameplay simulation tick rate.
    SettingDefault::s("physicsRate", "60"),
    // 2. Active rendering preset (`"custom"`, `"minimum"`, `"performance"`, `"balanced"`, `"quality"`).
    SettingDefault::s("performancePreset", "custom"),
    // Both games use the same graphics device. A quality preset never changes it.
    SettingDefault::s("renderer", "opengl"),
    SettingDefault::n("vrHudScale", 1.0),
    // 3. Frame pacing limit (`"0"` follows display refresh rate).
    SettingDefault::s("frameLimit", "0"),
    // 4. Adaptive resolution target frame rate (`"0"` disables dynamic scaling).
    SettingDefault::s("dynamicResolution", "0"),
    // 5. 3D viewport render resolution multiplier (`0.25..2.0`).
    SettingDefault::n("renderScale", 1.0),
    // 6. 3D frame upscaler. Device-specific preferences survive renderer changes.
    SettingDefault::s("upscaler", "temporal"),
    // 7. Contrast-adaptive sharpening strength (`0.0..1.0`).
    SettingDefault::n("upscaleSharpness", 0.4),
    // Texture compression, antialiasing, shadow maps, and anisotropic filtering.
    // 8. KTX2/Basis GPU texture compression on map load.
    SettingDefault::b("textureCompression", true),
    // 9. Edge antialiasing mode (`"off"`, `"fxaa-fast"`, `"fxaa"`, `"2x"`, `"4x"`, `"8x"`).
    SettingDefault::s("antialiasing", "4x"),
    // 10. Cascaded shadow map quality tier (`"off"`, `"low"`, `"medium"`, `"high"`, `"ultra"`).
    SettingDefault::s("shadows", "high"),
    // A prepared 2005 look can request occlusion. Stock maps opt in via Video.
    SettingDefault::s("ambientOcclusion", "map"),
    // 11. Texture filtering anisotropy level (`1`, `2`, `4`, `8`, `16`).
    SettingDefault::i("anisotropy", 16),
    // Surface shading, post-processing blur/bloom, soft particles, and character lamp lights.
    // 12. Normal-mapped surface relief on models and terrain.
    SettingDefault::b("bumpMapping", true),
    // 13. Original 2004 map soft-focus post-process blur.
    SettingDefault::b("softFocus", true),
    // 14. Emissive HDR bloom and glow post-processing.
    SettingDefault::b("bloom", true),
    // 14b. The 2005 game's Light Bloom, a map's own bloom in a 2005 battle. On, as the 2005 game
    // starts on every PC that can run it; no quality preset changes it.
    SettingDefault::b("bloomSwbf2", true),
    // 15. High-speed radial motion blur in vehicles and starfighters.
    SettingDefault::b("vehicleMotionBlur", true),
    // 16. Depth-feathered soft particle billboards.
    SettingDefault::b("softParticles", true),
    // 17. Dynamic point-light illumination on characters.
    SettingDefault::b("lampLighting", true),
    // Water reflections, foliage, shields, destruction, weather, and weapon/camera effects.
    // 18. Water reflection tier (`"low"`, `"high"` screen-space, `"ultra"` planar).
    SettingDefault::s("waterQuality", "high"),
    // 19. Tree and foliage detail (`"original"` vs. `"enhanced"`).
    SettingDefault::s("treeDetail", "enhanced"),
    // 20. Droideka shield refraction shader (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("droidekaEffects", "enhanced"),
    // 21. Droid/vehicle destruction sparks and hot debris (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("destructionEffects", "enhanced"),
    // 22. Jetpack thruster plumes and lighting (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("jetpackEffects", "enhanced"),
    SettingDefault::s("exhaustEffects", "enhanced"),
    // 2005 rockets, missiles, torpedoes and bombs and their explosions (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("rocketEffects", "enhanced"),
    SettingDefault::s("saberEffects", "classic"),
    // 23. Water splashes, mist, and steam emitters (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("environmentEffects", "enhanced"),
    // 24. Weather rain streaks and surface ripples (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("rainEffects", "enhanced"),
    // Lightning lights the map, as in both games; off for players whom flashes harm.
    SettingDefault::b("lightningFlashes", true),
    // 25. Ocean wave and sky horizon shaders (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("oceanEffects", "enhanced"),
    // 26. Blaster bolt rendering (`"classic"` strips vs. `"enhanced"` lit plasma).
    SettingDefault::s("boltEffects", "enhanced"),
    // 27. Arc caster lightning (`"classic"` ribbons vs. `"enhanced"` chaining arcs).
    SettingDefault::s("arcCasterEffects", "enhanced"),
    // 28. Sniper rifle beam trails and impact sparks (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("sniperEffects", "enhanced"),
    // 29. Terrain sun-and-slope shading (`"original"` vs. `"enhanced"`).
    SettingDefault::s("terrainDetail", "enhanced"),
    // 30. Post-death camera (`"classic"` framing vs. `"enhanced"` kill-shot replay).
    SettingDefault::s("deathCamera", "enhanced"),
    // The 2004 third-person camera on foot: trailing him (`"classic"`) or keeping up at once (`"enhanced"`).
    SettingDefault::s("footCamera", "enhanced"),
    // 30a. The 2004 aiming reticles: sharp traced outlines and state motion (`"classic"` vs. `"enhanced"`).
    SettingDefault::s("reticleEffects", "enhanced"),
    // 30a2. The 2005 spawn wave count in a server battle: still, as the game shows it (`"classic"`), or moving
    // (`"enhanced"`).
    SettingDefault::s("spawnCountEffects", "enhanced"),
    // 30b. On-foot field of view: the degrees a 16:9 window shows across a soldier's chase view
    // (`65..120`; 81 is both games' 4:3 view keeping its height on a wider window).
    SettingDefault::n("fieldOfView", 81.0),
    // 30c. Vehicle and turret views: a scale on each vehicle's own angle (`0.75..1.5`).
    SettingDefault::n("vehicleFieldOfView", 1.0),
    // 30d. Starfighter views: a scale on each craft's own angle (`0.75..1.5`).
    SettingDefault::n("flightFieldOfView", 1.0),
    // 30e. First-person weapon and arms follow the on-foot field of view (off: their own angle).
    SettingDefault::b("weaponFieldOfView", false),
    // Starfighter steering tuning, cockpit camera preference, and custom key binding maps.
    // 31. Starfighter steering sensitivity multiplier (`0.2..3.0`).
    SettingDefault::n("flightSensitivity", 1.0),
    // 32. Starfighter vertical pitch axis inversion.
    SettingDefault::b("invertFlightY", false),
    SettingDefault::s("flightMouseStyle", "classic"),
    SettingDefault::n("flightCursorBounds", 1.0),
    // 33. Starfighter steering response curve exponent (`1.0..3.0`).
    SettingDefault::n("flightResponseCurve", 1.35),
    // 34. Starfighter cockpit first-person camera preference.
    SettingDefault::b("flightFirstPerson", false),
    // 35. Player-overridden infantry and vehicle key bindings (`{}`).
    SettingDefault::map("keyBindings"),
    // 36. Player-overridden starfighter key bindings (`{}`).
    SettingDefault::map("flightBindings"),
    SettingDefault::map("utilityBindings"),
    // Near-scene draw distance, distant terrain LOD, mouse look tuning, and HUD stats line.
    // 37. Near-scene full-detail view distance (`"original"`, `"far"`, `"max"`).
    SettingDefault::s("viewDistance", "original"),
    // The host supplies the window mode when this profile has no explicit preference.
    SettingDefault::b("fullscreen", true),
    // The monitor the full screen fills (`"auto"`, or its name as the system gives it).
    SettingDefault::s("monitor", "auto"),
    // 37b. Full-screen output resolution (`"desktop"`, or `"WxH"`: one of the monitor's modes).
    SettingDefault::s("displayMode", "desktop"),
    // 37c. Interface scale (`"auto"` follows display scale and high-resolution panels, or a manual step).
    SettingDefault::s("interfaceScale", "auto"),
    SettingDefault::n("brightness", 1.0),
    SettingDefault::n("contrast", 1.0),
    // 38. Distant terrain mesh density (`"full"` or `"reduced"`).
    SettingDefault::s("farTerrain", "full"),
    // 39. Ground/vehicle mouse sensitivity slider (`0.1..10.0`, neutral `5.0`).
    SettingDefault::n("mouseSensitivity", MOUSE_SENSITIVITY_DEFAULT),
    // 40. Ground/vehicle vertical mouse look inversion.
    SettingDefault::b("invertMouse", false),
    // 40b. The 2005 turret's Mouse Turn Assist (the game's default: on).
    SettingDefault::b("turretTurnAssist", true),
    // Both games' control hints in battle.
    SettingDefault::b("gameplayTips", true),
    // Both games' kill feed filter (`"all"` or `"own"`).
    SettingDefault::s("killFeed", "all"),
    // How long both games keep player chat on screen (`"standard"` or `"long"`).
    SettingDefault::s("chatDuration", "standard"),
    // 41. Top-right FPS and frame-timing stats line visibility.
    SettingDefault::b("showStats", true),
    // Profile name (`PROFILE MANAGEMENT`) and front-end visual theme (`"bf1"`, `"bf2"`, `"eternal"`).
    // 42. Profile display name (`PROFILE MANAGEMENT`).
    SettingDefault::s("playerName", "PLAYER 1"),
    // 43. Front-end menu color theme (`"bf1"`, `"bf2"`, or `"eternal"`).
    SettingDefault::s("menuTheme", "eternal"),
    // Battle rules (`friendlyFire`), Instant Action bots (`aiMode`, `aiDifficulty`, `aiHeroes`), and `battleSize`.
    // 44. Friendly fire damage rule (`WORLD_SETTINGS`).
    SettingDefault::b("friendlyFire", true),
    // 45. Instant Action bot mode (`"off"`, `"classic"`, `"enhanced"`): bots on with the
    // Enhanced AI for a new profile; a saved choice stays as the player left it.
    SettingDefault::s("aiMode", "enhanced"),
    // 46. Instant Action bot difficulty (`"easy"`, `"medium"`, `"hard"`).
    SettingDefault::s("aiDifficulty", "medium"),
    // 47. Instant Action faction hero NPC spawning.
    SettingDefault::b("aiHeroes", false),
    // 48. Single-player unit cap scale (`"full"`, `"large"`, `"small"`).
    SettingDefault::s("battleSize", "full"),
    // Audio engine stage, speaker layout, dynamic range, mono fold, clarity, and 6 volume buses.
    // 49. Sound engine stage (`"enhanced"` 3D acoustics vs. `"original"` stereo mix).
    SettingDefault::s("audioQuality", "enhanced"),
    // 50. Speaker/headphone channel layout (`"auto"`, `"headphones"`, `"stereo"`, `"5.1"`, `"7.1"`, `"7.1.4"`).
    SettingDefault::s("audioOutput", "auto"),
    // 51. Audio dynamic range profile (`"home"`, `"normal"`, `"night"`).
    SettingDefault::s("audioDynamics", "normal"),
    // 52. Mono channel downmix toggle.
    SettingDefault::b("audioMono", false),
    // 53. High-frequency clarity stage in enhanced audio mode.
    SettingDefault::b("audioClarity", true),
    // 54. Master audio bus gain (`0.0..1.0`, default `0.8`).
    SettingDefault::n("masterVolume", 0.8),
    // 55. Sound effects bus gain (`0.0..1.0`).
    SettingDefault::n("effectsVolume", 1.0),
    // 56. Music soundtrack bus gain (`0.0..1.0`).
    SettingDefault::n("musicVolume", 1.0),
    // 57. Voice and announcer speech bus gain (`0.0..1.0`).
    SettingDefault::n("voiceVolume", 1.0),
    // Each game uses its own original speech until a voice pack is selected.
    SettingDefault::s("audioLanguage2004", ""),
    SettingDefault::s("audioLanguage", ""),
    // 58. Environmental ambience bus gain (`0.0..1.0`).
    SettingDefault::n("ambienceVolume", 1.0),
    // 59. Menu and HUD interface sound bus gain (`0.0..1.0`).
    SettingDefault::n("interfaceVolume", 1.0),
];

/// Optional native profile keys admitted only on a marked Battlefront II record.
pub const SWBF2_GROUND_BINDINGS: &str = "keyBindingsSwbf2";
pub const SWBF2_FLIGHT_BINDINGS: &str = "flightBindingsSwbf2";
pub const SWBF2_BINDINGS: [&str; 2] = [SWBF2_GROUND_BINDINGS, SWBF2_FLIGHT_BINDINGS];

/// Looks up the default value for `key` in [`DEFAULTS`].
#[inline]
pub fn default_for(key: &str) -> Option<DefaultVal> {
    DEFAULTS.iter().find(|d| d.key == key).map(|d| d.value)
}

/// Dynamic setting value stored in [`Settings`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    /// Boolean toggle setting (`true` / `false`).
    Bool(bool),
    /// Integer choice setting (`anisotropy`).
    Int(i64),
    /// Floating-point slider setting (`renderScale`, volumes, sensitivities).
    Number(f64),
    /// String choice or profile/theme identifier.
    Text(String),
    /// Action-to-keycodes override map (`keyBindings` and `flightBindings`).
    Bindings(BTreeMap<String, Vec<String>>),
}

impl SettingValue {
    /// Returns `self` as a `bool` if it is a boolean.
    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Returns `self` as an `f64` if it is numeric (`Int` or `Number`).
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// Returns `self` as an `i64` if it is an integer or whole number.
    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            Self::Number(n) => Some(n.round() as i64),
            _ => None,
        }
    }

    /// Returns `self` as a `&str` if it is text.
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns `self` as a bindings map if it is `Bindings`.
    #[inline]
    pub fn as_bindings(&self) -> Option<&BTreeMap<String, Vec<String>>> {
        match self {
            Self::Bindings(m) => Some(m),
            _ => None,
        }
    }

    /// Converts this value to a [`serde_json::Value`].
    ///
    /// Whole floating-point numbers (such as `1.0` or `5.0`) are serialized as JSON
    /// integers so desktop snapshots match JavaScript `JSON.stringify` output.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Bool(b) => Value::Bool(*b),
            Self::Int(i) => Value::from(*i),
            Self::Number(n) => {
                // Emit integer JSON tokens for exact whole numbers (`1.0` -> `1`).
                if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                    Value::from(*n as i64)
                } else {
                    Value::from(*n)
                }
            }
            Self::Text(s) => Value::String(s.clone()),
            // Serialize custom bindings as `{ "<action>": ["<code1>", ...] }`.
            Self::Bindings(map) => {
                let mut out = Map::new();
                for (k, v) in map {
                    out.insert(
                        k.clone(),
                        Value::Array(v.iter().cloned().map(Value::String).collect()),
                    );
                }
                Value::Object(out)
            }
        }
    }

    /// Parses a [`serde_json::Value`] into a [`SettingValue`] matching the expected type of `default`.
    ///
    /// Returns `None` if `val` does not match the variant of `default`, keeping
    /// corrupted or mismatched storage values from overwriting valid defaults.
    pub fn from_json_typed(val: &Value, default: DefaultVal) -> Option<Self> {
        match default {
            // Boolean settings accept only JSON booleans.
            DefaultVal::Bool(_) => val.as_bool().map(Self::Bool),
            // Integer settings accept JSON integers or rounded floats.
            DefaultVal::Int(_) => val
                .as_i64()
                .or_else(|| val.as_f64().map(|n| n.round() as i64))
                .map(Self::Int),
            // Floating-point settings accept any JSON number.
            DefaultVal::Number(_) => val.as_f64().map(Self::Number),
            // Text settings accept only JSON strings.
            DefaultVal::Text(_) => val.as_str().map(|s| Self::Text(s.to_string())),
            // Binding maps accept JSON objects mapping action names to string arrays.
            DefaultVal::Bindings => {
                let obj = val.as_object()?;
                let mut map = BTreeMap::new();
                for (k, v) in obj {
                    if let Some(arr) = v.as_array() {
                        let codes: Vec<String> = arr
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect();
                        // Only an explicit [] clears a binding. A damaged array such as
                        // [null] must not turn into a permanent unbind on the next save.
                        // Keep unknown, nonblank codes for profiles shared across versions.
                        if arr.is_empty() || codes.iter().any(|code| !code.trim().is_empty()) {
                            map.insert(k.clone(), codes);
                        }
                    }
                }
                Some(Self::Bindings(map))
            }
        }
    }

    /// Compares two [`SettingValue`]s for logical equality (treating `Int(1)` and `Number(1.0)` as equal).
    pub fn same_value(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => (a - b).abs() <= 1e-9,
            (Self::Int(a), Self::Number(b)) | (Self::Number(b), Self::Int(a)) => {
                ((*a as f64) - b).abs() <= 1e-9
            }
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Bindings(a), Self::Bindings(b)) => a == b,
            _ => false,
        }
    }
}

// Conversions from primitive Rust types into `SettingValue` for ergonomic `Settings::set` calls.
impl From<bool> for SettingValue {
    /// Wraps a `bool` into [`SettingValue::Bool`].
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i64> for SettingValue {
    /// Wraps an `i64` into [`SettingValue::Int`].
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for SettingValue {
    /// Wraps an `f64` into [`SettingValue::Number`].
    fn from(v: f64) -> Self {
        Self::Number(v)
    }
}

impl From<&str> for SettingValue {
    /// Clones a `&str` slice into [`SettingValue::Text`].
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}

impl From<String> for SettingValue {
    /// Wraps an owned `String` into [`SettingValue::Text`].
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<BTreeMap<String, Vec<String>>> for SettingValue {
    /// Wraps an action-to-keycodes `BTreeMap` into [`SettingValue::Bindings`].
    fn from(v: BTreeMap<String, Vec<String>>) -> Self {
        Self::Bindings(v)
    }
}

/// GPU classification result (`oldGpu` / `gpuState`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuInfo {
    /// Trimmed GL renderer string.
    pub renderer: String,
    /// Trimmed GPU vendor string.
    pub vendor: String,
    /// True for pre-Ivy Bridge Intel GPUs (`oldGpu`).
    pub is_old_intel: bool,
    /// True when the GPU requires the `minimum` preset on first launch.
    pub is_blocklisted: bool,
    /// Human-readable classification reason when `is_old_intel` is true.
    pub reason: Option<String>,
}

/// The first-run policy: pre-Ivy Bridge Intel only.
pub fn classify_gpu(renderer: &str, vendor: &str) -> GpuInfo {
    let renderer = renderer.trim();
    let vendor = vendor.trim();
    let name = renderer.to_ascii_lowercase();
    let software = ["swiftshader", "llvmpipe", "softpipe", "lavapipe", "software rasterizer",
        "basic render driver", "microsoft basic", "gdi generic"].iter().any(|s| name.contains(s));
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let windows_old = name.match_indices("intel(r) ").any(|(at, _)| {
        if at > 0 && word(name.as_bytes()[at - 1]) { return false; }
        let tail = &name[at + "intel(r) ".len()..];
        ["hd graphics 2000", "hd graphics 3000", "hd graphics family", "hd graphics",
            "g41", "g45", "q45", "q43", "b43", "4 series"].iter().any(|prefix| {
            let Some(rest) = tail.strip_prefix(prefix) else { return false; };
            !rest.as_bytes().first().is_some_and(|b| word(*b))
                && !(rest.starts_with(' ') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit))
        })
    });
    let old = !software && (bfe_render::texture_format::unpacks_bc7(renderer) || windows_old);
    GpuInfo { renderer: renderer.into(), vendor: vendor.into(), is_old_intel: old,
        is_blocklisted: old, reason: old.then(|| "Pre-Ivy Bridge Intel GPU".into()) }
}

/// CPU hardware probe result (`getCpuInfo`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CpuInfo {
    /// Logical processor count (`navigator.hardwareConcurrency`, default `8`).
    pub threads: u32,
    /// Approximate RAM in GiB (`navigator.deviceMemory`, default `8.0`).
    pub memory: f64,
    /// True when `threads <= 4 && memory <= 4.0` (`lowEndCpu`).
    pub low_end_cpu: bool,
}

impl Default for CpuInfo {
    fn default() -> Self {
        Self::new(8, 8.0)
    }
}

impl CpuInfo {
    /// Evaluates `low_end_cpu` (`threads <= 4 && memory <= 4.0`) from `threads` and `memory`
    /// (`getCpuInfo`).
    #[inline]
    pub fn new(threads: u32, memory: f64) -> Self {
        let t = if threads > 0 { threads } else { 8 };
        let m = if memory.is_finite() && memory > 0.0 {
            memory
        } else {
            8.0
        };
        Self {
            threads: t,
            memory: m,
            low_end_cpu: t <= 4 && m <= 4.0,
        }
    }
}

/// Desktop player settings snapshot (`{ complete, values }` in the desktop host
/// and `src/settings.js`).
///
/// When `complete` is true, `values` holds the authoritative player settings across
/// all keys; when `complete` is false (written by a shadowed update process),
/// `values` contains only the keys explicitly modified during that session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DesktopSettingsSnapshot {
    /// Whether `values` represents the complete settings record (`record.complete`).
    pub complete: bool,
    /// Setting key-value map serialized to `player-settings.json` (`record.values`).
    pub values: Map<String, Value>,
}

/// Persistent and session-overridden settings container (`Settings`).
#[derive(Clone, Debug)]
pub struct Settings {
    /// Sparse Battlefront II overrides, independent of the released settings namespace.
    pub swbf2_bindings: BTreeMap<crate::hotkeys::ControlContext, crate::hotkeys::BindingMap>,
    /// The host desktop's preference when the player has never chosen a window mode.
    pub fullscreen_default: bool,
    /// Current effective saved values (`this.values`).
    pub values: BTreeMap<String, SettingValue>,
    /// Transient session overrides (`this.overrides`, e.g. URL query params).
    pub overrides: BTreeMap<String, SettingValue>,
    /// Keys that already had a saved value when loaded (`this.saved`).
    pub saved: BTreeMap<String, bool>,
    /// Keys modified during this session via [`Self::set`] or [`Self::reset`] (`this.changed`).
    pub changed: BTreeMap<String, bool>,
    /// True if no setting was previously saved (`this.fresh`).
    pub fresh: bool,
    /// True if the backing desktop record is complete (`this.complete`).
    pub complete: bool,
    /// Monotonic counter incremented whenever settings are mutated, allowing zero-allocation polling.
    pub revision: u64,
    /// Optional backing file path for automatic persistence.
    file_path: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

impl Settings {
    pub(crate) fn set_swbf2_bindings(&mut self, context: crate::hotkeys::ControlContext, bindings: crate::hotkeys::BindingMap) {
        if bindings.is_empty() {
            if self.swbf2_bindings.remove(&context).is_none() { return; }
        } else {
            if self.swbf2_bindings.get(&context) == Some(&bindings) { return; }
            self.swbf2_bindings.insert(context, bindings);
        }
        // Keep every effective 2004 setting even if a released client later resaves this file.
        self.complete = true;
        self.fresh = false;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Creates a fresh [`Settings`] initialized to [`DEFAULTS`] with no saved entries.
    pub fn new() -> Self {
        let mut values = BTreeMap::new();
        for entry in DEFAULTS {
            // Both ON and OFF are intentional choices, even on a desktop where
            // that choice is the default. An absent key follows the current host.
            if entry.key != "fullscreen" {
                values.insert(entry.key.to_string(), entry.value.to_setting_value());
            }
        }
        Self {
            fullscreen_default: true,
            values,
            swbf2_bindings: BTreeMap::new(),
            overrides: BTreeMap::new(),
            saved: BTreeMap::new(),
            changed: BTreeMap::new(),
            fresh: true,
            complete: true,
            revision: 0,
            file_path: None,
        }
    }

    /// Loads [`Settings`] from a `localStorage`-style string map (`bfe_setting_<key>` -> JSON)
    /// and an optional desktop `{ complete, values }` snapshot, matching `Settings.load()`.
    pub fn from_storage_and_desktop(
        storage: &BTreeMap<String, String>,
        desktop: Option<&DesktopSettingsSnapshot>,
    ) -> Self {
        let mut settings = Self::new();
        // Record whether the desktop snapshot is complete or a partial shadowed diff.
        if let Some(d) = desktop {
            settings.complete = d.complete;
        }
        for entry in DEFAULTS {
            let key = entry.key;
            let from_desktop = desktop.and_then(|d| d.values.get(key));
            let storage_key = format!("bfe_setting_{key}");
            let raw_storage = storage.get(&storage_key);

            // Mark the session as non-fresh whenever any recognized setting was previously saved.
            if from_desktop.is_some() || raw_storage.is_some() {
                settings.saved.insert(key.to_string(), true);
                settings.fresh = false;
            }

            // Don't fall back to direct probes if a saved mode is malformed.
            if key == "serverBrowserPrivacy" && (from_desktop.is_some() || raw_storage.is_some()) {
                settings.values.insert(key.into(), SettingValue::from("disabled"));
            }
            // Desktop snapshot values take priority over browser `localStorage` entries.
            if let Some(dv) = from_desktop {
                if let Some(parsed) = SettingValue::from_json_typed(dv, entry.value) {
                    settings.values.insert(key.to_string(), parsed);
                    continue;
                }
            }
            // Fall back to `localStorage` (`bfe_setting_<key>`) when not present in `desktop`.
            if let Some(raw) = raw_storage {
                if let Ok(jv) = bfe_storage::settings_json::from_str(raw) {
                    if let Some(parsed) = SettingValue::from_json_typed(&jv, entry.value) {
                        settings.values.insert(key.to_string(), parsed);
                    }
                }
            }
        }
        // A profile saved without an engine exhaust or rockets choice takes its saved video
        // preset's.
        for key in PRESET_FOLLOWERS {
            if !settings.saved.contains_key(key) {
                let value = settings.preset_choice(key);
                settings.values.insert(key.into(), value.into());
            }
        }
        // Profiles can travel between systems with different backend support.
        let renderer = settings.values.get_mut("renderer").expect("renderer default");
        let choice = crate::options::renderer_choice(renderer.as_str().unwrap_or_default());
        if !choice.value.matches(renderer) {
            *renderer = choice.value.to_setting_value();
        }
        if let Some(SettingValue::Number(value)) = settings.values.get_mut("vrHudScale") {
            *value = vr_hud_scale(*value);
        }
        for key in ["brightness", "contrast"] {
            if let Some(SettingValue::Number(value)) = settings.values.get_mut(key) {
                *value = picture_value(*value);
            }
        }
        // Validate against the game's full list so a profile keeps its
        // preferred language even on a machine without those recordings.
        for key in ["audioLanguage2004", "audioLanguage"] {
            if let (Some(value), Some(spec)) = (settings.values.get_mut(key), crate::options::option_entry(key)) {
                if !spec.choices.iter().any(|choice| choice.value.matches(value)) {
                    *value = SettingValue::from("");
                }
            }
        }
        // An unfamiliar saved privacy mode must never trigger direct probes.
        if let Some(mode) = settings.values.get_mut("serverBrowserPrivacy") {
            if !matches!(mode.as_str(), Some("standard" | "private" | "disabled")) {
                *mode = SettingValue::from("disabled");
            }
        }
        if let Some(mode) = settings.values.get_mut("killFeed") {
            if !matches!(mode.as_str(), Some("all" | "own")) {
                *mode = SettingValue::from("all");
            }
        }
        if let Some(duration) = settings.values.get_mut("chatDuration") {
            if !matches!(duration.as_str(), Some("standard" | "long")) {
                *duration = SettingValue::from("standard");
            }
        }
        if let Some(style) = settings.values.get_mut("flightMouseStyle") {
            if !matches!(style.as_str(), Some("classic" | "modern")) {
                *style = SettingValue::from("classic");
            }
        }
        // `physicsRate` is fixed at 60 Hz.
        settings
            .values
            .insert("physicsRate".to_string(), SettingValue::from("60"));
        settings
    }

    /// The engine exhaust or rockets look (`key`, one of [`PRESET_FOLLOWERS`]) a profile
    /// has while the player has not chosen one: its video preset's (Classic on Minimum
    /// and Performance, Enhanced on Balanced and High Quality). With custom video
    /// settings, which is also how a new profile starts on a graphics chip measured fast
    /// enough, it follows the profile's jetpack effects: every preset gives them the
    /// same value, so a profile changed by hand from a low preset stays on Classic.
    fn preset_choice(&self, key: &str) -> &'static str {
        let text = |key: &str| self.values.get(key).and_then(SettingValue::as_str);
        match text("performancePreset").and_then(performance_preset) {
            Some(preset) if key == "rocketEffects" => preset.rocket_effects,
            Some(preset) => preset.exhaust_effects,
            None if text("jetpackEffects") == Some("classic") => "classic",
            None => "enhanced",
        }
    }

    /// Loads [`Settings`] from a JSON file on disk (either `{ "complete": ..., "values": { ... } }`
    /// or a flat `{ "<key>": <value> }` object).
    pub fn load_from_file(path: impl AsRef<Path>) -> Self {
        let path_buf = path.as_ref().to_path_buf();
        let Ok(raw) = fs::read_to_string(&path_buf) else {
            let mut s = Self::new();
            s.file_path = Some(path_buf);
            return s;
        };
        let mut s = Self::from_json_str(&raw);
        s.file_path = Some(path_buf);
        s
    }

    /// Parses [`Settings`] from a JSON string (supporting both `{ complete, values }` and flat objects).
    pub fn from_json_str(raw: &str) -> Self {
        let Ok(val) = bfe_storage::settings_json::from_str(raw) else {
            return Self::new();
        };
        let Some(obj) = val.as_object() else {
            return Self::new();
        };
        if let Some(values_obj) = obj.get("values").and_then(Value::as_object) {
            let complete = obj.get("complete").and_then(Value::as_bool).unwrap_or(true);
            let snapshot = DesktopSettingsSnapshot {
                complete,
                values: values_obj.clone(),
            };
            Self::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot))
        } else {
            let snapshot = DesktopSettingsSnapshot {
                complete: true,
                values: obj.clone(),
            };
            Self::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot))
        }
    }

    /// Serializes [`Settings`] as a desktop snapshot (`{ complete, values }`), matching
    /// `Settings.persist()` and the desktop host.
    pub fn to_desktop_snapshot(&self) -> DesktopSettingsSnapshot {
        let mut values = Map::new();
        // Complete records write the saved keys in `DEFAULTS` order.
        if self.complete {
            for entry in DEFAULTS {
                if let Some(v) = self.values.get(entry.key) {
                    if UNWRITTEN_AT_DEFAULT.contains(&entry.key) && default_for(entry.key).is_some_and(|d| v.same_value(&d.to_setting_value())) {
                        continue;
                    }
                    // Engine exhaust and rockets are written only once they differ from the
                    // preset's, so a released profile keeps its bytes and stays on what its
                    // preset gives.
                    if PRESET_FOLLOWERS.contains(&entry.key) && v.as_str() == Some(self.preset_choice(entry.key)) {
                        continue;
                    }
                    values.insert(entry.key.to_string(), v.to_json());
                }
            }
        } else {
            // Older partial profiles may also carry an explicit window mode.
            if let Some(value) = self.values.get("fullscreen") {
                values.insert("fullscreen".into(), value.to_json());
            }
            // Other incomplete (shadowed) settings write only this session's edits.
            for key in self.changed.keys() {
                if let Some(v) = self.values.get(key) {
                    // Resetting a page touches every row, even on an old profile.
                    if key == "gameplayTips" && v.as_bool() == Some(true)
                        || key == "killFeed" && v.as_str() == Some("all")
                        || key == "chatDuration" && v.as_str() == Some("standard")
                        || key == "footCamera" && v.as_str() == Some("enhanced")
                    {
                        continue;
                    }
                    values.insert(key.clone(), v.to_json());
                }
            }
        }
        DesktopSettingsSnapshot {
            complete: self.complete,
            values,
        }
    }

    /// Loads [`Settings`] from a JSON file on disk, returning an error naming the file or
    /// malformed JSON field when reading or parsing fails.
    pub fn try_load_from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path_buf = path.as_ref().to_path_buf();
        let raw = fs::read_to_string(&path_buf)
            .map_err(|e| format!("{}: {e}", path_buf.display()))?;
        let mut s = Self::try_from_json_str(&raw, &path_buf.display().to_string())?;
        s.file_path = Some(path_buf);
        Ok(s)
    }

    /// Parses [`Settings`] from a JSON string, returning an error naming `source` and any
    /// invalid top-level or `values` field.
    pub fn try_from_json_str(raw: &str, source: &str) -> Result<Self, String> {
        let val = bfe_storage::settings_json::from_str(raw)
            .map_err(|e| format!("{source}: invalid settings JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| format!("{source}: settings root must be a JSON object"))?;
        if let Some(values_val) = obj.get("values") {
            let values_obj = values_val
                .as_object()
                .ok_or_else(|| format!("{source}: field `values` must be a JSON object"))?;
            let complete = obj.get("complete").and_then(Value::as_bool).unwrap_or(true);
            let snapshot = DesktopSettingsSnapshot {
                complete,
                values: values_obj.clone(),
            };
            Ok(Self::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot)))
        } else {
            let snapshot = DesktopSettingsSnapshot {
                complete: true,
                values: obj.clone(),
            };
            Ok(Self::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot)))
        }
    }

    /// Saves [`Settings`] to `path` as a JSON `{ complete, values }` record.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> Result<(), String> {
        let path_ref = path.as_ref();
        let snapshot = self.to_desktop_snapshot();
        let json = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| format!("{}: {e}", path_ref.display()))?;
        if let Some(parent) = path_ref.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
        }
        bfe_storage::write_text_record(path_ref, json.as_bytes(), |text| {
            bfe_storage::settings_json::from_str(text).is_ok_and(|value| value.is_object())
        })
        .map_err(|e| format!("{}: {e}", path_ref.display()))
    }

    fn persist_if_backed(&self) {
        if let Some(path) = &self.file_path {
            let _ = self.save_to_file(path);
        }
    }

    /// Returns the effective value of `key` (checking `overrides` first, then `values`, then `DEFAULTS`).
    /// Mirrors `Settings.get(key)`.
    pub fn get(&self, key: &str) -> SettingValue {
        self.overrides.get(key).cloned().unwrap_or_else(|| self.get_saved(key))
    }

    /// Returns the saved value of `key`, ignoring transient `overrides`.
    /// Mirrors `Settings.getSaved(key)`.
    pub fn get_saved(&self, key: &str) -> SettingValue {
        if let Some(v) = self.values.get(key) {
            return v.clone();
        }
        if key == "fullscreen" {
            return SettingValue::Bool(self.fullscreen_default);
        }
        default_for(key)
            .map(DefaultVal::to_setting_value)
            .unwrap_or_else(|| SettingValue::Text(String::new()))
    }

    /// Convenience getter for boolean settings.
    #[inline]
    pub fn get_bool(&self, key: &str) -> bool {
        self.get(key).as_bool().unwrap_or(false)
    }

    /// Convenience getter for numeric (`f64`) settings.
    #[inline]
    pub fn get_f64(&self, key: &str) -> f64 {
        self.get(key).as_f64().unwrap_or(0.0)
    }

    /// Convenience getter for integer (`i64`) settings.
    #[inline]
    pub fn get_i64(&self, key: &str) -> i64 {
        self.get(key).as_i64().unwrap_or(0)
    }

    /// Convenience getter for string settings.
    #[inline]
    pub fn get_string(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or("").to_string()
    }

    /// Borrows a `Bindings` map (`keyBindings` or `flightBindings`) without cloning.
    #[inline]
    pub fn get_bindings_ref(&self, key: &str) -> Option<&BTreeMap<String, Vec<String>>> {
        if let Some(v) = self.overrides.get(key) {
            return v.as_bindings();
        }
        self.values.get(key).and_then(SettingValue::as_bindings)
    }

    /// Sets `key` to `value` (clearing any session override on `key` and cascading
    /// `performancePreset` changes across [`PRESET_KEYS`]), matching `Settings.set(key, value)`.
    pub fn set(&mut self, key: &str, value: impl Into<SettingValue>) {
        if key == "physicsRate" {
            return;
        }
        let mut val = value.into();
        if key == "vrHudScale" {
            val = SettingValue::Number(vr_hud_scale(val.as_f64().unwrap_or(1.)));
        } else if matches!(key, "brightness" | "contrast") {
            val = SettingValue::Number(picture_value(val.as_f64().unwrap_or(1.)));
        }
        self.revision = self.revision.wrapping_add(1);
        self.overrides.remove(key);
        self.values.insert(key.to_string(), val.clone());
        self.saved.insert(key.to_string(), true);
        self.changed.insert(key.to_string(), true);
        self.fresh = false;

        // An older partial profile only saves this session's changes.
        // Keep these preferences across later edits.
        if matches!(key, "fullscreen" | "monitor" | "renderer" | "vrHudScale" | "brightness" | "contrast" | "ambientOcclusion" | "audioLanguage" | "audioLanguage2004"
            | "serverBrowserPrivacy" | "alwaysUseRelay" | "enhanceModAudio" | "gameplayTips" | "killFeed" | "chatDuration" | "footCamera") {
            self.complete = true;
        }

        // Choosing a named `performancePreset` cascades all 27 `PRESET_KEYS` to that preset's values.
        if key == "performancePreset" {
            if let Some(preset_id) = val.as_str() {
                if let Some(preset) = performance_preset(preset_id) {
                    for &pk in &PRESET_KEYS {
                        if let Some(pv) = preset.value_for(pk) {
                            self.overrides.remove(pk);
                            self.values.insert(pk.to_string(), pv);
                            self.saved.insert(pk.to_string(), true);
                            self.changed.insert(pk.to_string(), true);
                        }
                    }
                }
            }
        } else if PRESET_KEYS.contains(&key) {
            // Changing any individual `PRESET_KEYS` entry away from the active preset's value
            // flips `performancePreset` back to `"custom"`.
            let current_preset = self
                .values
                .get("performancePreset")
                .and_then(SettingValue::as_str)
                .unwrap_or("custom");
            if let Some(preset) = performance_preset(current_preset) {
                if let Some(expected) = preset.value_for(key) {
                    if !expected.same_value(&val) {
                        self.values.insert(
                            "performancePreset".to_string(),
                            SettingValue::from("custom"),
                        );
                        self.saved.insert("performancePreset".to_string(), true);
                        self.changed.insert("performancePreset".to_string(), true);
                    }
                }
            }
        }

        self.persist_if_backed();
    }

    /// Sets a session-only override for `key` without modifying persisted values.
    /// Mirrors `Settings.override(key, value)`.
    pub fn override_value(&mut self, key: &str, value: impl Into<SettingValue>) {
        if key == "physicsRate" {
            return;
        }
        let val = value.into();
        self.revision = self.revision.wrapping_add(1);
        self.overrides.insert(key.to_string(), val.clone());
        if key == "performancePreset" {
            if let Some(preset_id) = val.as_str() {
                if let Some(preset) = performance_preset(preset_id) {
                    for &pk in &PRESET_KEYS {
                        if let Some(pv) = preset.value_for(pk) {
                            self.overrides.insert(pk.to_string(), pv);
                        }
                    }
                }
            }
        }
    }

    /// Clears all transient session overrides (`Settings.clearOverrides()`).
    pub fn clear_overrides(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.overrides.clear();
    }

    /// Resets every setting to [`DEFAULTS`] (`Settings.reset()`).
    ///
    /// Clears all session overrides, marks the record as complete, and flushes to disk if file-backed.
    pub fn reset(&mut self) {
        self.overrides.clear();
        self.complete = true;
        self.reset_keys(DEFAULTS.iter().map(|entry| entry.key));
    }

    /// Resets only the specified `keys` back to their [`DEFAULTS`] values
    /// (used by [`crate::options::reset_page`] for per-page `RESET TO DEFAULTS`).
    pub fn reset_keys<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for k in keys {
            let key = k.as_ref();
            // Ignore any unrecognized setting key not present in `DEFAULTS`.
            let Some(def) = default_for(key) else {
                continue;
            };
            self.overrides.remove(key);
            if key == "fullscreen" {
                self.values.remove(key);
                self.saved.remove(key);
            } else {
                self.values.insert(key.to_string(), def.to_setting_value());
                self.saved.insert(key.to_string(), true);
            }
            self.changed.insert(key.to_string(), true);
        }
        self.revision = self.revision.wrapping_add(1);
        self.persist_if_backed();
    }

    /// Adopts hardware-appropriate defaults on first run (`Settings.adoptHardwareDefaults(gpu, cpu)`):
    /// - If `fresh && gpu.is_old_intel`, sets `performancePreset` to `"minimum"` (cascading all
    ///   27 [`PRESET_KEYS`] to their minimum preset values).
    /// - If `!saved["audioQuality"] && cpu.low_end_cpu`, sets `audioQuality` to `"original"`.
    pub fn adopt_hardware_defaults(&mut self, gpu: Option<&GpuInfo>, cpu: Option<&CpuInfo>) {
        // On a completely fresh profile with a pre-Ivy Bridge Intel GPU, adopt `"minimum"`.
        if self.fresh {
            if let Some(g) = gpu {
                if g.is_old_intel {
                    self.set("performancePreset", "minimum");
                }
            }
        }
        // When `audioQuality` has not been explicitly saved and the CPU is low-end, adopt `"original"`.
        if !self.saved.get("audioQuality").copied().unwrap_or(false) {
            if let Some(c) = cpu {
                if c.low_end_cpu {
                    self.set("audioQuality", "original");
                }
            }
        }
    }

    /// Converts the `mouseSensitivity` slider (`0.1..10.0`, default `5.0`) into the mouse look
    /// multiplier.
    ///
    /// From `0.5` to `10.0` this preserves the 2004 game's `2^((slider - 5) / 5)` curve
    /// (`0.5 -> ~0.536x`, `5.0 -> 1.0x`, `10.0 -> 2.0x`). Below `0.5` it scales proportionally
    /// from the `0.5` multiplier down to `0.1` (`0.1 -> ~0.107x`, one fifth of `0.5`) so
    /// high-DPI mice can reduce turn rate below the original `2^(-1) = 0.5` floor without
    /// changing any existing `0.5..=10.0` setting.
    pub fn mouse_scale(&self) -> f64 {
        // Fall back to the neutral `5.0` midpoint if the stored value is non-finite.
        let raw = self.get_f64("mouseSensitivity");
        let n = if raw.is_finite() { raw } else { MOUSE_SENSITIVITY_DEFAULT };
        let step = n.clamp(MOUSE_SENSITIVITY_RANGE[0], MOUSE_SENSITIVITY_RANGE[1]);
        if step < 0.5 {
            2.0_f64.powf((0.5 - 5.0) / 5.0) * (step / 0.5)
        } else {
            2.0_f64.powf((step - 5.0) / 5.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A profile at the field of view defaults keeps the released bytes; a changed
    // one is written, read back, and dropped from the file again at its default.
    #[test]
    fn field_of_view_settings_write_nothing_at_default_and_round_trip() {
        let bytes = |s: &Settings| serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        let released = r#"{"complete":true,"values":{"aiMode":"classic","shadows":"low","fieldOfVew":90}}"#;
        let loaded = Settings::from_json_str(released);
        let mut reset = loaded.clone();
        reset.reset_keys(FIELD_OF_VIEW_KEYS);
        assert_eq!(bytes(&loaded), bytes(&reset));
        for key in FIELD_OF_VIEW_KEYS {
            assert!(!loaded.to_desktop_snapshot().values.contains_key(key));
            assert!(!Settings::new().to_desktop_snapshot().values.contains_key(key));
        }
        // An unknown key (here a misspelt one) is ignored, as every unknown key is.
        assert!(!loaded.to_desktop_snapshot().values.contains_key("fieldOfVew"));

        let mut s = Settings::new();
        s.set("fieldOfView", 95.0);
        s.set("vehicleFieldOfView", 1.25);
        s.set("flightFieldOfView", 0.8);
        s.set("weaponFieldOfView", true);
        let back = Settings::from_json_str(&bytes(&s));
        assert_eq!(back.get_f64("fieldOfView"), 95.0);
        assert_eq!(back.get_f64("vehicleFieldOfView"), 1.25);
        assert_eq!(back.get_f64("flightFieldOfView"), 0.8);
        assert!(back.get_bool("weaponFieldOfView"));
        s.set("fieldOfView", 81.0);
        s.set("weaponFieldOfView", false);
        let written = s.to_desktop_snapshot().values;
        assert!(!written.contains_key("fieldOfView") && !written.contains_key("weaponFieldOfView"));
        assert!(written.contains_key("vehicleFieldOfView"));
        // A value of the wrong kind keeps the default.
        let odd = Settings::from_json_str(r#"{"complete":true,"values":{"fieldOfView":"wide","weaponFieldOfView":1}}"#);
        assert_eq!(odd.get_f64("fieldOfView"), 81.0);
        assert!(!odd.get_bool("weaponFieldOfView"));
    }

    // An untouched profile keeps its bytes; OFF is written and read back, and ON leaves the file again.
    #[test]
    fn gameplay_tooltips_default_on_and_are_written_only_when_off() {
        let bytes = |s: &Settings| serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        assert!(Settings::new().get_bool("gameplayTips"));
        let mut s = Settings::from_json_str(r#"{"complete":true,"values":{"showStats":false}}"#);
        assert!(s.get_bool("gameplayTips"));
        let before = bytes(&s);
        assert!(!before.contains("gameplayTips"));
        s.set("gameplayTips", false);
        assert_eq!(s.to_desktop_snapshot().values["gameplayTips"], false);
        let mut back = Settings::from_json_str(&bytes(&s));
        assert!(!back.get_bool("gameplayTips"));
        back.set("gameplayTips", true);
        assert_eq!(bytes(&back), before);
        let mut partial = Settings::from_json_str(r#"{"complete":false,"values":{}}"#);
        partial.reset_keys(["gameplayTips", "showStats"]);
        let reset = partial.to_desktop_snapshot();
        assert!(!reset.complete);
        assert!(!reset.values.contains_key("gameplayTips"));
        assert!(reset.values.contains_key("showStats"));
        // A value of the wrong kind keeps the default.
        let odd = Settings::from_json_str(r#"{"complete":true,"values":{"gameplayTips":"no"}}"#);
        assert!(odd.get_bool("gameplayTips"));
    }

    // An untouched profile keeps its bytes; "own" is written and read back, and "all" leaves the file again.
    #[test]
    fn kill_feed_defaults_to_all_and_is_written_only_when_own() {
        let bytes = |s: &Settings| serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        assert_eq!(Settings::new().get_string("killFeed"), "all");
        let mut s = Settings::from_json_str(r#"{"complete":true,"values":{"showStats":false}}"#);
        assert_eq!(s.get_string("killFeed"), "all");
        let before = bytes(&s);
        assert!(!before.contains("killFeed"));
        s.set("killFeed", "own");
        assert_eq!(s.to_desktop_snapshot().values["killFeed"], "own");
        let mut back = Settings::from_json_str(&bytes(&s));
        assert_eq!(back.get_string("killFeed"), "own");
        back.set("killFeed", "all");
        assert_eq!(bytes(&back), before);
        let mut partial = Settings::from_json_str(r#"{"complete":false,"values":{}}"#);
        partial.reset_keys(["killFeed", "showStats"]);
        let reset = partial.to_desktop_snapshot();
        assert!(!reset.complete);
        assert!(!reset.values.contains_key("killFeed"));
        assert!(reset.values.contains_key("showStats"));
        // An unknown or wrong-typed value keeps the default.
        let odd_type = Settings::from_json_str(r#"{"complete":true,"values":{"killFeed":true}}"#);
        assert_eq!(odd_type.get_string("killFeed"), "all");
        let odd_val = Settings::from_json_str(r#"{"complete":true,"values":{"killFeed":"bots"}}"#);
        assert_eq!(odd_val.get_string("killFeed"), "all");
    }

    #[test]
    fn chat_duration_defaults_to_standard_and_is_written_only_when_long() {
        let bytes = |s: &Settings| serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        assert_eq!(Settings::new().get_string("chatDuration"), "standard");
        let mut s = Settings::from_json_str(r#"{"complete":true,"values":{"showStats":false}}"#);
        assert_eq!(s.get_string("chatDuration"), "standard");
        let before = bytes(&s);
        assert!(!before.contains("chatDuration"));
        s.set("chatDuration", "long");
        let mut back = Settings::from_json_str(&bytes(&s));
        assert_eq!(back.get_string("chatDuration"), "long");
        back.set("chatDuration", "standard");
        assert_eq!(bytes(&back), before);
        let mut partial = Settings::from_json_str(r#"{"complete":false,"values":{}}"#);
        partial.reset_keys(["chatDuration", "showStats"]);
        assert!(!partial.to_desktop_snapshot().values.contains_key("chatDuration"));
        // An unknown or wrong-typed value keeps the default.
        for odd in ["true", r#""forever""#] {
            let s = Settings::from_json_str(&format!(r#"{{"complete":true,"values":{{"chatDuration":{odd}}}}}"#));
            assert_eq!(s.get_string("chatDuration"), "standard");
        }
    }

    #[test]
    fn released_profiles_inherit_exhaust_from_their_saved_preset() {
        // A profile saved before the choice existed: Classic on the Minimum and Performance
        // presets (they are never moved up), Enhanced on Balanced and High Quality and with the
        // custom video settings a new profile starts with. Nothing is written for it, so the
        // file keeps its bytes.
        for (preset, expected) in [("minimum", "classic"), ("performance", "classic"),
                                   ("balanced", "enhanced"), ("quality", "enhanced"), ("custom", "enhanced")] {
            let raw = serde_json::json!({"complete": true, "values": {"performancePreset": preset}});
            let store = Settings::from_json_str(&raw.to_string());
            assert_eq!(store.get_string("exhaustEffects"), expected, "{preset}");
            assert!(!store.to_desktop_snapshot().values.contains_key("exhaustEffects"), "{preset}");
            if preset != "custom" {
                let mut fresh = Settings::new();
                fresh.set("performancePreset", preset);
                assert_eq!(fresh.get_string("exhaustEffects"), expected, "{preset}");
                assert!(!fresh.to_desktop_snapshot().values.contains_key("exhaustEffects"), "{preset}");
            }
        }
        // A new profile starts Enhanced and writes nothing for it.
        assert_eq!(Settings::new().get_string("exhaustEffects"), "enhanced");
        assert!(!Settings::new().to_desktop_snapshot().values.contains_key("exhaustEffects"));
        // Custom video settings follow the profile's jetpack effects, which every preset sets as
        // it sets the engine exhaust: a profile changed by hand from a low preset stays on
        // Classic, and still nothing is written for it.
        for preset in ["minimum", "performance", "balanced", "quality"] {
            let preset = performance_preset(preset).unwrap();
            assert_eq!(preset.exhaust_effects, preset.jetpack_effects);
        }
        let low = r#"{"complete":true,"values":{"performancePreset":"custom","jetpackEffects":"classic"}}"#;
        let store = Settings::from_json_str(low);
        assert_eq!(store.get_string("exhaustEffects"), "classic");
        assert!(!store.to_desktop_snapshot().values.contains_key("exhaustEffects"));
        // The player's own choice is kept and written, on any preset.
        for preset in ["minimum", "performance"] {
            let explicit = serde_json::json!({"complete": true, "values": {"performancePreset": preset, "exhaustEffects": "enhanced"}});
            let store = Settings::from_json_str(&explicit.to_string());
            assert_eq!(store.get_string("exhaustEffects"), "enhanced", "{preset}");
            assert_eq!(store.to_desktop_snapshot().values["exhaustEffects"], "enhanced", "{preset}");
        }
        let classic = r#"{"complete":true,"values":{"performancePreset":"quality","exhaustEffects":"classic"}}"#;
        let store = Settings::from_json_str(classic);
        assert_eq!(store.get_string("exhaustEffects"), "classic");
        assert_eq!(store.to_desktop_snapshot().values["exhaustEffects"], "classic");
    }

    // Rockets follow the same rule as engine exhaust: Classic on Minimum and Performance,
    // Enhanced on Balanced, High Quality and a new profile, nothing written until the player
    // chooses, and a released profile's file keeps its bytes.
    #[test]
    fn rockets_follow_the_saved_preset_and_are_written_only_when_chosen() {
        for (preset, expected) in [("minimum", "classic"), ("performance", "classic"),
                                   ("balanced", "enhanced"), ("quality", "enhanced"), ("custom", "enhanced")] {
            let raw = serde_json::json!({"complete": true, "values": {"performancePreset": preset}});
            let store = Settings::from_json_str(&raw.to_string());
            assert_eq!(store.get_string("rocketEffects"), expected, "{preset}");
            assert!(!store.to_desktop_snapshot().values.contains_key("rocketEffects"), "{preset}");
            if preset != "custom" {
                let mut fresh = Settings::new();
                fresh.set("performancePreset", preset);
                assert_eq!(fresh.get_string("rocketEffects"), expected, "{preset}");
                assert!(!fresh.to_desktop_snapshot().values.contains_key("rocketEffects"), "{preset}");
            }
        }
        for preset in ["minimum", "performance", "balanced", "quality"] {
            let preset = performance_preset(preset).unwrap();
            assert_eq!(preset.rocket_effects, preset.jetpack_effects);
        }
        let low = r#"{"complete":true,"values":{"performancePreset":"custom","jetpackEffects":"classic"}}"#;
        assert_eq!(Settings::from_json_str(low).get_string("rocketEffects"), "classic");
        let chosen = r#"{"complete":true,"values":{"performancePreset":"performance","rocketEffects":"enhanced"}}"#;
        let store = Settings::from_json_str(chosen);
        assert_eq!(store.get_string("rocketEffects"), "enhanced");
        assert_eq!(store.to_desktop_snapshot().values["rocketEffects"], "enhanced");
        let mut changed = Settings::from_json_str(r#"{"complete":true,"values":{"performancePreset":"quality"}}"#);
        changed.set("rocketEffects", "classic");
        assert_eq!(changed.to_desktop_snapshot().values["rocketEffects"], "classic");
    }

    #[test]
    fn lightning_flashes_start_on_and_only_the_player_changes_them() {
        assert!(Settings::new().get_bool("lightningFlashes"));
        assert!(Settings::from_json_str(r#"{"complete":true,"values":{"bloom":false}}"#).get_bool("lightningFlashes"));
        assert!(!Settings::new().to_desktop_snapshot().values.contains_key("lightningFlashes"));
        let mut store = Settings::new();
        store.set("lightningFlashes", false);
        for preset in ["minimum", "performance", "balanced", "quality"] {
            store.set("performancePreset", preset);
            assert!(!store.get_bool("lightningFlashes"), "{preset}");
        }
        assert_eq!(store.to_desktop_snapshot().values.get("lightningFlashes"), Some(&serde_json::Value::Bool(false)));
        assert!(!Settings::from_json_str(r#"{"complete":true,"values":{"lightningFlashes":false}}"#).get_bool("lightningFlashes"));
    }

    #[test]
    fn light_bloom_starts_on_and_no_quality_preset_turns_it_off() {
        // The 2005 game starts with Light Bloom on on every computer that runs it.
        assert!(Settings::new().get_bool("bloomSwbf2"));
        assert!(!PRESET_KEYS.contains(&"bloomSwbf2"));
        for preset in ["minimum", "performance", "balanced", "quality"] {
            let mut store = Settings::new();
            store.set("performancePreset", preset);
            assert!(store.get_bool("bloomSwbf2"), "{preset}");
        }
        // A file written before the setting existed reads it as on; the player's own choice stays.
        assert!(Settings::from_json_str(r#"{"complete":true,"values":{"bloom":false}}"#).get_bool("bloomSwbf2"));
        let off = Settings::from_json_str(r#"{"complete":true,"values":{"bloomSwbf2":false}}"#);
        assert!(!off.get_bool("bloomSwbf2"));
        assert!(off.get_bool("bloom"));
        // Saved only once changed: a complete record at the default leaves it out, off is written.
        let mut store = Settings::from_json_str(r#"{"complete":true,"values":{"bloom":true}}"#);
        assert!(!store.to_desktop_snapshot().values.contains_key("bloomSwbf2"));
        store.set("bloomSwbf2", false);
        assert_eq!(store.to_desktop_snapshot().values.get("bloomSwbf2"), Some(&serde_json::Value::Bool(false)));
    }

    #[test]
    fn a_new_profile_fields_enhanced_bots_and_a_saved_choice_stays() {
        assert_eq!(Settings::new().get_string("aiMode"), "enhanced");
        let saved = Settings::from_json_str(r#"{"complete":true,"values":{"aiMode":"off"}}"#);
        assert_eq!(saved.get_string("aiMode"), "off");
        let mut reset = Settings::from_json_str(r#"{"complete":true,"values":{"aiMode":"classic"}}"#);
        reset.reset();
        assert_eq!(reset.get_string("aiMode"), "enhanced");
    }

    #[test]
    fn fullscreen_is_optional_across_desktops_presets_and_older_profiles() {
        for raw in [r#"{}"#, r#"{"fullscreen":"off"}"#, r#"{"fullscreen":null}"#] {
            let mut settings = Settings::from_json_str(raw);
            settings.fullscreen_default = false;
            assert!(!settings.get_bool("fullscreen"));
            settings.set("performancePreset", "minimum");
            assert!(!settings.to_desktop_snapshot().values.contains_key("fullscreen"));
            settings.set("fullscreen", true);
            settings.set("performancePreset", "quality");
            assert!(settings.get_bool("fullscreen"));
            settings.reset();
            assert!(!settings.get_bool("fullscreen"));
            assert!(!settings.to_desktop_snapshot().values.contains_key("fullscreen"));
        }
        let mut partial = Settings::from_json_str(r#"{"complete":false,"values":{"fullscreen":true}}"#);
        partial.fullscreen_default = false;
        partial.set("frameLimit", "60");
        assert_eq!(partial.to_desktop_snapshot().values["fullscreen"], true);
    }

    #[test]
    fn renderer_defaults_are_compatible_and_independent_of_quality_presets() {
        for profile in [
            r#"{"complete":true,"values":{"shadows":"low"}}"#,
            r#"{"renderer":123}"#,
            r#"{"renderer":"unknown"}"#,
            #[cfg(target_os = "macos")]
            r#"{"renderer":"openxr"}"#,
        ] {
            let settings = Settings::from_json_str(profile);
            assert_eq!(settings.get_string("renderer"), "opengl");
            assert!(!settings.to_desktop_snapshot().values.contains_key("renderer"));
        }
        let mut settings = Settings::new();
        for preset in PERFORMANCE_PRESETS {
            settings.set("performancePreset", preset.id);
            settings.set("renderer", "modern");
            assert_eq!(settings.get_string("performancePreset"), preset.id);
            settings.set("performancePreset", "minimum");
            assert_eq!(settings.get_string("renderer"), "modern");
        }
        crate::options::reset_page("video", &mut settings);
        assert_eq!(settings.get_string("renderer"), "opengl");
        assert!(!settings.to_desktop_snapshot().values.contains_key("renderer"));
    }

    #[test]
    fn picture_controls_survive_presets_and_omit_neutral_values() {
        let mut s = Settings::from_json_str(r#"{"complete":false,"values":{"brightness":9,"contrast":-1}}"#);
        assert_eq!(s.get_f64("brightness"), 1.5);
        assert_eq!(s.get_f64("contrast"), 0.5);
        s.set("brightness", 1.13);
        s.set("performancePreset", "quality");
        s.set("contrast", 0.92);
        let saved = serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        let mut s = Settings::from_json_str(&saved);
        assert_eq!(s.get_string("performancePreset"), "quality");
        assert_eq!(s.get_f64("brightness"), 1.13);
        assert_eq!(s.get_f64("contrast"), 0.92);
        s.set("brightness", f64::NAN);
        s.reset_keys(["contrast"]);
        for key in ["brightness", "contrast"] {
            assert_eq!(s.get_f64(key), 1.);
            assert!(!s.to_desktop_snapshot().values.contains_key(key));
        }
    }

    #[test]
    fn vr_size_is_bounded_and_absent_until_changed() {
        let mut s = Settings::new();
        assert_eq!(s.get_f64("vrHudScale"), 1.);
        assert!(!s.to_desktop_snapshot().values.contains_key("vrHudScale"));
        s.set("vrHudScale", 2.);
        assert_eq!(s.get_f64("vrHudScale"), 1.2);
        let selected = Settings::from_json_str(r#"{"complete":true,"values":{"vrHudScale":-5}}"#);
        assert_eq!(selected.get_f64("vrHudScale"), 0.8);
        s.set("vrHudScale", f64::NAN);
        assert_eq!(s.get_f64("vrHudScale"), 1.);
        assert!(!s.to_desktop_snapshot().values.contains_key("vrHudScale"));
    }

    #[test]
    fn interface_scale_defaults_to_auto_stays_unwritten_and_scales_high_density_screens() {
        let mut s = Settings::new();
        assert_eq!(s.get_string("interfaceScale"), "auto");
        assert!(!s.to_desktop_snapshot().values.contains_key("interfaceScale"));

        s.set("interfaceScale", "1.5");
        assert_eq!(s.get_string("interfaceScale"), "1.5");
        assert_eq!(
            s.to_desktop_snapshot().values.get("interfaceScale"),
            Some(&serde_json::Value::String("1.5".to_string()))
        );

        s.set("interfaceScale", "auto");
        assert!(!s.to_desktop_snapshot().values.contains_key("interfaceScale"));

        // Invalid saved type falls back to `"auto"`.
        let odd = Settings::from_json_str(r#"{"complete":true,"values":{"interfaceScale":99}}"#);
        assert_eq!(odd.get_string("interfaceScale"), "auto");

        // Auto keeps 720p, 960x720, 4:3 1080p, and 16:9 1080p at 1.0x.
        for size in [[960, 720], [1280, 720], [1440, 1080], [1920, 1080]] {
            assert!((effective_interface_scale(size, 1.0, "auto") - 1.0).abs() < 1e-6);
        }
        // High-density 2560x1600 scales automatically at 1x, 1.5x, and 2x compositor scale.
        assert!((effective_interface_scale([2560, 1600], 1.0, "auto") - (1600.0 / 1080.0)).abs() < 1e-6);
        assert!((effective_interface_scale([2560, 1600], 1.5, "auto") - 1.5).abs() < 1e-6);
        assert!((effective_interface_scale([2560, 1600], 2.0, "auto") - 2.0).abs() < 1e-6);
        // 4K at scale 1 lifts to 2.0x (1920x1080 logical).
        assert!((effective_interface_scale([3840, 2160], 1.0, "auto") - 2.0).abs() < 1e-6);
        // Manual steps override auto and clamp safely on small windows.
        assert!((effective_interface_scale([2560, 1600], 2.0, "1.25") - 1.25).abs() < 1e-6);
        assert!((effective_interface_scale([1920, 1080], 1.0, "0.75") - 0.75).abs() < 1e-6);
        assert!((effective_interface_scale([640, 480], 2.0, "auto") - 1.0).abs() < 1e-6);
        // Invalid scale inputs fall back safely.
        assert!((effective_interface_scale([1920, 1080], f64::NAN, "bogus") - 1.0).abs() < 1e-6);
    }

    #[test]
    fn interface_scale_leaves_room_for_handheld_menus_and_respects_docking() {
        for setting in ["auto", "1.25", "1.5", "1.75", "2"] {
            for display in [1.25, 1.5, 2.0, 2.25] {
                let deck = effective_interface_scale([1280, 800], display, setting);
                assert_eq!(deck, 1.25);
                assert_eq!([1280.0 / deck, 800.0 / deck], [1024.0, 640.0]);
                assert_eq!(effective_interface_scale([1280, 720], display, setting), 1.125);
            }
        }
        // Both axes constrain layout. Keep manual reductions and restore larger
        // steps on a screen with room, without changing the stored preference.
        assert_eq!(effective_interface_scale([1280, 1024], 2.0, "auto"), 1.25);
        assert_eq!(effective_interface_scale([1280, 800], 1.0, "auto"), 1.0);
        assert_eq!(effective_interface_scale([1280, 800], 2.0, "0.75"), 0.75);
        assert_eq!(effective_interface_scale([2560, 1440], 1.0, "2"), 2.0);
        assert_eq!(effective_interface_scale([800, 600], 2.0, "auto"), 1.0);
    }

    // Verifies all 59 DEFAULTS keys, preset cascading, `physicsRate` lock, `mouseScale`, and `adoptHardwareDefaults`.
    #[test]
    fn settings_defaults_presets_and_hardware_rules_match_js() {
        assert_eq!(DEFAULTS.len(), 92);
        let mut s = Settings::new();
        assert!(s.fresh);
        assert_eq!(s.get_string("physicsRate"), "60");
        assert_eq!(s.get_string("performancePreset"), "custom");
        assert_eq!(s.get_string("playerName"), "PLAYER 1");
        assert_eq!(s.get_string("menuTheme"), "eternal");
        assert!((s.get_f64("masterVolume") - 0.8).abs() < 1e-9);
        assert!((s.mouse_scale() - 1.0).abs() < 1e-9);

        // `physicsRate` is locked to "60".
        s.set("physicsRate", "30");
        assert_eq!(s.get_string("physicsRate"), "60");

        // Adopting hardware defaults on an old Intel GPU + low-end CPU:
        let mut hw = Settings::new();
        let gpu = classify_gpu("Intel(R) HD Graphics 3000", "Intel");
        assert!(gpu.is_old_intel);
        let cpu = CpuInfo::new(4, 4.0);
        assert!(cpu.low_end_cpu);
        hw.adopt_hardware_defaults(Some(&gpu), Some(&cpu));
        assert_eq!(hw.get_string("performancePreset"), "minimum");
        assert!((hw.get_f64("renderScale") - 0.5).abs() < 1e-9);
        assert_eq!(hw.get_string("shadows"), "off");
        assert_eq!(hw.get_string("audioQuality"), "original");

        // Changing a preset key flips `performancePreset` back to `"custom"`.
        hw.set("shadows", "high");
        assert_eq!(hw.get_string("performancePreset"), "custom");

        // The presets set the same 26 keys as the client build's, adaptive resolution among them and
        // sharpening and the death camera not.
        assert_eq!(PRESET_KEYS.len(), 29);
        assert_eq!(s.get_string("dynamicResolution"), "0");
        s.set("performancePreset", "minimum");
        assert_eq!(s.get_string("dynamicResolution"), "30");
        assert!((s.get_f64("upscaleSharpness") - 0.4).abs() < 1e-9);
        assert_eq!(s.get_string("deathCamera"), "enhanced");
    }

    #[test]
    fn the_foot_camera_survives_later_edits_to_an_old_profile() {
        let mut s = Settings::from_json_str(r#"{"complete":false,"values":{"deathCamera":"classic"}}"#);
        assert_eq!(s.get_string("footCamera"), "enhanced");
        s.set("footCamera", "classic");
        let mut saved = Settings::from_json_str(&serde_json::to_string(&s.to_desktop_snapshot()).unwrap());
        assert_eq!(saved.get_string("deathCamera"), "classic");
        saved.set("frameLimit", "60");
        assert_eq!(saved.to_desktop_snapshot().values["footCamera"], "classic");
    }

    #[test]
    fn resetting_video_on_an_old_profile_leaves_the_default_foot_camera_unwritten() {
        let mut s = Settings::from_json_str(r#"{"complete":false,"values":{}}"#);
        crate::options::reset_page("video", &mut s);
        assert_eq!(s.get_string("footCamera"), "enhanced");
        assert!(!s.to_desktop_snapshot().values.contains_key("footCamera"));
    }

    #[test]
    fn the_foot_camera_starts_enhanced_and_saves_only_a_change() {
        let mut s = Settings::new();
        assert_eq!(s.get_string("footCamera"), "enhanced");
        assert!(!s.to_desktop_snapshot().values.contains_key("footCamera"));
        let old = r#"{"complete":true,"values":{"deathCamera":"classic"}}"#;
        assert_eq!(Settings::from_json_str(old).get_string("footCamera"), "enhanced");
        s.set("footCamera", "classic");
        let saved = serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
        assert_eq!(Settings::from_json_str(&saved).get_string("footCamera"), "classic");
        // The video presets leave it as the player set it.
        s.set("performancePreset", "minimum");
        assert_eq!(s.get_string("footCamera"), "classic");
    }

    #[test]
    fn mouse_sensitivity_scales_down_to_0_1_and_round_trips() {
        let scale_for = |value: f64| {
            let mut s = Settings::new();
            s.set("mouseSensitivity", value);
            s.mouse_scale()
        };
        let scale_05 = 2.0_f64.powf((0.5 - 5.0) / 5.0);
        // Existing defaults, 0.5, and upper range stay bit-for-bit identical.
        assert!((scale_for(5.0) - 1.0).abs() < 1e-12);
        assert!((scale_for(10.0) - 2.0).abs() < 1e-12);
        assert!((scale_for(0.5) - scale_05).abs() < 1e-12);
        // Below 0.5 scales proportionally down to 0.1 without clamping at 0.5.
        for slider in [0.1, 0.2, 0.3, 0.4] {
            let expected = scale_05 * (slider / 0.5);
            let actual = scale_for(slider);
            assert!((actual - expected).abs() < 1e-12, "slider={slider} actual={actual} expected={expected}");
            assert!(actual > 0.0 && actual < scale_05 && actual <= 2.0);
        }
        assert!((scale_for(0.1) - scale_05 * 0.2).abs() < 1e-12);
        // Strictly monotonic across the whole slider range.
        let samples = [0.1, 0.2, 0.3, 0.4, 0.5, 1.0, 2.5, 5.0, 7.5, 10.0];
        for pair in samples.windows(2) {
            assert!(scale_for(pair[0]) < scale_for(pair[1]), "{} < {}", pair[0], pair[1]);
        }
        // Out-of-range and non-finite inputs clamp cleanly to [0.1, 10.0] or fall back to 5.0.
        assert!((scale_for(0.0) - scale_for(0.1)).abs() < 1e-12);
        assert!((scale_for(-3.0) - scale_for(0.1)).abs() < 1e-12);
        assert!((scale_for(15.0) - 2.0).abs() < 1e-12);
        assert!((scale_for(f64::NAN) - 1.0).abs() < 1e-12);
        assert!((scale_for(f64::INFINITY) - 1.0).abs() < 1e-12);

        // JSON snapshot round-trip preserves 0.1..0.4 accurately.
        for slider in [0.1, 0.2, 0.3, 0.4, 0.5, 5.0, 10.0] {
            let mut s = Settings::new();
            s.set("mouseSensitivity", slider);
            let json = serde_json::to_string(&s.to_desktop_snapshot()).unwrap();
            let loaded = Settings::from_json_str(&json);
            assert_eq!(loaded.get_f64("mouseSensitivity"), slider);
            assert!((loaded.mouse_scale() - s.mouse_scale()).abs() < 1e-12);
        }
    }
}
