//! Shell data readers (`common/shell/shell.json`, `common/common.json`,
//! `common/raster-hud/manifest.json`).

use crate::launch::GameFamily;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

/// Root prefix for shell assets in the prepared content tree.
/// Mirrors `SHELL_ROOT`.
pub const SHELL_ROOT: &str = "/common/shell";

/// The movie config's three base fade pairs (`[fadeIn, fadeOut]` in seconds):
/// intros and one-shots, screen loops, and map flyovers.
/// Mirrors `FADES`.
pub mod fades {
    /// Base `[fade_in, fade_out]` in seconds (`[0.0, 0.2]`) for screen intro clips.
    pub const INTRO: [f64; 2] = [0.0, 0.2];
    /// Base `[fade_in, fade_out]` in seconds (`[0.1, 0.5]`) for looping screen backdrops.
    pub const LOOP: [f64; 2] = [0.1, 0.5];
    /// Base `[fade_in, fade_out]` in seconds (`[1.0, 1.0]`) for Instant Action map flyovers.
    pub const FLY: [f64; 2] = [1.0, 1.0];
}

/// The port's screen ids for movies, and the original 2004 screen names that
/// may key them in `shell.json`'s `"movies"` (the first found is taken).
/// Mirrors `MOVIE_SCREENS`.
pub const MOVIE_SCREENS: [(&str, &[&str]); 7] = [
    ("start", &["ifs_start", "ifs_login", "start_screen"]),
    ("main", &["ifs_main", "ifs_main_intro"]),
    ("sp", &["ifs_sp", "ifs_sp_intro", "atat_screen"]),
    (
        "options",
        &[
            "ifs_opt_contmain",
            "ifs_opt_top",
            "ifs_opt_top_intro",
            "coreship_screen",
        ],
    ),
    (
        "briefing",
        &["ifs_sp_briefing", "ifs_sp_briefing_intro", "generic2_screen"],
    ),
    (
        "meta",
        &[
            "ifs_meta_top",
            "ifs_meta_new_load",
            "ifs_meta",
            "ifs_meta_intro",
            "generic3_screen",
        ],
    ),
    ("galaxy", &["ifs_meta_main", "ifs_meta_screen", "gc_screen"]),
];

/// One movie clip `{ url, fade_in, fade_out }` returned by [`read_clip`].
/// Mirrors the `{ url, fadeIn, fadeOut }` object returned by `readClip`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MovieClip {
    /// Resolved content URL (e.g. `"/common/shell/movies/main.bik"`; content prepared by
    /// earlier versions names `main.webm`, which plays the same movie).
    pub url: String,
    /// Fade-in duration in seconds (`fadeIn`).
    pub fade_in: f64,
    /// Fade-out duration in seconds (`fadeOut`).
    pub fade_out: f64,
}

/// A screen's movie pair `{ intro, loop }` returned by [`read_movies`].
/// Mirrors the `{ intro, loop }` entry in `readMovies`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenMovie {
    /// Optional transition intro clip played when entering the screen moving forward.
    pub intro: Option<MovieClip>,
    /// Looping background clip played while the screen remains open (`"loop"` in JSON).
    #[serde(rename = "loop")]
    pub loop_clip: Option<MovieClip>,
}

impl ScreenMovie {
    /// Returns the `common.json` poster still texture name (`"main"`,
    /// `"atat_screen"`, `"coreship_screen"`, `"generic2_screen"`,
    /// `"generic3_screen"`, `"gc_screen"`, `"hoth_screen"`, `"atte_screen"`)
    /// corresponding to this movie's loop or intro URL.
    pub fn poster_still(&self) -> Option<&'static str> {
        self.loop_clip
            .as_ref()
            .or(self.intro.as_ref())
            .and_then(|c| poster_still_for_movie(&c.url))
    }
}

/// Maps a movie path (`"/common/shell/movies/atat_screen.bik"`, any extension) to the
/// corresponding poster still texture key in `common.json` (`"main"`,
/// `"atat_screen"`, `"coreship_screen"`, `"atte_screen"`, `"hoth_screen"`,
/// `"generic2_screen"`, `"generic3_screen"`, `"gc_screen"`, or `"map_<id>"`
/// for Instant Action map flyovers; `"tat3fly"` maps to `"map_unk"`).
pub fn poster_still_for_movie(url: &str) -> Option<&'static str> {
    let stem = url
        .rsplit('/')
        .next()
        .unwrap_or(url)
        .split('.')
        .next()
        .unwrap_or(url);
    match stem {
        "main" | "main_trans" | "start_screen" => Some("main"),
        "atat_screen" | "atat_in" => Some("atat_screen"),
        "coreship_screen" | "coreship_in" => Some("coreship_screen"),
        "atte_screen" | "atte_in" => Some("atte_screen"),
        "hoth_screen" | "hoth_in" => Some("hoth_screen"),
        "generic2_screen" | "generic2_in" => Some("generic2_screen"),
        "generic3_screen" | "generic3_in" => Some("generic3_screen"),
        "gc_screen" => Some("gc_screen"),
        "bes1fly" => Some("map_bes1"),
        "bes2fly" => Some("map_bes2"),
        "end1fly" => Some("map_end1"),
        "geo1fly" => Some("map_geo1"),
        "hot1fly" => Some("map_hot1"),
        "kam1fly" => Some("map_kam1"),
        "kas1fly" => Some("map_kas1"),
        "kas2fly" => Some("map_kas2"),
        "nab1fly" => Some("map_nab1"),
        "nab2fly" => Some("map_nab2"),
        "rhn1fly" => Some("map_rhn1"),
        "rhn2fly" => Some("map_rhn2"),
        "tat1fly" => Some("map_tat1"),
        "tat2fly" => Some("map_tat2"),
        "tat3fly" => Some("map_unk"),
        "yav1fly" => Some("map_yav1"),
        "yav2fly" => Some("map_yav2"),
        _ => None,
    }
}

/// One stage image and optional target rectangle `[x, y, w, h]` on a map's
/// loading screen. Mirrors the `{ url, target }` entries in `readMapLoad`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoadStage {
    /// Resolved content URL of the stage picture (`"/common/shell/load/..."`).
    pub url: String,
    /// Target crop box `[x, y, w, h]` in pixels for zooming into the next stage (`None` on last stage).
    pub target: Option<[f64; 4]>,
}

/// A map's loading screen metadata `{ planet, planet_key, stages }`.
/// Mirrors `readMapLoad`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MapLoad {
    /// Localized or direct display name of the planet (`"GEONOSIS"`, `"NABOO"`, etc.).
    pub planet: Option<String>,
    /// Localization string key (`"planets.geonosis.name"`, etc.) when specified.
    pub planet_key: Option<String>,
    /// Ordered sequence of loading stage pictures (galaxy -> locale -> landsat -> hologram grid).
    pub stages: Vec<LoadStage>,
}

/// Metadata for one era (`"cw"` or `"gcw"`) on a map in `shell.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MapEraInfo {
    /// Whether this era's sub-level was extracted (`Some(false)` marks an unextracted era).
    pub extracted: Option<bool>,
    /// Faction identifiers (`["rep", "cis"]` or `["all", "imp"]`) fighting in this era.
    pub teams: Vec<String>,
    /// Attacking team index (`1` or `2`) from the mission configuration, if present.
    pub attacker: Option<u32>,
    /// Unmodified JSON value of the era entry from `shell.json`.
    pub raw: Value,
    /// The era's name in the game's own words (the 2005 game's maps), or
    /// `None` for a 2004 map, whose era picker has its own names.
    #[serde(default)]
    pub label: Option<String>,
    /// The modes a 2005 map has prepared in this era, each with its name in the
    /// game's own words; empty for a 2004 map (it plays the default mode).
    #[serde(default)]
    pub modes: Vec<MapMode>,
}

/// One prepared mode of a 2005 map's era: its code (`"eli"`, `"con"`, ...)
/// and its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct MapMode {
    pub code: String,
    pub label: String,
}

impl MapEraInfo {
    /// Whether the import holds a playable battle for this era (`extracted !== false`).
    pub fn is_extracted(&self) -> bool {
        self.extracted != Some(false)
    }
}

/// One map entry in `shell.json`'s `"maps"`:
/// `{ family, id, name, name_key, extracted, eras, fly, load }`.
///
/// Mirrors `readMaps` in `src/shell/data.js` plus `family` (`swbf1` by default,
/// or parsed from `"swbf1/hot1"` / `"swbf2/hot1"` per `MULTIPLAYER.md`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellMap {
    /// Game family (`swbf1` by default, or `swbf2` when prefixed with `"swbf2/"`).
    #[serde(default)]
    pub family: GameFamily,
    /// Bare lowercase map identifier (`"bes1"`, `"geo1"`, `"nab2"`, etc.).
    pub id: String,
    /// Localized display title (`"NABOO: THEED"`, etc.), falling back to `id.to_ascii_uppercase()`.
    pub name: String,
    /// Whether the catalog supplied a nonblank display title.
    #[serde(skip)]
    pub title_resolved: bool,
    /// Optional localization key (`"mapname.name.nab2"`, etc.) in `common.json` / `shell.json`.
    pub name_key: Option<String>,
    /// Top-level extraction flag (`None` when `shell.json` did not specify a boolean).
    pub extracted: Option<bool>,
    /// Per-era (`"cw"`, `"gcw"`) availability and team metadata.
    pub eras: BTreeMap<String, MapEraInfo>,
    /// Optional Instant Action flyover preview movie clip (`fades::FLY = [1.0, 1.0]`).
    pub fly: Option<MovieClip>,
    /// Optional loading screen planet and stage zoom sequence (`readMapLoad`).
    pub load: Option<MapLoad>,
    /// The mod a map comes from (docs/mods-internals.md); none for the game's own maps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    /// The mod's name, shown with the map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_name: Option<String>,
    /// The mod's authors, credited with the map.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mod_authors: Vec<String>,
}

impl ShellMap {
    /// Returns the eras (`"cw"`, `"gcw"`) that this map has extracted battles
    /// for, matching `eras(map)`.
    pub fn playable_eras(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        for era in ["cw", "gcw"] {
            if let Some(info) = self.eras.get(era) {
                if info.is_extracted() {
                    out.push(era);
                }
            }
        }
        out
    }

    /// Returns the family-prefixed map id (`"swbf1/nab2"`).
    pub fn prefixed_id(&self) -> String {
        format!("{}/{}", self.family, self.id)
    }

    /// The id the server browser knows this map by: the bare id for a 2004 map
    /// (as listings and released filters always used), the qualified id for a
    /// 2005 map (`"swbf2/tat2"`, as a 2005 battle publishes it).
    pub fn browser_id(&self) -> std::borrow::Cow<'_, str> {
        match self.family {
            GameFamily::Swbf2 => format!("{}{}", bfe_family::swbf2::PREFIX, self.id).into(),
            GameFamily::Swbf1 => self.id.as_str().into(),
        }
    }

    /// The title and lookup key used by the server browser.
    pub fn browser_catalog_entry(&self) -> bfe_online::browser::MapCatalogEntry {
        bfe_online::browser::MapCatalogEntry { id: self.browser_id().into_owned(), name: self.name.clone(), title_resolved: self.title_resolved }
    }

    /// Whether `id` is [`Self::browser_id`], without allocating.
    pub fn has_browser_id(&self, id: &str) -> bool {
        match self.family {
            GameFamily::Swbf2 => bfe_family::swbf2::bare_map(id) == Some(self.id.as_str()),
            GameFamily::Swbf1 => self.id == id,
        }
    }

    /// Returns the `common.json` texture name for this map's still preview
    /// (`"map_<id>"`, or `"map_unk"` for `tat3` / unknown maps).
    pub fn preview_still(&self) -> String {
        format!("map_{}", self.id)
    }
}

/// Crosshair edge texture paths for the loading screen (`{ horz, vert, corner }`).
/// Mirrors `edges` in `readLoad`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LoadEdges {
    /// Horizontal crosshair line texture path (`load_edge_horz`).
    pub horz: Option<String>,
    /// Vertical crosshair line texture path (`load_edge_vert`).
    pub vert: Option<String>,
    /// Optional crosshair corner texture path.
    pub corner: Option<String>,
}

/// Shared loading screen art and timing `{ backdrop, disk, leds, edges, text,
/// track, zoom, hold }`.
/// Mirrors `readLoad`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoadChrome {
    /// Fallback backdrop texture path shown when a map has no stage pictures.
    pub backdrop: Option<String>,
    /// Rotating `LOADING` disk texture path (`load_rotating_disk`).
    pub disk: Option<String>,
    /// LED square texture paths (`load_led_0`, etc.).
    pub leds: Vec<String>,
    /// Crosshair tracking line textures (`horz`, `vert`, `corner`).
    pub edges: LoadEdges,
    /// Localization string key for the `"LOADING"` label (`"common.loading"` by default).
    pub text: String,
    /// Duration in seconds (`3.5` default) of the horizontal + vertical crosshair tracking phase.
    pub track: f64,
    /// Duration in seconds (`1.0` default) of each stage zoom transition.
    pub zoom: f64,
    /// Duration in seconds (`0.0` default) to hold the final stage after the last zoom finishes.
    pub hold: f64,
}

impl Default for LoadChrome {
    fn default() -> Self {
        Self {
            backdrop: None,
            disk: None,
            leds: Vec::new(),
            edges: LoadEdges::default(),
            text: "common.loading".to_string(),
            track: 3.5,
            zoom: 1.0,
            hold: 0.0,
        }
    }
}

/// Music track entry from `shell.json`'s `"music"`:
/// `{ name, url, properties, soundtrack }`.
/// Mirrors the `music` array entries in `readShellData`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MusicTrack {
    /// Cue identifier (`"shell_clonewars"`, `"shell_galacticconquest"`, or `"track1"`).
    pub name: String,
    /// Resolved content URL of the `.opus` / `.ogg` music file.
    pub url: String,
    /// Optional list of `SoundProperties` group names this track belongs to (`"shell_soundtrack"`, etc.).
    pub properties: Option<Vec<String>>,
    /// Whether this track participates in the default `shell_soundtrack` rotation (`soundtrack !== false`).
    pub soundtrack: bool,
}

/// Sound override entry from `shell.json`'s `"sounds"`:
/// `{ url, gain, pitch }`.
/// Mirrors the `sounds` object entries in `readShellData`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellSoundDef {
    /// Resolved content URL of the sound file.
    pub url: String,
    /// Linear amplitude multiplier (`1.0` default).
    pub gain: f64,
    /// Playback pitch multiplier (`1.0` default).
    pub pitch: f64,
}

/// Bitmap font descriptor from `common.json`'s `"fonts"`.
/// Each glyph row has up to 11 numbers:
/// `[code, page, advance, x0, x1, y0, y1, u0, v0, u1, v1]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShellFont {
    /// Vertical distance in pixels between baselines (`16.0` default).
    pub line_height: f64,
    /// Distance in pixels from the top of the line box to the alphabetic baseline.
    pub baseline: f64,
    /// Horizontal and vertical glyph scale factors (`[1.0, 1.0]` default).
    pub scale: [f64; 2],
    /// Texture names in `common.json` for each atlas page of this bitmap font.
    pub pages: Vec<String>,
    /// Glyph metric and UV rows `[code, page, advance, x0, x1, y0, y1, u0, v0, u1, v1]`.
    pub glyphs: Vec<Vec<f64>>,
}

/// Lookup table resolving a `common.json` texture name to its content path
/// (using the 4x upscale in `/common/raster-hud/` when `manifest.json` has one,
/// else `/common/<path>`).
/// Mirrors `textureFiles(common, raster)`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureFiles {
    /// Map from `common.json` texture name (`"load_rotating_disk"`) to relative path (`"textures/load_rotating_disk.png"`).
    common_textures: BTreeMap<String, String>,
    /// Map from `common.json` relative texture path to its 4x upscaled filename in `raster-hud/manifest.json`.
    raster_files: BTreeMap<String, String>,
}

impl TextureFiles {
    /// Resolves a `common.json` texture name (e.g. `"load_rotating_disk"`) to
    /// its content path, or `None` if `common.json` does not define `name`.
    pub fn get(&self, name: &str) -> Option<String> {
        let path = self.common_textures.get(name)?;
        if let Some(upscaled) = self.raster_files.get(path) {
            Some(format!("/common/raster-hud/{upscaled}"))
        } else {
            Some(format!("/common/{path}"))
        }
    }

    /// Returns the raw `common.json` texture map (`name -> relative_path`)
    /// for callers that inspect available HUD and shell textures directly.
    pub fn common_textures(&self) -> &BTreeMap<String, String> {
        &self.common_textures
    }
}

/// Normalized shell data returned by [`read_shell_data`].
/// Mirrors the object returned by `readShellData(shell, common, raster)`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShellData {
    /// `true` when `shell.json` was absent or `null`.
    pub missing: bool,
    /// Resolver mapping `common.json` texture names to `/common/raster-hud/` or `/common/` paths.
    pub textures: TextureFiles,
    /// Screen movies indexed by both raw lowercased `shell.json` keys and canonical screen ids.
    pub movies: BTreeMap<String, ScreenMovie>,
    /// Extracted map entries with per-era metadata, flyover clips, and loading stage sequences.
    pub maps: Vec<ShellMap>,
    /// Each prepared 2005 map's first loading picture by map id, as a path
    /// under the 2005 game data (`common/shell/<picture>` named by `load2.json`).
    #[serde(default)]
    pub swbf2_pictures: BTreeMap<String, String>,
    /// The 2005 game data, when the menu's sounds and music come from there: a library without the 2004 menu.
    #[serde(skip)]
    pub sound_dir: Option<std::path::PathBuf>,
    /// Shell music tracks (`shell_soundtrack` and screen-specific cues like `shell_galacticconquest`).
    pub music: Vec<MusicTrack>,
    /// Transition whoosh sound URLs (`shell_transition1..10`).
    pub whooshes: Vec<String>,
    /// Sound overrides declared directly in `shell.json`'s `"sounds"` table.
    pub sounds: BTreeMap<String, ShellSoundDef>,
    /// Loading screen disk, LED, crosshair edge textures, and `track`/`zoom`/`hold` timing.
    pub load: LoadChrome,
    /// Merged localization string table (`common.strings` overlaid with `shell.strings`).
    pub strings: BTreeMap<String, String>,
    /// Bitmap font descriptors (`gamefont_tiny`, `gamefont_small`, `gamefont_medium`, `gamefont_large`).
    pub fonts: BTreeMap<String, ShellFont>,
    /// Resolved texture URLs for every atlas page referenced by `fonts`.
    pub pages: BTreeMap<String, String>,
    /// The 2005 game's words for its maps and modes, read with its maps
    /// ([`swbf2_texts`]): each map's `"Planet: Place"` title and line (by map
    /// id), each mode's name and line (by mode code).
    #[serde(default)]
    pub later_texts: Swbf2Texts,
    /// Which prepared 2005 missions play (`swbf2/.content/missions.json`, written
    /// by the preparation): `None` when the file is absent, and then every
    /// prepared mission counts as playable.
    #[serde(default)]
    pub later_playable: Option<std::collections::BTreeSet<String>>,
    /// Only the prepared entries the game's multiplayer list offers.
    #[serde(default)]
    pub later_online: Option<std::collections::BTreeSet<String>>,
    /// Where a sparse mod can inherit unchanged script chains from the library.
    #[serde(skip)]
    pub later_library: Option<std::path::PathBuf>,
    /// Each prepared map's picture as a file under the content folder, by
    /// `<family>/<map>` ([`map_pictures`]).
    #[serde(default)]
    pub map_pictures: BTreeMap<String, String>,
    /// When the movie is damaged or disappears after indexing, use its prepared still.
    #[serde(skip)]
    pub picture_movies: BTreeMap<String, (crate::movies::Source, Option<String>)>,
}

/// The 2005 game's own descriptions of its maps and modes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Swbf2Texts {
    #[serde(default)]
    pub custom_map_color: bool,
    /// Authored map name colours for the Instant Action and host lists.
    #[serde(default)]
    pub map_colors: BTreeMap<String, bfe_content::mods::MapListColors>,
    /// Map id -> (title, line): `mapname.description.<map>` split at its first line break.
    pub maps: BTreeMap<String, (String, String)>,
    /// Mode code -> (name, line): `modename.description.<mode>` split the same way.
    pub modes: BTreeMap<String, (String, String)>,
    /// Mode descriptions supplied by a mod, including modes also present in the library.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub mod_modes: std::collections::BTreeSet<String>,
    /// A mission's AddMe description takes precedence over general mode help.
    #[serde(default)]
    pub mission_help: BTreeMap<String, String>,
    /// Mission id to the mod name and the features the winning script needs.
    #[serde(skip)]
    pub missing_features: BTreeMap<String, (std::sync::Arc<str>, String)>,
}

impl ShellData {
    /// The games this player has prepared, `[2004, 2005]`: a game with a
    /// prepared map in the menus' data.
    pub fn prepared_games(&self) -> [bool; 2] {
        let has = |family| self.maps.iter().any(|m| m.family == family && m.extracted != Some(false));
        [has(bfe_family::GameFamily::Swbf1), has(bfe_family::GameFamily::Swbf2)]
    }
}

/// Resolves a path from `shell.json`: relative to `root` (defaulting to
/// [`SHELL_ROOT`]), or unchanged when it starts with `"/"` or a URI scheme.
///
/// Mirrors `resolveUrl(path, root)`.
pub fn resolve_url(path: Option<&str>, root: &str) -> Option<String> {
    let path = path?;
    if path.is_empty() {
        return None;
    }
    if path.starts_with('/') || has_scheme(path) {
        return Some(path.to_string());
    }
    let stripped = path.strip_prefix("./").unwrap_or(path);
    Some(format!("{root}/{stripped}"))
}

/// Checks whether `path` begins with an RFC 3986 URI scheme (`^[a-zA-Z][a-zA-Z0-9+.-]*:`).
/// Mirrors `/^[a-z][a-z0-9+.-]*:/i.test(path)` in `resolveUrl`.
fn has_scheme(path: &str) -> bool {
    let Some((scheme, _)) = path.split_once(':') else {
        return false;
    };
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'.' || b == b'-')
}

/// Coerces an optional JSON number or non-empty numeric string into a finite `f64`,
/// returning `fallback` for `None`, `null`, `""`, or `NaN`/`±inf`.
/// Mirrors `const number = (value, fallback) => ...`.
fn number(value: Option<&Value>, fallback: f64) -> f64 {
    let Some(v) = value else {
        return fallback;
    };
    if v.is_null() {
        return fallback;
    }
    if let Some(n) = v.as_f64() {
        if n.is_finite() {
            return n;
        }
    } else if let Some(s) = v.as_str() {
        if !s.is_empty() {
            if let Ok(n) = s.parse::<f64>() {
                if n.is_finite() {
                    return n;
                }
            }
        }
    }
    fallback
}

/// Normalizes one movie clip `{ url, fade_in, fade_out }` from a path string or
/// `{ file | url | movie, fadeIn, fadeOut }`, using `own` and `[fade_in, fade_out]`
/// defaults where omitted.
pub fn read_clip(
    value: Option<&Value>,
    default_fades: [f64; 2],
    own_fades: [Option<f64>; 2],
) -> Option<MovieClip> {
    let value = value?;
    let path = if let Some(s) = value.as_str() {
        Some(s)
    } else if let Some(obj) = value.as_object() {
        obj.get("file")
            .or_else(|| obj.get("url"))
            .or_else(|| obj.get("movie"))
            .and_then(Value::as_str)
    } else {
        None
    };
    let url = resolve_url(path, SHELL_ROOT)?;
    let obj = value.as_object();
    let def_in = own_fades[0].filter(|n| n.is_finite()).unwrap_or(default_fades[0]);
    let def_out = own_fades[1].filter(|n| n.is_finite()).unwrap_or(default_fades[1]);
    let fade_in = number(obj.and_then(|o| o.get("fadeIn")), def_in);
    let fade_out = number(obj.and_then(|o| o.get("fadeOut")), def_out);
    Some(MovieClip {
        url,
        fade_in,
        fade_out,
    })
}

/// Returns per-screen `(intro_fades, loop_fades)` overrides from `OWN_FADES`:
/// - `"main"`: intro cuts straight into loop (`[0, 0]`), loop fades `[0, 0.5]`.
/// - `"briefing"` and `"meta"`: intro fades both ways over 1 second (`[1, 1]`).
fn own_screen_fades(id: &str) -> (Option<[f64; 2]>, Option<[f64; 2]>) {
    match id {
        "main" => (Some([0.0, 0.0]), Some([0.0, 0.5])),
        "briefing" => (Some([1.0, 1.0]), None),
        "meta" => (Some([1.0, 1.0]), None),
        _ => (None, None),
    }
}

/// Parses a single `shell.json` movie entry (`{ intro, loop | background, fadeIn,
/// fadeOut, introFadeIn, introFadeOut }` or a bare loop path string) into a
/// [`ScreenMovie`], applying `own_intro` / `own_loop` overrides before [`fades`].
fn read_screen_movie(
    entry: &Value,
    own_intro: Option<[f64; 2]>,
    own_loop: Option<[f64; 2]>,
) -> Option<ScreenMovie> {
    let obj = entry.as_object();
    let intro_fades = own_intro.unwrap_or(fades::INTRO);
    let loop_fades = own_loop.unwrap_or(fades::LOOP);

    let intro_own = [
        obj.and_then(|o| o.get("introFadeIn")).and_then(Value::as_f64),
        obj.and_then(|o| o.get("introFadeOut")).and_then(Value::as_f64),
    ];
    let intro = read_clip(obj.and_then(|o| o.get("intro")), intro_fades, intro_own);

    let loop_val = if let Some(o) = obj {
        o.get("loop").or_else(|| o.get("background"))
    } else if entry.is_string() {
        Some(entry)
    } else {
        None
    };
    let loop_own = [
        obj.and_then(|o| o.get("fadeIn")).and_then(Value::as_f64),
        obj.and_then(|o| o.get("fadeOut")).and_then(Value::as_f64),
    ];
    let loop_clip = read_clip(loop_val, loop_fades, loop_own);

    if intro.is_some() || loop_clip.is_some() {
        Some(ScreenMovie { intro, loop_clip })
    } else {
        None
    }
}

/// Normalizes `shell.json`'s `"movies"` under both each entry's own lowercased
/// name and the port's screen ids ([`MOVIE_SCREENS`]).
///
/// Mirrors `readMovies(movies)`.
pub fn read_movies(movies: Option<&Value>) -> BTreeMap<String, ScreenMovie> {
    let mut out = BTreeMap::new();
    let mut by_name: Vec<(String, &Value)> = Vec::new();
    if let Some(obj) = movies.and_then(Value::as_object) {
        for (k, v) in obj {
            let lower = k.to_ascii_lowercase();
            if let Some(existing) = by_name.iter_mut().find(|(ek, _)| ek == &lower) {
                existing.1 = v;
            } else {
                by_name.push((lower, v));
            }
        }
    }
    // First preserve every entry under its own lowercased name (`ifs_meta_load`, etc.)
    // using the base `FADES` defaults.
    for (name, entry) in &by_name {
        if !entry.is_null() {
            if let Some(movie) = read_screen_movie(entry, None, None) {
                out.insert(name.clone(), movie);
            }
        }
    }
    // Then bind each canonical screen id (`start`, `main`, `sp`, `options`,
    // `briefing`, `meta`, `galaxy`) to the first matching alias in `MOVIE_SCREENS`,
    // applying `own_screen_fades(id)`.
    for (id, aliases) in MOVIE_SCREENS {
        let found = std::iter::once(id)
            .chain(aliases.iter().copied())
            .find_map(|candidate| {
                by_name
                    .iter()
                    .find(|(k, v)| k == candidate && !v.is_null())
                    .map(|(_, v)| *v)
            });
        if let Some(entry) = found {
            let (own_intro, own_loop) = own_screen_fades(id);
            if let Some(movie) = read_screen_movie(entry, own_intro, own_loop) {
                out.insert(id.to_string(), movie);
            }
        }
    }
    out
}

/// Parses a 4-number target rectangle `[x, y, w, h]` from an array or an
/// `{ x, y, w | width, h | height }` object.
/// Mirrors `rect(value)`.
fn rect(value: Option<&Value>) -> Option<[f64; 4]> {
    let value = value?;
    if let Some(arr) = value.as_array() {
        if arr.len() < 4 {
            return None;
        }
        let mut out = [0.0; 4];
        for (i, item) in arr.iter().take(4).enumerate() {
            let n = item.as_f64().filter(|v| v.is_finite())?;
            out[i] = n;
        }
        return Some(out);
    }
    let obj = value.as_object()?;
    let x = obj.get("x")?.as_f64().filter(|v| v.is_finite())?;
    let y = obj.get("y")?.as_f64().filter(|v| v.is_finite())?;
    let w = obj
        .get("w")
        .or_else(|| obj.get("width"))?
        .as_f64()
        .filter(|v| v.is_finite())?;
    let h = obj
        .get("h")
        .or_else(|| obj.get("height"))?
        .as_f64()
        .filter(|v| v.is_finite())?;
    Some([x, y, w, h])
}

/// Reads a map's loading screen `{ planet, planet_key, stages }` from `load`.
/// Mirrors `readMapLoad(load, strings)`.
pub fn read_map_load(load: Option<&Value>, strings: &BTreeMap<String, String>) -> Option<MapLoad> {
    let load = load?;
    if load.is_null() {
        return None;
    }
    let obj = load.as_object();
    let list = if let Some(arr) = load.as_array() {
        Some(arr)
    } else if let Some(o) = obj {
        o.get("stages")
            .or_else(|| o.get("zoom"))
            .or_else(|| o.get("images"))
            .and_then(Value::as_array)
    } else {
        None
    };

    // Extract each stage's image URL (`image`, `texture`, `file`, `url`, or a
    // bare string) and optional 4-number zoom target rectangle (`target` or `rect`),
    // dropping stages whose URL is missing or empty.
    let mut stages = Vec::new();
    if let Some(arr) = list {
        for stage in arr {
            let raw_url = if let Some(s) = stage.as_str() {
                Some(s)
            } else if let Some(s_obj) = stage.as_object() {
                s_obj
                    .get("image")
                    .or_else(|| s_obj.get("texture"))
                    .or_else(|| s_obj.get("file"))
                    .or_else(|| s_obj.get("url"))
                    .and_then(Value::as_str)
            } else {
                None
            };
            if let Some(url) = resolve_url(raw_url, SHELL_ROOT) {
                let target = stage.as_object().and_then(|s_obj| {
                    rect(s_obj.get("target").or_else(|| s_obj.get("rect")))
                });
                stages.push(LoadStage { url, target });
            }
        }
    }

    // Resolve the planet's display name: strings starting with `"planets."` are
    // treated as localization keys into `strings`, while any other string in
    // `planet` or `name` is used as a direct fallback label.
    let is_key = |v: &str| v.starts_with("planets.");
    let planet_str = obj.and_then(|o| o.get("planet")).and_then(Value::as_str);
    let name_str = obj.and_then(|o| o.get("name")).and_then(Value::as_str);
    let key = obj
        .and_then(|o| o.get("planetKey").or_else(|| o.get("nameKey")))
        .and_then(Value::as_str)
        .or_else(|| planet_str.filter(|s| is_key(s)))
        .map(str::to_string);
    let text = [planet_str, name_str]
        .into_iter()
        .flatten()
        .find(|s| !is_key(s))
        .map(str::to_string);
    let planet = key
        .as_deref()
        .and_then(|k| strings.get(k))
        .filter(|s| !s.is_empty())
        .cloned()
        .or(text);

    Some(MapLoad {
        planet,
        planet_key: key,
        stages,
    })
}

/// Reads `shell.json`'s `"maps"` array or object into a list of [`ShellMap`]s.
/// Mirrors `readMaps(maps, strings)`.
pub fn read_maps(maps: Option<&Value>, strings: &BTreeMap<String, String>) -> Vec<ShellMap> {
    let Some(maps) = maps else {
        return Vec::new();
    };
    // Accept `maps` either as an array of `{ id, ... }` objects or as an
    // `{ [id]: { ... } }` map object, matching `readMaps`.
    let mut entries: Vec<(String, &Value)> = Vec::new();
    if let Some(arr) = maps.as_array() {
        for item in arr {
            if let Some(id) = item.as_object().and_then(|o| o.get("id")).and_then(Value::as_str) {
                entries.push((id.to_string(), item));
            }
        }
    } else if let Some(obj) = maps.as_object() {
        for (id, val) in obj {
            if val.is_object() {
                entries.push((id.clone(), val));
            }
        }
    }

    entries
        .into_iter()
        .map(|(raw_id, map)| {
            let obj = map.as_object();
            // Lowercase the map id and split any `"swbf1/"` or `"swbf2/"` family
            // prefix; an explicit `"family"` field on the map object overrides the prefix.
            let lower_id = raw_id.to_ascii_lowercase();
            let (id_family, bare_id) = match lower_id.split_once('/') {
                Some((f, rest)) => (GameFamily::parse(f).unwrap_or(GameFamily::Swbf1), rest.to_string()),
                None => (GameFamily::Swbf1, lower_id),
            };
            let family = obj
                .and_then(|o| o.get("family"))
                .and_then(Value::as_str)
                .and_then(GameFamily::parse)
                .unwrap_or(id_family);
            let name_key = obj
                .and_then(|o| o.get("nameKey"))
                .and_then(Value::as_str)
                .map(str::to_string);
            // Resolve the map's display title: explicit `map.name` first, then
            // `strings[map.nameKey]`, falling back to `bare_id.to_ascii_uppercase()`.
            let title = obj
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| name_key.as_deref().and_then(|k| strings.get(k)).cloned());
            let title_resolved = title.as_ref().is_some_and(|name| !name.trim().is_empty());
            let name = title.unwrap_or_else(|| bare_id.to_ascii_uppercase());
            let extracted = obj.and_then(|o| o.get("extracted")).and_then(Value::as_bool);
            // Copy per-era (`"cw"`, `"gcw"`) extraction status, faction `teams`,
            // and `attacker` index from `map.eras`.
            let mut eras = BTreeMap::new();
            if let Some(eras_obj) = obj.and_then(|o| o.get("eras")).and_then(Value::as_object) {
                for (era_id, era_val) in eras_obj {
                    let e_obj = era_val.as_object();
                    let era_extracted =
                        e_obj.and_then(|eo| eo.get("extracted")).and_then(Value::as_bool);
                    let teams = e_obj
                        .and_then(|eo| eo.get("teams"))
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    let attacker = e_obj
                        .and_then(|eo| eo.get("attacker"))
                        .and_then(Value::as_u64)
                        .map(|n| n as u32);
                    eras.insert(
                        era_id.clone(),
                        MapEraInfo {
                            extracted: era_extracted,
                            teams,
                            attacker,
                            raw: era_val.clone(),
                            ..MapEraInfo::default()
                        },
                    );
                }
            }
            let fly = read_clip(obj.and_then(|o| o.get("fly")), fades::FLY, [None, None]);
            let load = read_map_load(obj.and_then(|o| o.get("load")), strings);
            ShellMap {
                family,
                id: bare_id,
                title_resolved,
                name,
                name_key,
                extracted,
                eras,
                fly,
                load,
                mod_id: None,
                mod_name: None,
                mod_authors: Vec::new(),
            }
        })
        .collect()
}

/// Reads the loading screen's own art and timing `{ backdrop, disk, leds, edges,
/// text, track, zoom, hold }`.
pub fn read_load(load: Option<&Value>, textures: &TextureFiles) -> LoadChrome {
    let obj = load.and_then(Value::as_object);
    // Resolve a loading art reference: bare identifiers without `'/'` or `'.'`
    // are looked up in `common.json` via `textures.get(s)` (preferring 4x
    // upscales in `/common/raster-hud/`), while file paths are resolved relative
    // to `SHELL_ROOT` (`/common/shell`), matching `art(value)` in `readLoad`.
    let art = |val: Option<&Value>| -> Option<String> {
        let s = val?.as_str()?;
        if s.is_empty() {
            return None;
        }
        if !s.contains('/') && !s.contains('.') {
            textures.get(s)
        } else {
            resolve_url(Some(s), SHELL_ROOT)
        }
    };

    // Read `load.targetTime` / `load.timing` (`[track, zoom, hold]` array or
    // `{ track | stage, zoom, hold }` object); defaults are `track = 3.5s`,
    // `zoom = 1.0s`, and `hold = 0.0s` (`LoadDisplay`'s `TargetTime` pair).
    let pair = obj.and_then(|o| o.get("targetTime").or_else(|| o.get("timing")));
    let (track_val, zoom_val, hold_val) = if let Some(arr) = pair.and_then(Value::as_array) {
        (arr.first(), arr.get(1), arr.get(2))
    } else if let Some(p_obj) = pair.and_then(Value::as_object) {
        (
            p_obj.get("track").or_else(|| p_obj.get("stage")),
            p_obj.get("zoom"),
            p_obj.get("hold"),
        )
    } else {
        (None, None, None)
    };

    // Resolve the horizontal, vertical, and corner crosshair textures from
    // `load.crosshair` or `load.edges` (`horz`/`horizontal`, `vert`/`vertical`, `corner`).
    let edges_obj = obj
        .and_then(|o| o.get("crosshair").or_else(|| o.get("edges")))
        .and_then(Value::as_object);
    let edges = LoadEdges {
        horz: art(edges_obj.and_then(|e| e.get("horz").or_else(|| e.get("horizontal")))),
        vert: art(edges_obj.and_then(|e| e.get("vert").or_else(|| e.get("vertical")))),
        corner: art(edges_obj.and_then(|e| e.get("corner"))),
    };

    let leds = obj
        .and_then(|o| o.get("leds"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| art(Some(v))).collect())
        .unwrap_or_default();

    let text = obj
        .and_then(|o| o.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("common.loading")
        .to_string();

    LoadChrome {
        backdrop: art(obj.and_then(|o| o.get("backdrop"))),
        disk: art(obj.and_then(|o| o.get("disk").or_else(|| o.get("rotatingDisk")))),
        leds,
        edges,
        text,
        track: number(track_val, 3.5),
        zoom: number(zoom_val, 1.0),
        hold: number(hold_val, 0.0),
    }
}

/// Builds a [`TextureFiles`] lookup from `common.json` and
/// `raster-hud/manifest.json`.
pub fn texture_files(common: Option<&Value>, raster: Option<&Value>) -> TextureFiles {
    let mut common_textures = BTreeMap::new();
    if let Some(obj) = common
        .and_then(|c| c.get("textures"))
        .and_then(Value::as_object)
    {
        for (name, path) in obj {
            if let Some(s) = path.as_str() {
                common_textures.insert(name.clone(), s.to_string());
            }
        }
    }
    let mut raster_files = BTreeMap::new();
    if let Some(obj) = raster
        .and_then(|r| r.get("textures"))
        .and_then(Value::as_object)
    {
        for (path, info) in obj {
            if let Some(file) = info
                .as_object()
                .and_then(|o| o.get("file"))
                .and_then(Value::as_str)
            {
                raster_files.insert(path.clone(), file.to_string());
            }
        }
    }
    TextureFiles {
        common_textures,
        raster_files,
    }
}

/// Reads bitmap fonts and their resolved page texture paths from `common.json`
/// and `raster-hud/manifest.json`.
///
/// Mirrors `readFonts(common, raster)`.
pub fn read_fonts(
    common: Option<&Value>,
    raster: Option<&Value>,
) -> (BTreeMap<String, ShellFont>, BTreeMap<String, String>) {
    let file = texture_files(common, raster);
    // Some localized catalogs vary the case of atlas names. Keep exact
    // matches first and index the texture keys once on the first miss.
    let folded = std::cell::LazyCell::new(|| {
        let mut keys = BTreeMap::new();
        for key in file.common_textures().keys() {
            keys.entry(key.to_ascii_lowercase()).or_insert(key.as_str());
        }
        keys
    });
    let page_url = |name: &str| {
        file.get(name)
            .or_else(|| file.get(folded.get(&name.to_ascii_lowercase())?))
    };
    let mut fonts = BTreeMap::new();
    let mut pages = BTreeMap::new();

    if let Some(fonts_obj) = common
        .and_then(|c| c.get("fonts"))
        .and_then(Value::as_object)
    {
        for (name, font_val) in fonts_obj {
            let Some(f_obj) = font_val.as_object() else {
                continue;
            };
            // Read bitmap font metrics (`lineHeight`, `baseline`, `scale`), resolve
            // each atlas page texture name through `TextureFiles`, and collect
            // numeric glyph rows (`[code, page, advance, x0, x1, y0, y1, u0, v0, u1, v1]`).
            let line_height = number(f_obj.get("lineHeight"), 16.0);
            let baseline = number(f_obj.get("baseline"), line_height);
            let scale = f_obj
                .get("scale")
                .and_then(Value::as_array)
                .filter(|a| a.len() >= 2)
                .map(|a| [number(a.first(), 1.0), number(a.get(1), 1.0)])
                .unwrap_or([1.0, 1.0]);
            let mut font_pages = Vec::new();
            if let Some(p_arr) = f_obj.get("pages").and_then(Value::as_array) {
                for p in p_arr {
                    if let Some(page_name) = p.as_str() {
                        font_pages.push(page_name.to_string());
                        if !page_name.is_empty() {
                            if let Some(url) = page_url(page_name) {
                                pages.insert(page_name.to_string(), url);
                            }
                        }
                    } else {
                        font_pages.push(String::new());
                    }
                }
            }
            let mut glyphs = Vec::new();
            if let Some(g_arr) = f_obj.get("glyphs").and_then(Value::as_array) {
                for g in g_arr {
                    if let Some(row_arr) = g.as_array().filter(|a| a.len() >= 8) {
                        let row: Vec<f64> =
                            row_arr.iter().map(|v| number(Some(v), 0.0)).collect();
                        glyphs.push(row);
                    }
                }
            }
            fonts.insert(
                name.clone(),
                ShellFont {
                    line_height,
                    baseline,
                    scale,
                    pages: font_pages,
                    glyphs,
                },
            );
        }
    }
    (fonts, pages)
}

/// Normalizes `shell.json`, `common.json`, and `raster-hud/manifest.json` into
/// a [`ShellData`] struct.
///
/// Mirrors `readShellData(shell, common, raster)`.
pub fn read_shell_data(
    shell: Option<&Value>,
    common: Option<&Value>,
    raster: Option<&Value>,
) -> ShellData {
    // Merge localization strings with `shell.strings` taking precedence over
    // `common.strings`.
    let mut strings = BTreeMap::new();
    if let Some(c_strings) = common
        .and_then(|c| c.get("strings"))
        .and_then(Value::as_object)
    {
        for (k, v) in c_strings {
            if let Some(s) = v.as_str() {
                strings.insert(k.clone(), s.to_string());
            }
        }
    }
    if let Some(s_strings) = shell
        .and_then(|s| s.get("strings"))
        .and_then(Value::as_object)
    {
        for (k, v) in s_strings {
            if let Some(s) = v.as_str() {
                strings.insert(k.clone(), s.to_string());
            }
        }
    }

    // Normalize `shell.sounds` overrides (`name -> { url, gain, pitch }`),
    // defaulting `gain` and `pitch` to `1.0` when omitted.
    let mut sounds = BTreeMap::new();
    if let Some(s_sounds) = shell
        .and_then(|s| s.get("sounds"))
        .and_then(Value::as_object)
    {
        for (name, value) in s_sounds {
            let raw_path = if let Some(s) = value.as_str() {
                Some(s)
            } else if let Some(obj) = value.as_object() {
                obj.get("file").or_else(|| obj.get("url")).and_then(Value::as_str)
            } else {
                None
            };
            if let Some(url) = resolve_url(raw_path, SHELL_ROOT) {
                let obj = value.as_object();
                let gain = number(obj.and_then(|o| o.get("gain")), 1.0);
                let pitch = number(obj.and_then(|o| o.get("pitch")), 1.0);
                sounds.insert(name.clone(), ShellSoundDef { url, gain, pitch });
            }
        }
    }

    let textures = texture_files(common, raster);
    let movies = read_movies(shell.and_then(|s| s.get("movies")));
    let maps = read_maps(shell.and_then(|s| s.get("maps")), &strings);

    // Normalize `shell.music`: each entry may be a path string or an object
    // `{ name, file | url, properties, soundtrack }`, defaulting `name` to
    // `"track1"`, `"track2"`, ... and `soundtrack` to `true` unless explicitly `false`.
    let mut music = Vec::new();
    if let Some(m_arr) = shell
        .and_then(|s| s.get("music"))
        .and_then(Value::as_array)
    {
        for (i, track) in m_arr.iter().enumerate() {
            let obj = track.as_object();
            let raw_path = if let Some(s) = track.as_str() {
                Some(s)
            } else if let Some(o) = obj {
                o.get("file").or_else(|| o.get("url")).and_then(Value::as_str)
            } else {
                None
            };
            let Some(url) = resolve_url(raw_path, SHELL_ROOT) else {
                continue;
            };
            let name = obj
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| format!("track{}", i + 1));
            let properties = obj
                .and_then(|o| o.get("properties"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
            let soundtrack = obj
                .and_then(|o| o.get("soundtrack"))
                .and_then(Value::as_bool)
                != Some(false);
            music.push(MusicTrack {
                name,
                url,
                properties,
                soundtrack,
            });
        }
    }

    // Normalize `shell.whooshes` (`shell_transition1..10` camera flight sounds),
    // accepting either path strings or `{ file | url }` objects.
    let mut whooshes = Vec::new();
    if let Some(w_arr) = shell
        .and_then(|s| s.get("whooshes"))
        .and_then(Value::as_array)
    {
        for item in w_arr {
            let raw_path = if let Some(s) = item.as_str() {
                Some(s)
            } else if let Some(o) = item.as_object() {
                o.get("file").or_else(|| o.get("url")).and_then(Value::as_str)
            } else {
                None
            };
            if let Some(url) = resolve_url(raw_path, SHELL_ROOT) {
                whooshes.push(url);
            }
        }
    }

    let load = read_load(shell.and_then(|s| s.get("load")), &textures);
    let (fonts, pages) = read_fonts(common, raster);

    ShellData {
        missing: shell.is_none() || shell == Some(&Value::Null),
        textures,
        movies,
        maps,
        sound_dir: None,
        music,
        whooshes,
        sounds,
        load,
        strings,
        fonts,
        pages,
        later_texts: Swbf2Texts::default(),
        later_playable: None,
        later_online: None,
        later_library: None,
        map_pictures: BTreeMap::new(),
        picture_movies: BTreeMap::new(),
        swbf2_pictures: BTreeMap::new(),
    }
}

/// Loads `common/shell/shell.json`, `common/common.json`, and
/// `common/raster-hud/manifest.json` from a native `content_dir` on disk,
/// returning an error naming the exact file if reading or JSON parsing fails.
/// Strict filesystem loader for native callers that require all three extracted
/// manifests (`common/shell/shell.json`, `common/common.json`, and
/// `common/raster-hud/manifest.json`) to exist and parse cleanly under `content_dir`.
/// Returns an `Err` naming the exact file path and I/O or JSON error on failure.
/// The 2005 game's string for `key` in the prepared `strings` of its common
/// data, which keys each string by the hash of its name.
fn swbf2_string<'a>(strings: Option<&'a serde_json::Map<String, Value>>, key: &str) -> Option<&'a str> {
    strings?.get(&bfe_content::zero_hash::fnv1a_hex(key))?.as_str().map(str::trim).filter(|text| !text.is_empty())
}

/// The key the 2005 game names a mode by: `modename.name.<code>`, but for the
/// two modes whose code is short for a longer name.
fn swbf2_mode_key(code: &str) -> String {
    let name = match code {
        "eli" => "elimination",
        "ass" => "assault",
        other => other,
    };
    format!("modename.name.{name}")
}

/// The 2005 game data of `content_dir`: `swbf2/.content`, or `content_dir`
/// itself when that is the 2005 game data.
pub fn swbf2_dir(content_dir: &Path) -> std::path::PathBuf {
    if bfe_content::layout::is_swbf2_marked_dir(content_dir) {
        content_dir.to_path_buf()
    } else {
        bfe_content::layout::family_dir(content_dir, GameFamily::Swbf2)
    }
}

/// Each prepared 2005 map's first loading picture (`load2.json` `maps.<map>.pictures`),
/// as a path under the 2005 game data; empty without that file.
pub fn swbf2_pictures(content_dir: &Path) -> BTreeMap<String, String> {
    let Some(load) = std::fs::read(swbf2_dir(content_dir).join("common/shell/load2.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return BTreeMap::new();
    };
    load.get("maps")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(map, entry)| {
            let picture = entry.get("pictures")?.as_array()?.first()?.as_str()?;
            (!picture.contains("..")).then(|| (map.clone(), format!("common/shell/{picture}")))
        })
        .collect()
}

/// The 2005 game's maps prepared in `content_dir` (its game data in
/// `swbf2/.content`, or `content_dir` itself when that is the 2005 game data):
/// one entry per map folder holding a prepared mission
/// (`maps/<map>/scripts/<era>-<mode>.json`), its title, eras and modes in the
/// game's own words (`mapname.name.<map>`, `common.era.<era>`,
/// `modename.name.<mode>`), the map's id or the code where the game names
/// none. Sorted by title. Empty when the 2005 game is not prepared, or not
/// completely (no loading screen data, `common/shell/load2.json`).
pub fn swbf2_maps(content_dir: &Path) -> Vec<ShellMap> {
    swbf2_maps_from(content_dir, content_dir)
}

/// Like [`swbf2_maps`], reading map folders from `maps_root` (the prepared library) and
/// shared strings/loading catalogs from `shared_root` (a replacement overlay, when enabled).
pub fn swbf2_maps_from(maps_root: &Path, shared_root: &Path) -> Vec<ShellMap> {
    let shared = swbf2_dir(shared_root);
    // A battle of the 2005 game opens on its loading screen: without its data
    // the game is not completely prepared and none of its maps is offered.
    if !shared.join("common/shell/load2.json").is_file() {
        return Vec::new();
    }
    let maps_base = swbf2_dir(maps_root);
    let mut map_dirs: BTreeMap<String, Vec<std::path::PathBuf>> = BTreeMap::new();
    for root in std::iter::once(&maps_base).chain((shared != maps_base).then_some(&shared)) {
        let Ok(folders) = std::fs::read_dir(root.join("maps")) else { continue };
        for folder in folders.flatten() {
            let Some(id) = folder.file_name().to_str().map(str::to_ascii_lowercase) else { continue };
            if folder.path().join("map.json").is_file() {
                map_dirs.entry(id).or_default().push(folder.path());
            }
        }
    }
    if map_dirs.is_empty() {
        return Vec::new();
    }
    let common: Option<Value> = std::fs::read(shared.join("common/common.json")).ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let strings = common.as_ref().and_then(|c| c.get("strings")).and_then(Value::as_object);
    let mut maps = Vec::new();
    for (id, dirs) in map_dirs {
        let mut script_dirs: Vec<std::path::PathBuf> = dirs.iter().map(|d| d.join("scripts")).collect();
        if shared != maps_base {
            let extra = shared.join("maps").join(&id).join("scripts");
            if extra.is_dir() && !script_dirs.contains(&extra) {
                script_dirs.push(extra);
            }
        }
        let mut eras: BTreeMap<String, MapEraInfo> = BTreeMap::new();
        for scripts_dir in script_dirs {
            let Ok(scripts) = std::fs::read_dir(scripts_dir) else { continue };
            for script in scripts.flatten() {
                let name = script.file_name();
                let Some((era, mode)) = name.to_str().and_then(|n| n.strip_suffix(".json")).and_then(|n| n.split_once('-')) else { continue };
                if era.is_empty() || !bfe_family::swbf2::valid_era(era) || mode.is_empty() {
                    continue;
                }
                let info = eras.entry(era.to_string()).or_insert_with(|| MapEraInfo {
                    extracted: Some(true),
                    teams: if era == "gcw" { vec!["all".into(), "imp".into()] } else { vec!["rep".into(), "cis".into()] },
                    label: Some(swbf2_string(strings, &format!("common.era.{era}")).unwrap_or(era).to_ascii_uppercase()),
                    ..MapEraInfo::default()
                });
                if info.modes.iter().any(|m| m.code == mode) {
                    continue;
                }
                let label = swbf2_string(strings, &swbf2_mode_key(mode))
                    .unwrap_or(mode)
                    .to_ascii_uppercase();
                info.modes.push(MapMode { code: mode.to_string(), label });
            }
        }
        if eras.is_empty() {
            continue;
        }
        for info in eras.values_mut() {
            info.modes.sort_by(|a, b| a.label.cmp(&b.label).then(a.code.cmp(&b.code)));
        }
        let title = swbf2_string(strings, &format!("mapname.name.{id}"));
        maps.push(ShellMap {
            family: GameFamily::Swbf2,
            name: title.unwrap_or(&id).to_ascii_uppercase(),
            title_resolved: title.is_some(),
            id,
            name_key: None,
            extracted: Some(true),
            eras,
            fly: None,
            load: None,
            mod_id: None,
            mod_name: None,
            mod_authors: Vec::new(),
        });
    }
    maps.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    maps
}

// A description string: its title line and the rest.
fn split_description(text: &str) -> (String, String) {
    let text = text.replace("\r\n", "\n");
    match text.split_once('\n') {
        Some((title, line)) => (title.trim().to_string(), line.trim().to_string()),
        None => (String::new(), text.trim().to_string()),
    }
}

/// The 2005 game's descriptions of the prepared 2005 maps in `maps` and of
/// their modes (`mapname.description.<map>`, `modename.description.<mode>`,
/// the latter by the key its name uses).
pub fn swbf2_texts(content_dir: &Path, maps: &[ShellMap]) -> Swbf2Texts {
    let common: Option<Value> = std::fs::read(swbf2_dir(content_dir).join("common/common.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let strings = common.as_ref().and_then(|c| c.get("strings")).and_then(Value::as_object);
    let files = bfe_content::files::DirFiles::from_resolved_root(swbf2_dir(content_dir), GameFamily::Swbf2);
    let mut texts = Swbf2Texts {
        custom_map_color: bfe_content::mod_rules::battle::Presentation::read(&files).custom_map_color,
        ..Default::default()
    };
    for map in maps.iter().filter(|m| m.family == GameFamily::Swbf2) {
        if let Some(text) = swbf2_string(strings, &format!("mapname.description.{}", map.id)) {
            texts.maps.insert(map.id.clone(), split_description(text));
        }
        for era in map.eras.values() {
            for mode in &era.modes {
                let key = swbf2_mode_key(&mode.code).replacen("modename.name.", "modename.description.", 1);
                if let Some(text) = swbf2_string(strings, &key) {
                    texts.modes.insert(mode.code.clone(), split_description(text));
                }
            }
        }
    }
    texts
}

/// Each prepared map's picture, from the player's prepared loading screens:
/// a 2004 map's last loading picture (its level, `shell.json`), a 2005 map's
/// first (`common/shell/load2.json`, written with a complete 2005
/// preparation). Files under `content_dir`, by `<family>/<map>`; a map whose
/// picture is not on disk has none.
pub fn map_pictures(content_dir: &Path, maps: &[ShellMap], swbf2: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    map_pictures_from(content_dir, content_dir, maps, swbf2)
}

/// Like [`map_pictures`], reading 2004 pictures under `swbf1_dir` and 2005 pictures
/// under `swbf2_root` (each may be an overlaid shell content root).
pub fn map_pictures_from(
    swbf1_dir: &Path,
    swbf2_root: &Path,
    maps: &[ShellMap],
    swbf2: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut keep = |family: GameFamily, id: &str, path: std::path::PathBuf| {
        if path.is_file() {
            out.insert(format!("{}/{id}", family.as_str()), path.to_string_lossy().into_owned());
        }
    };
    let library = bfe_content_native::textures::Library::new(swbf1_dir, false, 4096, 0).ok();
    for map in maps.iter().filter(|m| m.family == GameFamily::Swbf1) {
        if let Some(stage) = map.load.as_ref().and_then(|load| load.stages.last()) {
            if let Some(path) = library.as_ref().and_then(|lib| lib.path(&stage.url).ok()) {
                keep(GameFamily::Swbf1, &map.id, path);
            }
        }
    }
    let game = swbf2_dir(swbf2_root);
    for map in maps.iter().filter(|m| m.family == GameFamily::Swbf2) {
        if let Some(rel) = swbf2.get(&map.id) {
            keep(GameFamily::Swbf2, &map.id, game.join(rel));
        }
    }
    out
}

/// Look up plans alongside the other prepared pictures, including on the mod refresh worker.
fn prefer_plans(data: &mut ShellData, dir: &Path) {
    let Ok(library) = bfe_content_native::textures::Library::new(dir, false, 4096, 0) else { return };
    for map in data.maps.iter().filter(|m| m.family == GameFamily::Swbf1 && m.mod_id.is_none()) {
        let Some(url) = data.textures.get(&map.preview_still()) else { continue };
        if let Some(path) = library.path(&url).ok().filter(|path| path.is_file()) {
            data.map_pictures.insert(map.prefixed_id(), path.to_string_lossy().into_owned());
        }
    }
}

/// The game shows a flyover in its map list. Keep the file as a fallback until a frame decodes.
/// Mod maps bring their own pictures. Movie names in the game's archives belong to the game.
pub fn prefer_clear_pictures(data: &mut ShellData, movies: &crate::movies::MovieLibrary) {
    for map in data.maps.iter().filter(|m| m.family == GameFamily::Swbf1 && m.mod_id.is_none()) {
        let Some(clip) = &map.fly else { continue };
        if let Some(source) = movies.resolve(&clip.url) {
            let fallback = data.map_pictures.insert(map.prefixed_id(), clip.url.clone());
            data.picture_movies.insert(clip.url.clone(), (source, fallback));
        }
    }
}

/// Merges `incoming` 2004 map eras into `existing` so later mods in load order
/// add new eras and win on an era-code clash.
fn merge_swbf1_eras(
    existing: &mut BTreeMap<String, MapEraInfo>,
    incoming: BTreeMap<String, MapEraInfo>,
) {
    for (era_code, era_info) in incoming {
        existing.insert(era_code, era_info);
    }
}

/// Merges `incoming` 2005 map eras and modes into `existing` by `(era, mode)`.
/// New eras and modes join the existing map; on a `(era, mode)` clash, the later
/// mod in load order wins (matching `battle_content_root`).
fn merge_swbf2_eras(
    existing: &mut BTreeMap<String, MapEraInfo>,
    incoming: BTreeMap<String, MapEraInfo>,
) {
    for (era_code, inc_era) in incoming {
        match existing.get_mut(&era_code) {
            None => {
                existing.insert(era_code, inc_era);
            }
            Some(cur_era) => {
                if let Some(label) = inc_era.label {
                    if !label.eq_ignore_ascii_case(&era_code) {
                        cur_era.label = Some(label);
                    }
                }
                for mode in inc_era.modes {
                    if let Some(cur_mode) = cur_era.modes.iter_mut().find(|m| m.code == mode.code) {
                        *cur_mode = mode;
                    } else {
                        cur_era.modes.push(mode);
                    }
                }
                cur_era
                    .modes
                    .sort_by(|a, b| a.label.cmp(&b.label).then(a.code.cmp(&b.code)));
            }
        }
    }
}

/// Builds the 2005 [`ShellMap`] entries contributed by one prepared mod record,
/// combining its prepared map folders (`swbf2_maps`) with any playable missions
/// declared in `record.missions` (so add-ons that add eras or modes to stock maps
/// work even without duplicating the stock map's `map.json` or `load2.json`).
fn swbf2_mod_maps_for_record(
    record: &bfe_content::mods::ModRecord,
    root: &Path,
    playable: Option<&std::collections::BTreeSet<String>>,
    labels: &bfe_render::hud_model2::catalog::Catalog,
) -> Vec<ShellMap> {
    let own: std::collections::BTreeSet<&str> = record.missions.iter().map(|m| m.map.as_str()).collect();
    let shared = swbf2_dir(root);
    let common: Option<Value> = std::fs::read(shared.join("common/common.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let strings = common
        .as_ref()
        .and_then(|c| c.get("strings"))
        .and_then(Value::as_object);

    let mut by_id: BTreeMap<String, ShellMap> = BTreeMap::new();
    for map in swbf2_maps(root)
        .into_iter()
        .filter(|m| own.contains(m.id.as_str()))
    {
        by_id.insert(map.id.clone(), map);
    }

    for mission in &record.missions {
        if mission.map.is_empty()
            || mission.era.is_empty()
            || !bfe_family::swbf2::valid_era(&mission.era)
            || mission.mode.is_empty()
        {
            continue;
        }
        let allowed = match playable {
            Some(set) => set.contains(&mission.id),
            None => shared
                .join("maps")
                .join(&mission.map)
                .join("scripts")
                .join(format!("{}-{}.json", mission.era, mission.mode))
                .is_file(),
        };
        if !allowed {
            continue;
        }
        let entry = by_id.entry(mission.map.clone()).or_insert_with(|| {
            let title = if !mission.map_name.trim().is_empty() {
                Some(mission.map_name.clone())
            } else {
                swbf2_string(strings, &format!("mapname.name.{}", mission.map))
                    .map(|s| s.to_ascii_uppercase())
            };
            ShellMap {
                family: GameFamily::Swbf2,
                name: title.clone().unwrap_or_else(|| mission.map.to_ascii_uppercase()),
                title_resolved: title.is_some(),
                id: mission.map.clone(),
                name_key: None,
                extracted: Some(true),
                eras: BTreeMap::new(),
                fly: None,
                load: None,
                mod_id: None,
                mod_name: None,
                mod_authors: Vec::new(),
            }
        });
        let era_label = if !mission.era_name.trim().is_empty() {
            mission.era_name.to_ascii_uppercase()
        } else {
            swbf2_string(strings, &format!("common.era.{}", mission.era))
                .unwrap_or(&mission.era)
                .to_ascii_uppercase()
        };
        let era_info = entry.eras.entry(mission.era.clone()).or_insert_with(|| MapEraInfo {
            extracted: Some(true),
            teams: if mission.era == "gcw" {
                vec!["all".into(), "imp".into()]
            } else {
                vec!["rep".into(), "cis".into()]
            },
            label: Some(era_label.clone()),
            ..MapEraInfo::default()
        });
        if !era_info.modes.iter().any(|m| m.code == mission.mode) {
            let mode_label = if !mission.mode_name.trim().is_empty() {
                mission.mode_name.to_ascii_uppercase()
            } else {
                swbf2_string(strings, &swbf2_mode_key(&mission.mode))
                    .unwrap_or(&mission.mode)
                    .to_ascii_uppercase()
            };
            era_info.modes.push(MapMode {
                code: mission.mode.clone(),
                label: mode_label,
            });
        }
    }

    let mut out = Vec::with_capacity(by_id.len());
    for mut map in by_id.into_values() {
        if let Some(mission) = record
            .missions
            .iter()
            .find(|m| m.map == map.id && !m.map_name.trim().is_empty())
        {
            map.name = mission.map_name_key.as_deref()
                .and_then(|key| labels.localized(key))
                .unwrap_or(&mission.map_name).to_owned();
            map.title_resolved = true;
        }
        for (era_code, era_info) in &mut map.eras {
            if let Some(m) = record
                .missions
                .iter()
                .find(|m| m.map == map.id && &m.era == era_code && !m.era_name.trim().is_empty())
            {
                // An add-on can rename a standard era or mode for just this map.
                // Keep the shared translation only when the receipt fell back to a code.
                if !m.era_name.eq_ignore_ascii_case(era_code) {
                    era_info.label = Some(m.era_name.to_ascii_uppercase());
                }
            }
            for mode in &mut era_info.modes {
                if let Some(m) = record.missions.iter().find(|m| {
                    m.map == map.id
                        && &m.era == era_code
                        && m.mode == mode.code
                        && !m.mode_name.trim().is_empty()
                }) {
                    if !m.mode_name.eq_ignore_ascii_case(&mode.code) {
                        mode.label = m.mode_name.to_ascii_uppercase();
                    }
                }
            }
            era_info
                .modes
                .sort_by(|a, b| a.label.cmp(&b.label).then(a.code.cmp(&b.code)));
        }
        map.mod_id = Some(record.id.clone());
        map.mod_name = Some(record.name.clone());
        map.mod_authors = record.authors.clone();
        out.push(map);
    }
    out
}

/// Adds the maps, eras, and modes of the enabled, prepared mods under `mods_dir`
/// for `profile` (docs/mods-internals.md) to `data`: each read from its mod's own
/// content root in load order, named and credited from the mod's record, with the
/// missions the mod offers playable. Eras and modes targeting a map of the library
/// are merged by `(game, map, era, mode)` so add-on packs extending stock maps appear
/// in Instant Action. A new map two mods offer is the last one's in load order, eras
/// and modes too: the battle plays that mod's files of it whole (matching
/// `battle_content_root`), so the earlier mod's missions of it are not listed.
/// Nothing changes with no mod installed or "Classic only" on.
pub fn add_mod_maps(data: &mut ShellData, mods_dir: &Path, profile: Option<&str>) {
    data.later_texts.missing_features.clear();
    for (record, root) in bfe_content::mods::enabled_prepared_dirs(mods_dir, GameFamily::Swbf1, profile) {
        let own: std::collections::BTreeSet<&str> = record.missions.iter().map(|m| m.map.as_str()).collect();
        let Ok(bytes) = bfe_content::files::read_file(&root.join("common/shell/shell.json"), 64 * 1024 * 1024) else {
            continue;
        };
        let Ok(shell) = serde_json::from_slice::<Value>(&bytes) else { continue };
        let maps = read_maps(shell.get("maps"), &data.strings);
        for mut map in maps.into_iter().filter(|m| m.family == GameFamily::Swbf1 && own.contains(m.id.as_str())) {
            map.mod_id = Some(record.id.clone());
            map.mod_name = Some(record.name.clone());
            map.mod_authors = record.authors.clone();
            if let Some(existing) = data
                .maps
                .iter_mut()
                .find(|m| m.family == map.family && m.id == map.id)
            {
                if existing.mod_id.is_none() {
                    merge_swbf1_eras(&mut existing.eras, map.eras);
                } else {
                    data.map_pictures.remove(&map.prefixed_id());
                    data.map_pictures.extend(map_pictures(&root, std::slice::from_ref(&map), &BTreeMap::new()));
                    existing.eras = map.eras;
                    existing.name = map.name;
                    existing.title_resolved = map.title_resolved;
                    existing.name_key = map.name_key;
                    existing.fly = map.fly;
                    existing.load = map.load;
                    existing.mod_id = map.mod_id;
                    existing.mod_name = map.mod_name;
                    existing.mod_authors = map.mod_authors;
                }
            } else {
                data.map_pictures.extend(map_pictures(&root, std::slice::from_ref(&map), &BTreeMap::new()));
                data.maps.push(map);
            }
        }
    }
    // The missions each mod's new maps made playable, so a later mod offering the same map
    // takes them out with the earlier mod's eras.
    let mut playable_of_new_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (record, root) in bfe_content::mods::enabled_prepared_dirs(mods_dir, GameFamily::Swbf2, profile) {
        let dir = swbf2_dir(&root);
        let library = data.later_library.as_deref().unwrap_or(&dir);
        let lists = bfe_content_native::missions::lists(&dir, library).unwrap_or_default();
        let playable = lists.instant.iter().chain(&lists.hosted).cloned().collect();
        let locale = bfe_render::hud_model2::catalog::message_locale().unwrap_or_default();
        let labels = bfe_render::hud_model2::catalog::Catalog::open_languages(&dir, &locale).unwrap_or_default();
        let incoming = swbf2_mod_maps_for_record(&record, &root, Some(&playable), &labels);
        let mut mod_owned_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut touched_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for map in incoming {
            touched_ids.insert(map.id.clone());
            if let Some(existing) = data
                .maps
                .iter_mut()
                .find(|m| m.family == map.family && m.id == map.id)
            {
                if existing.mod_id.is_none() {
                    merge_swbf2_eras(&mut existing.eras, map.eras);
                } else {
                    if let Some(earlier) = playable_of_new_map.remove(&map.id) {
                        for listed in [&mut data.later_playable, &mut data.later_online].into_iter().flatten() {
                            for mission in &earlier {
                                listed.remove(mission);
                            }
                        }
                    }
                    existing.eras = map.eras;
                    mod_owned_ids.insert(map.id.clone());
                    existing.name = map.name;
                    existing.title_resolved = map.title_resolved;
                    existing.mod_id = map.mod_id;
                    existing.mod_name = map.mod_name;
                    existing.mod_authors = map.mod_authors;
                }
            } else {
                mod_owned_ids.insert(map.id.clone());
                data.maps.push(map);
            }
        }
        if !touched_ids.is_empty() {
            let touched_maps: Vec<ShellMap> = data
                .maps
                .iter()
                .filter(|m| m.family == GameFamily::Swbf2 && touched_ids.contains(&m.id))
                .cloned()
                .collect();
            let texts = swbf2_texts(&root, &touched_maps);
            for (k, v) in texts.maps {
                if mod_owned_ids.contains(&k) {
                    data.later_texts.maps.insert(k, v);
                } else {
                    data.later_texts.maps.entry(k).or_insert(v);
                }
            }
            for (k, v) in texts.modes {
                data.later_texts.mod_modes.insert(k.clone());
                data.later_texts.modes.insert(k, v);
            }
            let pics = swbf2_pictures(&root);
            let resolved = map_pictures_from(&root, &root, &touched_maps, &pics);
            for id in &mod_owned_ids {
                data.later_texts.map_colors.remove(id);
                if !pics.contains_key(id) {
                    data.swbf2_pictures.remove(id);
                }
                let pic_key = format!("swbf2/{id}");
                if !resolved.contains_key(&pic_key) {
                    data.map_pictures.remove(&pic_key);
                }
            }
            for (k, v) in pics {
                if mod_owned_ids.contains(&k) {
                    data.swbf2_pictures.insert(k, v);
                } else {
                    data.swbf2_pictures.entry(k).or_insert(v);
                }
            }
            for (k, v) in resolved {
                if k.strip_prefix("swbf2/")
                    .is_some_and(|id| mod_owned_ids.contains(id))
                {
                    data.map_pictures.insert(k, v);
                } else {
                    data.map_pictures.entry(k).or_insert(v);
                }
            }
        }
        let name = std::sync::Arc::<str>::from(record.name.as_str());
        let instant = data.later_playable.get_or_insert_with(Default::default);
        let hosted = data.later_online.get_or_insert_with(Default::default);
        for mission in &record.missions {
            instant.remove(&mission.id);
            hosted.remove(&mission.id);
            if mission.missing.is_empty() {
                data.later_texts.missing_features.remove(&mission.id);
            } else {
                data.later_texts.missing_features.insert(mission.id.clone(), (name.clone(), mission.missing.join(", ")));
            }
            data.later_texts.mission_help.remove(&mission.id);
            if let Some(raw) = mission.mode_description.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                let text = labels.localized(raw).or_else(|| (!raw.starts_with("modename.")).then_some(raw));
                if let Some(text) = text {
                    data.later_texts.mission_help.insert(mission.id.clone(), split_description(text).1);
                }
            }
            if lists.instant.contains(&mission.id) {
                instant.insert(mission.id.clone());
            }
            if lists.hosted.contains(&mission.id) {
                hosted.insert(mission.id.clone());
            }
            if mod_owned_ids.contains(&mission.map) {
                if let Some(colors) = mission.map_color {
                    let names = data.later_texts.map_colors.entry(mission.map.clone()).or_default();
                    names.instant = names.instant.or(colors.instant);
                    names.hosted = names.hosted.or(colors.hosted);
                }
                playable_of_new_map.entry(mission.map.clone()).or_default().push(mission.id.clone());
            }
        }
    }
}

fn set_missions(data: &mut ShellData, root: &Path, library: &Path) {
    let root = swbf2_dir(root);
    let library = swbf2_dir(library);
    let lists = bfe_content_native::missions::lists(&root, &library).or_else(|| {
        if root != library {
            if let Some(lists) = bfe_content_native::missions::lists(&library, &library) {
                return Some(lists);
            }
        }
        let maps = data.maps.iter().filter(|map| map.family == GameFamily::Swbf2);
        let mut ids = maps.flat_map(|map| map.eras.iter().flat_map(move |(era, info)| {
            info.modes.iter().map(move |mode| format!("swbf2/{}:{era}:{}", map.id, mode.code))
        })).peekable();
        ids.peek()?;
        Some(bfe_content_native::missions::legacy_lists(&root, &library, ids))
    });
    if let Some(lists) = lists {
        data.later_library = Some(library);
        data.later_playable = Some(lists.instant.into_iter().collect());
        data.later_online = Some(lists.hosted.into_iter().collect());
    }
}

/// Prepared Battlefront II missions available in Instant Action.
pub fn swbf2_playable(content_dir: &Path) -> Option<std::collections::BTreeSet<String>> {
    Some(bfe_content_native::missions::playable(&swbf2_dir(content_dir))?.into_iter().collect())
}

pub fn try_load_shell_data_from_dir(content_dir: &Path) -> Result<ShellData, String> {
    let read_json = |rel: &str| -> Result<Value, String> {
        let file_path = content_dir.join(rel);
        let bytes = std::fs::read(&file_path)
            .map_err(|e| format!("{}: {e}", file_path.display()))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| format!("{}: {e}", file_path.display()))
    };
    let shell = read_json("common/shell/shell.json")?;
    let common = read_json("common/common.json")?;
    let raster = read_json("common/raster-hud/manifest.json")?;
    let mut data = read_shell_data(Some(&shell), Some(&common), Some(&raster));
    data.maps.extend(swbf2_maps(content_dir));
    data.later_texts = swbf2_texts(content_dir, &data.maps);
    set_missions(&mut data, content_dir, content_dir);
    data.swbf2_pictures = swbf2_pictures(content_dir);
    data.map_pictures = map_pictures(content_dir, &data.maps, &data.swbf2_pictures);
    Ok(data)
}

/// Loads `common/shell/shell.json`, `common/common.json`, and
/// `common/raster-hud/manifest.json` from a native `content_dir` on disk.
/// Mirrors `loadShellData`.
/// Permissive filesystem loader that treats missing or unparseable manifests as
/// `None` (setting `ShellData::missing = true` when `shell.json` is absent) so
/// the shell can still boot with fallback defaults before extraction completes.
/// Mirrors `loadShellData`.
pub fn load_shell_data_from_dir(content_dir: &Path) -> ShellData {
    load_shell_data_from_roots(content_dir, content_dir, content_dir)
}

/// Loads shell data when either game uses an overlaid shell root: 2004 manifests and
/// pictures come from `swbf1_dir`, 2005 shared strings/loading/missions come from
/// `swbf2_root`, and 2005 prepared map folders come from `base_content_dir`.
pub fn load_shell_data_from_roots(
    base_content_dir: &Path,
    swbf1_dir: &Path,
    swbf2_root: &Path,
) -> ShellData {
    let read_json = |rel: &str| -> Option<Value> {
        let bytes = std::fs::read(swbf1_dir.join(rel)).ok()?;
        serde_json::from_slice(&bytes).ok()
    };
    let shell = read_json("common/shell/shell.json");
    let common = read_json("common/common.json");
    let raster = read_json("common/raster-hud/manifest.json");
    let mut data = read_shell_data(shell.as_ref(), common.as_ref(), raster.as_ref());
    data.maps.extend(swbf2_maps_from(base_content_dir, swbf2_root));
    data.later_texts = swbf2_texts(swbf2_root, &data.maps);
    set_missions(&mut data, swbf2_root, base_content_dir);
    if data.missing && swbf2_dir(base_content_dir).join("audio/index.json").is_file() {
        // The battles' sound there has the menu's own sounds; the rest is `tools/zero_music2.py`'s.
        let dir = swbf2_dir(base_content_dir);
        let record: Option<Value> =
            std::fs::read(dir.join("music/music.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let found = read_shell_data(record.as_ref(), None, None);
        data.music = found.music;
        data.whooshes = found.whooshes;
        data.sound_dir = Some(dir);
    }
    data.swbf2_pictures = swbf2_pictures(swbf2_root);
    data.map_pictures = map_pictures_from(swbf1_dir, swbf2_root, &data.maps, &data.swbf2_pictures);
    prefer_plans(&mut data, swbf1_dir);
    data
}

#[cfg(test)]
#[path = "../../bfe-content-admission/tests/common/mission.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_library_of_the_2005_game_alone_takes_the_menus_sound_from_it() {
        let root = std::env::temp_dir().join(format!("bfe-shell-sound2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("swbf2/.content");
        let write = |path: std::path::PathBuf, body: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(game.join("music/music.json"), br#"{"music": [{"name": "a", "file": "/music/a.opus", "properties": ["shell_soundtrack"]}], "whooshes": ["/music/b.flac"]}"#);
        write(game.join("audio/index.json"), br#"{"maps": {"qq1": "qq1cw"}}"#);
        let sound = json!({"objects": [{"type": "SoundProperties", "Name": crate::audio::key_of("shell_menu_accept"),
            "SampleList": [["0x00000001", 1.0]]}], "samples": {"0x00000001": [0, 2, 22050]}});
        write(game.join("audio/qq1cw/sound.json"), sound.to_string().as_bytes());
        write(game.join("audio/qq1cw/bank.bin"), &[0, 64, 0, 64]);
        let data = load_shell_data_from_dir(&root);
        assert_eq!(data.music.iter().map(|t| t.url.as_str()).collect::<Vec<_>>(), ["/music/a.opus"]);
        assert_eq!(data.whooshes, ["/music/b.flac"]);
        // As the client makes it: with the 2004 game's folder.
        let mut mixer = crate::audio::ShellAudioMixer::new(&data, Some(&root));
        assert!(mixer.play("shell_menu_accept").is_some());
        // With the 2004 menu there, its own sound stays.
        write(root.join("common/shell/shell.json"), b"{}");
        let data = load_shell_data_from_dir(&root);
        assert!(data.sound_dir.is_none() && data.music.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_enabled_2004_mods_maps_join_the_list_from_its_menu_catalog() {
        let root = std::env::temp_dir().join(format!("bfe-shell-mods1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let catalog = json!({"maps": [{"id": "qq1", "name": "QUARRY: CITY", "extracted": true,
            "eras": {"cw": {"teams": ["rep", "cis"], "attacker": 1, "mission": "qq1c", "extracted": true}}},
            {"id": "nab2", "name": "THEED", "extracted": false, "eras": {}}]});
        let shell = mods.join("quarry/prepared/16/common/shell/shell.json");
        std::fs::create_dir_all(shell.parent().unwrap()).unwrap();
        std::fs::write(&shell, catalog.to_string()).unwrap();
        let record = json!({"id": "quarry", "name": "Quarry City", "authors": ["Invented Author"], "game": "swbf1",
            "preparedGeneration": 16, "missions": [{"id": "swbf1/qq1:cw:conquest", "map": "qq1", "mapName": "QUARRY: CITY",
            "era": "cw", "mode": "conquest", "script": "qq1c"}]});
        std::fs::write(mods.join("quarry/bfe-mod.json"), record.to_string()).unwrap();
        std::fs::write(mods.join("state.json"), r#"{"enabled":["quarry"]}"#).unwrap();
        let mut data = ShellData::default();
        add_mod_maps(&mut data, &mods, None);
        assert_eq!(data.maps.len(), 1, "only the mod's own maps");
        let map = &data.maps[0];
        assert_eq!((map.family, map.id.as_str(), map.name.as_str()), (GameFamily::Swbf1, "qq1", "QUARRY: CITY"));
        assert_eq!((map.mod_id.as_deref(), map.mod_name.as_deref()), (Some("quarry"), Some("Quarry City")));
        assert!(data.later_playable.is_none(), "2004 maps need no 2005 mission list");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_enabled_mods_maps_join_the_list_under_its_name() {
        let root = std::env::temp_dir().join(format!("bfe-shell-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let game = mods.join("glade/prepared/14/swbf2/.content");
        let write = |rel: &str, body: &str| {
            let path = game.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write("common/shell/load2.json", "{}");
        write("maps/qq1/map.json", "{}");
        fixture::write(&game, "qq1", "cw", "con", "qq1c_con");
        write("missions.json", r#"{"version":2,"missions":[{"id":"swbf2/qq1:cw:con","map":"qq1","era":"cw","mode":"con","script":"qq1c_con","prepared":true,"online":true}]}"#);
        let record = json!({"id": "glade", "name": "Glade Pack", "authors": ["Invented Author"], "game": "swbf2",
            "preparedGeneration": 14, "missions": [{"id": "swbf2/qq1:cw:con", "map": "qq1", "mapName": "Glade Ridge",
            "mapColor": {"instant": {"modLevel": true, "rgb": [255, 0, null]},
                         "hosted": {"modLevel": false, "rgb": [null, 30, 70]}},
            "era": "cw", "mode": "con", "script": "qq1c_con"}]});
        std::fs::write(mods.join("glade/bfe-mod.json"), record.to_string()).unwrap();
        let mut data = ShellData::default();
        add_mod_maps(&mut data, &mods, None);
        assert!(data.maps.is_empty(), "installed but not enabled: nothing listed");
        std::fs::write(mods.join("state.json"), r#"{"enabled":["glade"]}"#).unwrap();
        add_mod_maps(&mut data, &mods, None);
        assert_eq!(data.maps.len(), 1);
        let map = &data.maps[0];
        assert_eq!((map.id.as_str(), map.name.as_str()), ("qq1", "Glade Ridge"));
        assert_eq!((map.mod_id.as_deref(), map.mod_name.as_deref()), (Some("glade"), Some("Glade Pack")));
        assert_eq!(map.mod_authors, vec!["Invented Author".to_string()]);
        assert!(data.later_playable.as_ref().unwrap().contains("swbf2/qq1:cw:con"));
        assert!(data.later_online.as_ref().unwrap().contains("swbf2/qq1:cw:con"));
        use crate::screens::picker::{host_maps_of, maps_of};
        for (choice, instant, hosted) in [("off", [255, 128, 0], [255; 3]), ("on", [255, 0, 0], [255, 30, 70])] {
            write("mod-options.json", &json!({"mods":{"interface":{"choices":{"custom-map-color":choice}}}}).to_string());
            let mut menu = ShellData {
                later_texts: swbf2_texts(&mods.join("glade/prepared/14"), &[]),
                ..Default::default()
            };
            add_mod_maps(&mut menu, &mods, None);
            assert_eq!(maps_of(&menu, GameFamily::Swbf2)[0].label_color, Some(instant));
            assert_eq!(host_maps_of(&menu, GameFamily::Swbf2)[0].label_color, Some(hosted));
        }
        std::fs::write(mods.join("state.json"), r#"{"enabled":["glade"],"classicOnly":true}"#).unwrap();
        let mut classic = ShellData::default();
        add_mod_maps(&mut classic, &mods, None);
        assert!(classic.maps.is_empty() && classic.later_playable.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn two_mods_offering_one_new_map_list_the_later_mods_eras_and_modes_only() {
        let root = std::env::temp_dir().join(format!("bfe-shell-new-map-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        // A 2005 mod offering new map zz1 with `missions` as (era, mode, playable in its own folder).
        let add_2005 = |id: &str, name: &str, missions: &[(&str, &str, bool)]| {
            let game = mods.join(id).join("prepared/14/swbf2/.content");
            let write = |rel: &str, body: &str| {
                let path = game.join(rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, body).unwrap();
            };
            write("common/shell/load2.json", "{}");
            write("maps/zz1/map.json", "{}");
            let mut listed = Vec::new();
            let mut offered = Vec::new();
            for (era, mode, playable) in missions {
                let mission = format!("swbf2/zz1:{era}:{mode}");
                if *playable {
                    fixture::write(&game, "zz1", era, mode, &format!("zz1{era}_{mode}"));
                }
                listed.push(json!({"id": mission, "map": "zz1", "era": era, "mode": mode,
                    "script": format!("zz1{era}_{mode}"), "prepared": playable}));
                offered.push(json!({"id": mission, "map": "zz1", "mapName": name, "era": era, "mode": mode,
                    "script": format!("zz1{era}_{mode}")}));
            }
            write("missions.json", &json!({"version": 2, "missions": listed}).to_string());
            let record = json!({"id": id, "name": name, "authors": ["Invented Author"], "game": "swbf2",
                "preparedGeneration": 14, "missions": offered});
            std::fs::write(mods.join(id).join("bfe-mod.json"), record.to_string()).unwrap();
        };
        add_2005("glade", "Glade Ridge", &[("cw", "con", true), ("cw", "ctf", true), ("gcw", "con", true)]);
        add_2005("grove", "Grove Ridge", &[("gcw", "con", true), ("gcw", "ctf", false)]);
        std::fs::write(mods.join("state.json"), r#"{"enabled":["glade","grove"]}"#).unwrap();
        let mut data = ShellData::default();
        add_mod_maps(&mut data, &mods, None);
        assert_eq!(data.maps.len(), 1);
        let map = &data.maps[0];
        assert_eq!((map.name.as_str(), map.mod_id.as_deref()), ("Grove Ridge", Some("grove")));
        // The battle plays the later mod's files of zz1 whole: the earlier mod's eras and modes
        // are not listed under its name.
        let listed: Vec<(String, Vec<String>)> = map
            .eras
            .iter()
            .map(|(era, info)| (era.clone(), info.modes.iter().map(|m| m.code.clone()).collect()))
            .collect();
        assert_eq!(listed, vec![("gcw".to_string(), vec!["con".to_string()])]);
        let playable = data.later_playable.as_ref().unwrap();
        assert!(playable.contains("swbf2/zz1:gcw:con"));
        assert!(
            !playable.contains("swbf2/zz1:cw:con") && !playable.contains("swbf2/zz1:cw:ctf"),
            "the earlier mod's missions of the map are not playable: {playable:?}"
        );

        // The same in the 2004 list.
        let catalog = |eras: Value| json!({"maps": [{"id": "zz2", "name": "ZZ2", "extracted": true, "eras": eras}]});
        let add_2004 = |id: &str, name: &str, eras: Value, missions: Value| {
            let shell = mods.join(id).join("prepared/16/common/shell/shell.json");
            std::fs::create_dir_all(shell.parent().unwrap()).unwrap();
            std::fs::write(&shell, catalog(eras).to_string()).unwrap();
            let record = json!({"id": id, "name": name, "authors": ["Invented Author"], "game": "swbf1",
                "preparedGeneration": 16, "missions": missions});
            std::fs::write(mods.join(id).join("bfe-mod.json"), record.to_string()).unwrap();
        };
        add_2004(
            "dune",
            "Dune One",
            json!({"cw": {"teams": ["rep", "cis"], "attacker": 1, "mission": "zz2c", "extracted": true},
                "gcw": {"teams": ["all", "imp"], "attacker": 1, "mission": "zz2g", "extracted": true}}),
            json!([{"id": "swbf1/zz2:cw:conquest", "map": "zz2", "mapName": "ZZ2", "era": "cw", "mode": "conquest", "script": "zz2c"},
                {"id": "swbf1/zz2:gcw:conquest", "map": "zz2", "mapName": "ZZ2", "era": "gcw", "mode": "conquest", "script": "zz2g"}]),
        );
        add_2004(
            "dusk",
            "Dusk Two",
            json!({"gcw": {"teams": ["all", "imp"], "attacker": 2, "mission": "zz2g", "extracted": true}}),
            json!([{"id": "swbf1/zz2:gcw:conquest", "map": "zz2", "mapName": "ZZ2", "era": "gcw", "mode": "conquest", "script": "zz2g"}]),
        );
        std::fs::write(mods.join("state.json"), r#"{"enabled":["dune","dusk"]}"#).unwrap();
        let mut data = ShellData::default();
        add_mod_maps(&mut data, &mods, None);
        let map = data.maps.iter().find(|m| m.id == "zz2").unwrap();
        assert_eq!(map.mod_id.as_deref(), Some("dusk"));
        assert_eq!(map.eras.keys().collect::<Vec<_>>(), vec!["gcw"], "only the later mod's eras");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_invented_addon_adds_a_new_era_and_mode_to_stock_cor1() {
        let root = std::env::temp_dir().join(format!("bfe-shell-stock-cor1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");

        // Seed stock cor1 with Clone Wars and Galactic Civil War Conquest.
        let mut stock_eras = BTreeMap::new();
        stock_eras.insert("cw".to_string(), MapEraInfo {
            extracted: Some(true),
            teams: vec!["rep".into(), "cis".into()],
            label: Some("CLONE WARS".into()),
            modes: vec![MapMode { code: "con".into(), label: "CONQUEST".into() }],
            ..MapEraInfo::default()
        });
        stock_eras.insert("gcw".to_string(), MapEraInfo {
            extracted: Some(true),
            teams: vec!["all".into(), "imp".into()],
            label: Some("GALACTIC CIVIL WAR".into()),
            modes: vec![MapMode { code: "con".into(), label: "CONQUEST".into() }],
            ..MapEraInfo::default()
        });
        let mut data = ShellData::default();
        data.maps.push(ShellMap {
            family: GameFamily::Swbf2,
            id: "cor1".into(),
            name: "CORUSCANT: JEDI TEMPLE".into(),
            title_resolved: true,
            name_key: None,
            extracted: Some(true),
            eras: stock_eras,
            fly: None,
            load: None,
            mod_id: None,
            mod_name: None,
            mod_authors: Vec::new(),
        });

        // Invented add-on adds era "k" (Old Republic) and mode "eli" (Hero Assault) on stock cor1,
        // without duplicating stock map.json or load2.json.
        let game = mods.join("ancient-eras/prepared/14/swbf2/.content");
        std::fs::create_dir_all(game.join("maps/cor1/scripts")).unwrap();
        fixture::write(&game, "cor1", "k", "con", "cor1k_con");
        fixture::write(&game, "cor1", "gcw", "eli", "cor1g_eli");
        std::fs::remove_file(game.join("maps/cor1/map.json")).unwrap();
        std::fs::write(
            game.join("missions.json"),
            r#"{"version":2,"missions":[
                {"id":"swbf2/cor1:k:con","map":"cor1","era":"k","mode":"con","script":"cor1k_con","plays":true},
                {"id":"swbf2/cor1:gcw:eli","map":"cor1","era":"gcw","mode":"eli","script":"cor1g_eli","plays":true}
            ]}"#,
        ).unwrap();
        let record = json!({
            "id": "ancient-eras",
            "name": "Ancient Eras Pack",
            "authors": ["Invented Author"],
            "game": "swbf2",
            "preparedGeneration": 14,
            "missions": [
                {"id": "swbf2/cor1:k:con", "map": "cor1", "mapName": "Coruscant", "era": "k", "eraName": "Old Republic", "mode": "con", "modeName": "Conquest", "script": "cor1k_con"},
                {"id": "swbf2/cor1:gcw:eli", "map": "cor1", "mapName": "Coruscant", "era": "gcw", "eraName": "Galactic Civil War", "mode": "eli", "modeName": "Hero Assault", "script": "cor1g_eli"}
            ]
        });
        std::fs::write(mods.join("ancient-eras/bfe-mod.json"), record.to_string()).unwrap();
        std::fs::write(mods.join("state.json"), r#"{"enabled":["ancient-eras"]}"#).unwrap();

        add_mod_maps(&mut data, &mods, None);
        assert_eq!(data.maps.len(), 1, "merged into stock cor1 rather than duplicating");
        let cor1 = &data.maps[0];
        assert_eq!(cor1.name, "CORUSCANT: JEDI TEMPLE");
        assert!(cor1.mod_id.is_none(), "stock map stays stock while gaining mod eras/modes");
        assert!(cor1.eras.contains_key("cw"));
        let k = cor1.eras.get("k").expect("new era k added to stock cor1");
        assert_eq!(k.label.as_deref(), Some("OLD REPUBLIC"));
        assert_eq!(k.modes, vec![MapMode { code: "con".into(), label: "CONQUEST".into() }]);
        let gcw_modes: Vec<&str> = cor1.eras["gcw"].modes.iter().map(|m| m.code.as_str()).collect();
        assert_eq!(gcw_modes, vec!["con", "eli"]);
        let playable = data.later_playable.as_ref().unwrap();
        assert!(playable.contains("swbf2/cor1:k:con"));
        assert!(playable.contains("swbf2/cor1:gcw:eli"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn later_mod_in_load_order_wins_id_clashes_and_profile_is_honoured() {
        let root = std::env::temp_dir().join(format!("bfe-shell-clash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let make_mod = |id: &str, name: &str, author: &str, map_name: &str, pic: &str, mode_name: &str, extra_mode: &str| {
            let game = mods.join(format!("{id}/prepared/14/swbf2/.content"));
            std::fs::create_dir_all(game.join("maps/qq1/scripts")).unwrap();
            std::fs::create_dir_all(game.join("common/shell/load")).unwrap();
            std::fs::write(game.join("maps/qq1/map.json"), "{}").unwrap();
            std::fs::write(game.join("maps/qq1/scripts/cw-con.json"), "{}").unwrap();
            std::fs::write(game.join(format!("maps/qq1/scripts/cw-{extra_mode}.json")), "{}").unwrap();
            std::fs::write(game.join(format!("common/shell/{pic}")), b"img").unwrap();
            // Shared strings are present on prepared add-on roots. A map-specific
            // name still wins, while a bare mode code keeps its translation.
            let strings = json!({
                (bfe_content::zero_hash::fnv1a_hex("modename.name.con")): "Conquest",
                (bfe_content::zero_hash::fnv1a_hex("modename.name.hunt")): "Hunting",
                (bfe_content::zero_hash::fnv1a_hex("common.era.cw")): "Standard Era",
            });
            std::fs::write(game.join("common/common.json"), json!({"strings": strings}).to_string()).unwrap();
            std::fs::write(
                game.join("common/shell/load2.json"),
                json!({"maps": {"qq1": {"pictures": [pic]}}}).to_string(),
            ).unwrap();
            std::fs::write(
                game.join("missions.json"),
                json!({"version": 2, "missions": [
                    {"id": "swbf2/qq1:cw:con", "map": "qq1", "era": "cw", "mode": "con", "script": "qq1c_con", "plays": true},
                    {"id": format!("swbf2/qq1:cw:{extra_mode}"), "map": "qq1", "era": "cw", "mode": extra_mode, "script": format!("qq1c_{extra_mode}"), "plays": true}
                ]}).to_string(),
            ).unwrap();
            let record = json!({
                "id": id,
                "name": name,
                "authors": [author],
                "game": "swbf2",
                "preparedGeneration": 14,
                "missions": [
                    {"id": "swbf2/qq1:cw:con", "map": "qq1", "mapName": map_name, "era": "cw", "eraName": "Clone Wars", "mode": "con", "modeName": mode_name, "script": "qq1c_con",
                     "missing": if id == "pack-first" { vec!["changing the fog (SetFogEnable)"] } else { Vec::new() }},
                    {"id": format!("swbf2/qq1:cw:{extra_mode}"), "map": "qq1", "mapName": map_name, "era": "cw", "eraName": "Clone Wars", "mode": extra_mode, "modeName": extra_mode, "script": format!("qq1c_{extra_mode}")}
                ]
            });
            std::fs::write(mods.join(format!("{id}/bfe-mod.json")), record.to_string()).unwrap();
        };
        make_mod("pack-first", "First Pack", "Author A", "Alpha Valley", "load/a.png", "First Con", "ctf");
        make_mod("pack-second", "Second Pack", "Author B", "Beta Canyon", "load/b.png", "Second Con", "hunt");
        std::fs::write(
            mods.join("state.json"),
            json!({
                "enabled": ["pack-first", "pack-second"],
                "profiles": {
                    "amber": { "enabled": ["pack-second", "pack-first"], "classicOnly": false },
                    "classic": { "enabled": ["pack-first"], "classicOnly": true }
                }
            }).to_string(),
        ).unwrap();

        // Default profile: pack-second is last in load order, so pack-second wins title, credit, picture and modes (its map plays whole).
        let mut data = ShellData::default();
        add_mod_maps(&mut data, &mods, None);
        assert_eq!(data.maps.len(), 1);
        assert!(data.later_texts.missing_features.is_empty());
        let qq1 = &data.maps[0];
        assert_eq!((qq1.name.as_str(), qq1.mod_id.as_deref()), ("Beta Canyon", Some("pack-second")));
        assert_eq!(qq1.mod_authors, vec!["Author B".to_string()]);
        assert_eq!(data.swbf2_pictures.get("qq1").map(String::as_str), Some("common/shell/load/b.png"));
        assert!(data.map_pictures.get("swbf2/qq1").is_some_and(|p| p.ends_with("common/shell/load/b.png")));
        let con = qq1.eras["cw"].modes.iter().find(|m| m.code == "con").unwrap();
        assert_eq!(con.label, "SECOND CON");
        assert_eq!(qq1.eras["cw"].label.as_deref(), Some("CLONE WARS"));
        assert_eq!(qq1.eras["cw"].modes.iter().find(|m| m.code == "hunt").unwrap().label, "HUNTING");
        let codes: Vec<&str> = qq1.eras["cw"].modes.iter().map(|m| m.code.as_str()).collect();
        assert!(codes.contains(&"hunt") && !codes.contains(&"ctf"), "only the later mod's modes: {codes:?}");

        // Profile "amber" reverses load order: pack-first is last and wins.
        let mut amber = ShellData::default();
        add_mod_maps(&mut amber, &mods, Some("amber"));
        let (name, features) = &amber.later_texts.missing_features["swbf2/qq1:cw:con"];
        assert_eq!((&**name, features.as_str()), ("First Pack", "changing the fog (SetFogEnable)"));
        assert_eq!((amber.maps[0].name.as_str(), amber.maps[0].mod_id.as_deref()), ("Alpha Valley", Some("pack-first")));
        assert_eq!(amber.swbf2_pictures.get("qq1").map(String::as_str), Some("common/shell/load/a.png"));
        assert!(amber.map_pictures.get("swbf2/qq1").is_some_and(|p| p.ends_with("common/shell/load/a.png")));
        add_mod_maps(&mut amber, &mods, Some("classic"));
        assert!(amber.later_texts.missing_features.is_empty());

        // Profile "classic" has classicOnly=true: nothing added.
        let mut classic = ShellData::default();
        add_mod_maps(&mut classic, &mods, Some("classic"));
        assert!(classic.maps.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    // A 2005 mission is offered when the preparation says it plays and does not
    // say it cannot be drawn yet; a file older than the `drawn` mark keeps every
    // mission that plays.
    #[test]
    fn a_2005_mission_this_version_cannot_draw_is_not_offered() {
        let root = std::env::temp_dir().join(format!("bfe-shell-drawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join("swbf2/.content/missions.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, json!({ "missions": [
            { "id": "swbf2/dag1:cw:con", "plays": true, "drawn": true },
            { "id": "swbf2/nab2:cw:con", "plays": true, "drawn": false },
            { "id": "swbf2/tat2:gcw:eli", "plays": true },
            { "id": "swbf2/kas2:cw:con", "plays": false, "drawn": true },
            { "id": "swbf2/myg1:cw:con", "plays": true, "drawn": "no" },
        ]}).to_string()).unwrap();
        for (map, era, mode) in [("dag1", "cw", "con"), ("myg1", "cw", "con"), ("tat2", "gcw", "eli")] {
            fixture::write(file.parent().unwrap(), map, era, mode, "legacy");
        }
        let offered: Vec<String> = swbf2_playable(&root).unwrap().into_iter().collect();
        assert_eq!(offered, ["swbf2/dag1:cw:con", "swbf2/myg1:cw:con", "swbf2/tat2:gcw:eli"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    // The loading screens' level pictures are dimmed by the game's grid: a map with a flyover shows a
    // frame of it, one without its plan, and only a map with neither its loading picture.
    #[test]
    fn a_2004_map_shows_its_flyover_then_its_plan_then_its_loading_picture() {
        let root = std::env::temp_dir().join(format!("bfe-shell-clear-pictures-{}", std::process::id()));
        std::fs::create_dir_all(root.join("common/textures")).unwrap();
        std::fs::create_dir_all(root.join("common/shell/load")).unwrap();
        for file in ["textures/map_plan1.png", "textures/map_film1.png", "shell/load/level.png"] {
            std::fs::write(root.join("common").join(file), b"x").unwrap();
        }
        let load = json!({"stages": [{"image": "load/level.png"}]});
        let shell = json!({"maps": [
            {"id": "film1", "fly": "movies/film1fly.bik", "load": load},
            {"id": "film2", "fly": "movies/film2fly.bik"},
            {"id": "plan1", "fly": "movies/gone.bik", "load": load},
            {"id": "load1", "load": load},
            {"id": "none1", "fly": "movies/gone.bik"},
        ]});
        let common = json!({"textures": {"map_plan1": "textures/MAP_PLAN1.PNG", "map_film1": "textures/map_film1.png", "map_none1": "textures/gone.png"}});
        let mut data = read_shell_data(Some(&shell), Some(&common), None);
        data.map_pictures = map_pictures(&root, &data.maps, &BTreeMap::new());
        let mut movies = crate::movies::MovieLibrary::default();
        for name in ["film1fly", "film2fly"] {
            movies.insert(name, bfe_video::Source { path: root.join("films"), offset: 0, length: 1 });
        }
        prefer_plans(&mut data, &root);
        prefer_clear_pictures(&mut data, &movies);
        assert!(data.picture_movies["/common/shell/movies/film1fly.bik"].1.as_deref()
            .is_some_and(|path| Path::new(path).ends_with("common/textures/map_film1.png")));
        let _ = std::fs::remove_dir_all(&root);
        let ends = |id: &str, end: &str| data.map_pictures.get(&format!("swbf1/{id}")).is_some_and(|p| Path::new(p).ends_with(end));
        assert!(ends("film1", "movies/film1fly.bik") && ends("film2", "movies/film2fly.bik"));
        assert!(data.map_pictures["swbf1/plan1"].to_ascii_lowercase().ends_with("map_plan1.png"));
        assert!(ends("load1", "load/level.png"));
        assert_eq!(data.map_pictures.len(), 4, "a map with no picture at all keeps its game's name");
    }

    #[test]
    fn a_mod_does_not_borrow_a_different_maps_flyover() {
        let shell = json!({"maps": [{"id": "far1", "fly": "movies/otherfly.bik"}]});
        let mut data = read_shell_data(Some(&shell), None, None);
        data.maps[0].mod_id = Some("one".into());
        data.map_pictures.insert("swbf1/far1".into(), "own.png".into());
        let mut movies = crate::movies::MovieLibrary::default();
        movies.insert("otherfly", bfe_video::Source { path: "film".into(), offset: 0, length: 1 });
        prefer_clear_pictures(&mut data, &movies);
        assert_eq!(data.map_pictures["swbf1/far1"], "own.png");
    }

    // An installed 2004 mod's map shows the mod's loading picture; the last mod's when two bring the map.
    #[test]
    fn a_2004_mods_map_shows_the_mods_own_picture() {
        let mods = std::env::temp_dir().join(format!("bfe-shell-mod-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&mods);
        for (id, picture) in [("one", Some("one.png")), ("two", Some("two.png")), ("bare", None)] {
            let root = mods.join(format!("{id}/prepared/20"));
            std::fs::create_dir_all(root.join("common/shell/load")).unwrap();
            let load = picture.map(|name| {
                std::fs::write(root.join("common/shell/load").join(name), b"x").unwrap();
                json!({"stages": [{"image": format!("load/{name}")}]})
            });
            std::fs::write(root.join("common/shell/shell.json"), json!({"maps": [{"id": "far1", "eras": {"cw": {}}, "load": load}]}).to_string()).unwrap();
            let record = json!({"id": id, "name": id, "authors": [], "game": "swbf1", "preparedGeneration": 20,
                "missions": [{"id": "swbf1/far1:cw:con", "map": "far1", "mapName": "Far", "era": "cw", "eraName": "", "mode": "con", "modeName": "", "script": "far1c"}]});
            std::fs::write(mods.join(format!("{id}/bfe-mod.json")), record.to_string()).unwrap();
        }
        let shown = |enabled: &[&str]| {
            std::fs::write(mods.join("state.json"), json!({"enabled": enabled}).to_string()).unwrap();
            let mut data = ShellData::default();
            add_mod_maps(&mut data, &mods, None);
            assert_eq!(data.maps.len(), 1);
            data.map_pictures.get("swbf1/far1").and_then(|p| Path::new(p).file_name()?.to_str()).map(str::to_string)
        };
        assert_eq!(shown(&["one"]).as_deref(), Some("one.png"));
        assert_eq!(shown(&["one", "two"]).as_deref(), Some("two.png"));
        assert_eq!(shown(&["one", "bare"]), None);
        std::fs::remove_dir_all(mods.join("two")).unwrap();
        assert_eq!(shown(&["one", "two"]).as_deref(), Some("one.png"));
        std::fs::write(mods.join("state.json"), br#"{"enabled":[]}"#).unwrap();
        let mut disabled = ShellData::default();
        add_mod_maps(&mut disabled, &mods, None);
        assert!(disabled.maps.is_empty() && disabled.map_pictures.is_empty());
        let _ = std::fs::remove_dir_all(&mods);
    }

    // A map's picture is a file of the prepared loading screens: a 2004 map's
    // last loading picture, a 2005 map's first; a picture the folder lacks is none.
    #[test]
    fn each_maps_picture_is_a_prepared_loading_picture() {
        let root = std::env::temp_dir().join(format!("bfe-shell-map-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"x").unwrap();
        };
        write("common/shell/load/far_level_3.png");
        write("swbf2/.content/common/shell/load/qv7b/one.png");
        let load2 = json!({ "maps": {
            "qv7b": { "pictures": ["load/qv7b/one.png", "load/qv7b/two.png"] },
            "ka3x": { "pictures": ["load/ka3x/gone.png"] },
        }});
        std::fs::write(root.join("swbf2/.content/common/shell/load2.json"), load2.to_string()).unwrap();
        let stage = |url: &str| LoadStage { url: url.into(), target: None };
        let map = |family, id: &str, load| ShellMap {
            family, id: id.into(), name: id.to_uppercase(), title_resolved: true, name_key: None,
            extracted: Some(true), eras: BTreeMap::new(), fly: None, load,
            mod_id: None, mod_name: None, mod_authors: Vec::new(),
        };
        let maps = [
            map(GameFamily::Swbf1, "far1", Some(MapLoad { planet: None, planet_key: None,
                stages: vec![stage("/common/shell/load/far_galaxy_0.png"), stage("/common/shell/load/far_level_3.png")] })),
            map(GameFamily::Swbf1, "far2", None),
            map(GameFamily::Swbf2, "qv7b", None),
            map(GameFamily::Swbf2, "ka3x", None),
        ];
        let pictures = map_pictures(&root, &maps, &swbf2_pictures(&root));
        assert_eq!(pictures.keys().collect::<Vec<_>>(), ["swbf1/far1", "swbf2/qv7b"]);
        assert!(pictures["swbf1/far1"].ends_with("far_level_3.png") && pictures["swbf2/qv7b"].ends_with("qv7b/one.png"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // The 2005 maps a player has prepared are read from the game data: one
    // entry per map folder with a prepared mission, its eras and modes from
    // the missions' names, titles and labels in the game's own words (hashed
    // keys) or the codes where it names none. A folder without its map, a
    // mission of an era the game lacks and a stray file are left out. Without
    // the 2005 game data there are none.
    #[test]
    fn the_prepared_2005_maps_are_read_from_the_game_data() {
        let root = std::env::temp_dir().join(format!("bfe-shell-swbf2-maps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        assert!(swbf2_maps(&root).is_empty());
        let game = root.join("swbf2/.content");
        let write = |rel: &str, text: &str| {
            let path = game.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for rel in ["maps/qv7b/map.json", "maps/qv7b/scripts/cw-con.json", "maps/qv7b/scripts/gcw-con.json",
            "maps/qv7b/scripts/gcw-eli.json", "maps/qv7b/scripts/old-con.json", "maps/qv7b/scripts/notes.txt",
            "maps/ka3x/map.json", "maps/ka3x/scripts/cw-ass.json", "maps/nomap/scripts/cw-con.json"] {
            write(rel, "{}");
        }
        // Not completely prepared: no loading screen data, no maps offered.
        assert!(swbf2_maps(&root).is_empty());
        write("common/shell/load2.json", "{}");
        let key = bfe_content::zero_hash::fnv1a_hex;
        let strings = json!({
            key("mapname.name.qv7b"): "Lantern Hollow", key("common.era.cw"): "Old War",
            key("modename.name.con"): "Take and Hold", key("modename.name.elimination"): "Champions",
        });
        write("common/common.json", &json!({ "strings": strings }).to_string());
        let maps = swbf2_maps(&root);
        let summary: Vec<_> = maps.iter().map(|m| (m.family, m.id.as_str(), m.name.as_str(), m.title_resolved,
            m.eras.iter().map(|(era, info)| (era.as_str(), info.label.clone().unwrap(),
                info.modes.iter().map(|mode| (mode.code.as_str(), mode.label.as_str())).collect::<Vec<_>>())).collect::<Vec<_>>())).collect();
        assert_eq!(summary, vec![
            (GameFamily::Swbf2, "ka3x", "KA3X", false, vec![("cw", "OLD WAR".to_string(), vec![("ass", "ASS")])]),
            (GameFamily::Swbf2, "qv7b", "LANTERN HOLLOW", true, vec![
                ("cw", "OLD WAR".to_string(), vec![("con", "TAKE AND HOLD")]),
                ("gcw", "GCW".to_string(), vec![("eli", "CHAMPIONS"), ("con", "TAKE AND HOLD")])]),
        ]);
        // The menus' loader adds them beside the 2004 maps.
        assert_eq!(load_shell_data_from_dir(&root).maps.len(), 2);
        // Each map's first loading picture, under the 2005 game data; a path that climbs out is refused.
        assert!(load_shell_data_from_dir(&root).swbf2_pictures.is_empty());
        write("common/shell/load2.json", r#"{"maps":{"dune7":{"pictures":["load/dune7/a/dune_1.png","load/dune7/a/dune_2.png"]},"void3":{"pictures":["../../x.png"]},"bare":{}}}"#);
        let pictures = load_shell_data_from_dir(&root).swbf2_pictures;
        assert_eq!(pictures.into_iter().collect::<Vec<_>>(), [("dune7".to_string(), "common/shell/load/dune7/a/dune_1.png".to_string())]);
        let _ = std::fs::remove_dir_all(&root);
    }

    // Verifies that `resolve_url` prefixes relative paths with `SHELL_ROOT`
    // (`/common/shell`), strips leading `./`, preserves root-relative paths,
    // and that `read_clip` fills in `fades::LOOP` (`[0.1, 0.5]`) when omitted.
    #[test]
    fn resolve_url_and_read_clip_normalize_paths_and_fades() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            resolve_url(Some("movies/main.webm"), SHELL_ROOT).as_deref(),
            Some("/common/shell/movies/main.webm")
        );
        assert_eq!(
            resolve_url(Some("./load/geo1.png"), SHELL_ROOT).as_deref(),
            Some("/common/shell/load/geo1.png")
        );
        assert_eq!(
            resolve_url(Some("/common/textures/x.png"), SHELL_ROOT).as_deref(),
            Some("/common/textures/x.png")
        );
        assert_eq!(resolve_url(None, SHELL_ROOT), None);

        // Bare string movie entry resolves under `SHELL_ROOT` and inherits `fades::LOOP`
        // (`fadeIn = 0.1`, `fadeOut = 0.5`).
        let clip = read_clip(Some(&json!("movies/atat.webm")), fades::LOOP, [None, None])
            .ok_or("expected clip")?;
        assert_eq!(clip.url, "/common/shell/movies/atat.webm");
        assert_eq!(clip.fade_in, 0.1);
        assert_eq!(clip.fade_out, 0.5);
        Ok(())
    }

    // Verifies end-to-end normalization of `shell.json`, `common.json`, and
    // `raster-hud/manifest.json`: map localization, playable era filtering,
    // `OWN_FADES` on `main`, poster still resolution, 4x upscaled HUD textures,
    // and 11-column bitmap font glyph rows.
    #[test]
    fn read_shell_data_populates_maps_movies_load_and_upscaled_textures() -> Result<(), Box<dyn std::error::Error>> {
        // Construct synthetic `shell.json`, `common.json`, and `raster-hud/manifest.json`
        // fixtures covering screen movies, map eras, loading stages, music, whooshes,
        // 4x upscaled HUD textures, and bitmap font glyph metrics.
        let shell = json!({
            "movies": {
                "ifs_main": { "intro": "movies/main_trans.webm", "loop": "movies/atat_screen.webm" }
            },
            "maps": [
                {
                    "id": "nab2",
                    "nameKey": "mapname.name.nab2",
                    "extracted": true,
                    "eras": {
                        "cw": { "teams": ["rep", "cis"], "attacker": 1, "extracted": true },
                        "gcw": { "teams": ["all", "imp"], "attacker": 1, "extracted": false }
                    },
                    "fly": "movies/nab2fly.webm",
                    "load": {
                        "planetKey": "planets.naboo.name",
                        "stages": [
                            { "image": "load/galaxy.png", "target": [10, 20, 30, 40] },
                            { "image": "load/level.png", "target": null }
                        ]
                    }
                }
            ],
            "music": [
                { "name": "shell_clonewars", "file": "audio/clonewars.opus", "properties": ["shell_soundtrack"] }
            ],
            "whooshes": ["audio/whoosh1.flac"],
            "load": {
                "disk": "load_rotating_disk",
                "edges": { "horz": "load_edge_horz", "vert": "load_edge_vert" },
                "timing": [3.5, 1.0, 0.25]
            }
        });
        let common = json!({
            "strings": {
                "mapname.name.nab2": "NABOO: THEED",
                "planets.naboo.name": "NABOO"
            },
            "textures": {
                "load_rotating_disk": "textures/load_rotating_disk.png",
                "load_edge_horz": "textures/load_edge_horz.png",
                "load_edge_vert": "textures/load_edge_vert.png",
                "font_p0": "textures/font_p0.png"
            },
            "fonts": {
                "gamefont_medium": {
                    "lineHeight": 20,
                    "baseline": 16,
                    "pages": ["font_p0"],
                    "glyphs": [[65, 0, 12, 0, 11, 0, 16, 0.0, 0.0, 0.5, 0.5]]
                }
            }
        });
        let raster = json!({
            "textures": {
                "textures/load_rotating_disk.png": { "file": "load_rotating_disk_4x.png" }
            }
        });

        // Normalize the three manifests and verify every section of `ShellData`:
        // 1. `maps[0]` resolves its localized name (`"NABOO: THEED"`), playable
        //    Clone Wars era (`["cw"]`), and 2-stage loading sequence on `"NABOO"`.
        // 2. `movies["main"]` applies `OWN_FADES.main` (`intro: [0, 0]`, `loop: [0, 0.5]`)
        //    and maps `"atat_screen.webm"` to the `"atat_screen"` poster still.
        // 3. `load.disk` resolves to the 4x upscale in `/common/raster-hud/`, while
        //    non-upscaled textures (`load_edge_horz`, `font_p0`) resolve under `/common/textures/`.
        let data = read_shell_data(Some(&shell), Some(&common), Some(&raster));
        assert!(!data.missing);
        assert_eq!(data.maps.len(), 1);
        assert_eq!(data.maps[0].id, "nab2");
        assert_eq!(data.maps[0].family, GameFamily::Swbf1);
        assert_eq!(data.maps[0].name, "NABOO: THEED");
        assert_eq!(data.maps[0].playable_eras(), vec!["cw"]);
        let map_load = data.maps[0].load.as_ref().ok_or("missing map load")?;
        assert_eq!(map_load.planet.as_deref(), Some("NABOO"));
        assert_eq!(map_load.stages.len(), 2);

        let main_movie = data.movies.get("main").ok_or("missing main movie")?;
        let main_intro = main_movie.intro.as_ref().ok_or("missing main intro")?;
        let main_loop = main_movie.loop_clip.as_ref().ok_or("missing main loop")?;
        assert_eq!(main_intro.fade_in, 0.0);
        assert_eq!(main_intro.fade_out, 0.0);
        assert_eq!(main_loop.fade_in, 0.0);
        assert_eq!(main_loop.fade_out, 0.5);
        assert_eq!(main_movie.poster_still(), Some("atat_screen"));

        assert_eq!(
            data.load.disk.as_deref(),
            Some("/common/raster-hud/load_rotating_disk_4x.png")
        );
        assert_eq!(
            data.load.edges.horz.as_deref(),
            Some("/common/textures/load_edge_horz.png")
        );
        assert_eq!(data.load.hold, 0.25);
        assert_eq!(
            data.pages.get("font_p0").map(String::as_str),
            Some("/common/textures/font_p0.png")
        );
        assert_eq!(data.fonts["gamefont_medium"].glyphs[0].len(), 11);
        Ok(())
    }

    #[test]
    fn read_fonts_matches_page_textures_case_insensitively_and_keeps_slot_alignment() {
        let common = json!({
            "textures": {
                "gamefont_medium_tex1": "textures/gamefont_medium_tex1.png",
                "INK": "textures/first.png",
                "ink": "textures/exact.png"
            },
            "fonts": {
                "GameFont_Medium": {
                    "lineHeight": 23,
                    "baseline": 18,
                    "pages": [null, "GameFont_Medium_Tex1", "ink", ""],
                    "glyphs": [[65, 1, 10, 0, 8, 2, 16, 0.0, 0.0, 0.5, 0.5]]
                }
            }
        });
        let (fonts, pages) = read_fonts(Some(&common), None);
        assert_eq!(fonts["GameFont_Medium"].pages, vec!["", "GameFont_Medium_Tex1", "ink", ""]);
        assert_eq!(
            pages.get("GameFont_Medium_Tex1").map(String::as_str),
            Some("/common/textures/gamefont_medium_tex1.png")
        );
        assert!(!pages.contains_key(""));
        assert_eq!(pages["ink"], "/common/textures/exact.png");
        assert!(texture_files(Some(&common), None).get("Ink").is_none());
    }

    #[test]
    fn overlaid_shell_roots_keep_both_games_maps_and_apply_each_games_overrides() {
        let root = std::env::temp_dir().join(format!("bfe-shell-overlay-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let base = root.join("base");
        let ov1 = root.join("ov1");
        let ov2 = root.join("ov2");
        let write = |p: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };

        // Base has both games prepared.
        let name_key = bfe_content::zero_hash::fnv1a_hex("mapname.name.zz1");
        let desc_key = bfe_content::zero_hash::fnv1a_hex("mapname.description.zz1");
        write(base.join("common/shell/shell.json"), r#"{"maps":[{"id":"qq1","name":"BASE QUARRY","extracted":true,"eras":{"cw":{"teams":["rep","cis"],"extracted":true}}}]}"#);
        write(base.join("common/common.json"), r#"{"strings":{"mapname.name.qq1":"BASE QUARRY"}}"#);
        write(base.join("common/raster-hud/manifest.json"), r#"{"textures":{}}"#);
        write(base.join("swbf2/.content/maps/zz1/map.json"), "{}");
        write(base.join("swbf2/.content/maps/zz1/scripts/cw-con.json"), "{}");
        write(base.join("swbf2/.content/common/shell/load2.json"), r#"{"maps":{"zz1":{"pictures":["load/base.png"]}}}"#);
        write(base.join("swbf2/.content/common/shell/load/base.png"), "base");
        write(base.join("swbf2/.content/common/common.json"), &json!({"strings":{&name_key:"Base Peak",&desc_key:"Base Peak\nStock line"}}).to_string());

        // 2004 shell overlay has no swbf2/.content folder and renames qq1 via nameKey/common.json.
        write(ov1.join("common/shell/shell.json"), r#"{"maps":[{"id":"qq1","nameKey":"mapname.name.qq1","extracted":true,"eras":{"cw":{"teams":["rep","cis"],"extracted":true}}}]}"#);
        write(ov1.join("common/common.json"), r#"{"strings":{"mapname.name.qq1":"MOD QUARRY","ui.custom":"MOD STRING"}}"#);
        write(ov1.join("common/raster-hud/manifest.json"), r#"{"textures":{}}"#);

        // 2005 shell overlay has no maps/ folder and overrides zz1's title, text and loading picture.
        write(ov2.join("swbf2/.content/common/shell/load2.json"), r#"{"maps":{"zz1":{"pictures":["load/mod.png"]}}}"#);
        write(ov2.join("swbf2/.content/common/shell/load/mod.png"), "mod");
        write(ov2.join("swbf2/.content/common/common.json"), &json!({"strings":{&name_key:"Mod Peak",&desc_key:"Mod Peak\nMod line"}}).to_string());

        // Without separate roots, loading from ov1 alone would drop 2005 maps.
        assert!(load_shell_data_from_dir(&ov1).maps.iter().all(|m| m.family == GameFamily::Swbf1));

        let data = load_shell_data_from_roots(&base, &ov1, &ov2);
        let m1 = data.maps.iter().find(|m| m.family == GameFamily::Swbf1 && m.id == "qq1").expect("2004 map");
        let m2 = data.maps.iter().find(|m| m.family == GameFamily::Swbf2 && m.id == "zz1").expect("2005 map kept");
        assert_eq!(m1.name, "MOD QUARRY");
        assert_eq!(data.strings.get("ui.custom").map(String::as_str), Some("MOD STRING"));
        assert_eq!(m2.name, "MOD PEAK");
        assert_eq!(data.later_texts.maps.get("zz1"), Some(&("Mod Peak".to_string(), "Mod line".to_string())));
        assert!(data.map_pictures.get("swbf2/zz1").is_some_and(|p| p.ends_with("load/mod.png")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swbf2_maps_from_discovers_overlay_added_maps_and_custom_eras_and_modes() {
        let root = std::env::temp_dir().join(format!("bfe-shell-v13-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let base = root.join("base");
        let ov = root.join("ov");
        let write = |p: std::path::PathBuf, text: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        write(base.join("swbf2/.content/maps/zz1/map.json"), "{}");
        write(base.join("swbf2/.content/maps/zz1/scripts/cw-con.json"), "{}");
        write(ov.join("swbf2/.content/common/shell/load2.json"), "{}");
        // Overlay adds a new mode on zz1, a custom era on zz1, and a brand new map zz2.
        write(ov.join("swbf2/.content/maps/zz1/scripts/cw-c.json"), "{}");
        write(ov.join("swbf2/.content/maps/zz1/scripts/k-siege.json"), "{}");
        write(ov.join("swbf2/.content/maps/zz2/map.json"), "{}");
        write(ov.join("swbf2/.content/maps/zz2/scripts/gcw-c.json"), "{}");
        let era_k = bfe_content::zero_hash::fnv1a_hex("common.era.k");
        let mode_c = bfe_content::zero_hash::fnv1a_hex("modename.name.c");
        let mode_siege = bfe_content::zero_hash::fnv1a_hex("modename.name.siege");
        let map2 = bfe_content::zero_hash::fnv1a_hex("mapname.name.zz2");
        write(
            ov.join("swbf2/.content/common/common.json"),
            &json!({"strings": {
                &era_k: "Old Era",
                &mode_c: "Campaign",
                &mode_siege: "Siege",
                &map2: "New Orbital",
            }})
            .to_string(),
        );
        let maps = swbf2_maps_from(&base, &ov);
        let m1 = maps.iter().find(|m| m.id == "zz1").expect("base map");
        assert!(m1.eras["cw"].modes.iter().any(|m| m.code == "c" && m.label == "CAMPAIGN"));
        let k = m1.eras.get("k").expect("custom era k");
        assert_eq!(k.label.as_deref(), Some("OLD ERA"));
        assert!(k.modes.iter().any(|m| m.code == "siege" && m.label == "SIEGE"));
        let m2 = maps.iter().find(|m| m.id == "zz2").expect("overlay-added map");
        assert_eq!(m2.name, "NEW ORBITAL");
        assert!(m2.eras["gcw"].modes.iter().any(|m| m.code == "c" && m.label == "CAMPAIGN"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
