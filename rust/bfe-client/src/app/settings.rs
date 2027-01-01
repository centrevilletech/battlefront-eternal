//! Player settings persistence backed by [`bfe_interface::Settings`].

use bfe_desktop::{
    paths::{resolve_desktop_paths, DesktopPaths, DesktopPathsOptions},
    settings::{DesktopSettings, SettingsPatch, SettingsStore},
};
use bfe_interface::{hotkeys::ControlContext, settings::{DefaultVal, SWBF2_BINDINGS, SWBF2_FLIGHT_BINDINGS, SWBF2_GROUND_BINDINGS}, DesktopSettingsSnapshot, SettingValue, Settings as InterfaceSettings};
use bfe_shell::{
    launch::PlaylistEntry,
    screens::{ShellApp, ShellSettings},
};
use serde::{Deserialize, Serialize};

/// The saved record's revision: 1 fixed the old mouse sensitivity default, 2 gave Minimum the SHORT view distance.
const NATIVE_SETTINGS_VERSION: u32 = 2;
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    env, fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc, Arc, Mutex,
    },
};

/// Returns the platform string matching `bfe-desktop` conventions (`"linux"`, `"darwin"`, `"win32"`).
///
/// Used when constructing [`DesktopPathsOptions`], [`ToolchainOptions`], and
/// [`SelectTargetOptions`]: the platform names the release feed and the user
/// folders use (`win32`, `darwin`, `linux`), the same as earlier releases wrote.
pub fn current_platform_str() -> &'static str {
    // The release feed's platform names.
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Returns the CPU architecture string matching `bfe-desktop` conventions (`"x64"`, `"arm64"`).
///
/// Used by startup release-feed target selection and extraction toolchain lookup.
pub fn current_arch_str() -> &'static str {
    // The release feed's architecture names.
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

/// Resolves the repository or packaged root directory relative to the running binary
/// or current working directory.
///
/// A packaged executable resolves resources beside itself, independently of cwd.
pub fn application_resources() -> Option<PathBuf> {
    let executable = env::current_exe().ok()?;
    let resources = executable.parent()?.join("resources");
    resources
        .join("tools/prepare.py")
        .is_file()
        .then_some(resources)
}

/// Find packaged resources, a working-directory checkout, or the checkout
/// this development binary was built from. Launching from a file manager must
/// not change which preparation tools or content-version file the client uses.
pub fn resolve_project_root() -> PathBuf {
    if let Some(resources) = application_resources() {
        return resources.parent().unwrap_or(&resources).to_path_buf();
    }
    // Check whether the current working directory or its parent contains `tools/content-version.json`.
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if cwd.join("tools").join("content-version.json").exists() {
        return cwd;
    }
    if let Some(parent) = cwd.parent() {
        if parent.join("tools").join("content-version.json").exists() {
            return parent.to_path_buf();
        }
    }
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent);
    if let Some(root) = checkout.filter(|p| p.join("tools/content-version.json").is_file()) {
        return root.to_path_buf();
    }
    cwd
}

/// Resolves [`DesktopPaths`] from the current environment.
///
/// Inspects `HOME`, `USERPROFILE`, `XDG_CONFIG_HOME`, `APPDATA`, and `BFE_*` overrides
/// through [`bfe_desktop::paths::resolve_desktop_paths`].
pub fn current_desktop_paths() -> DesktopPaths {
    // Collect environment variables (`HOME`, `USERPROFILE`, `XDG_CONFIG_HOME`, etc.) for path resolution.
    let env_map: BTreeMap<String, String> = env::vars().collect();
    let home = env_map
        .get("HOME")
        .or_else(|| env_map.get("USERPROFILE"))
        .map(PathBuf::from);
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve_desktop_paths(&DesktopPathsOptions {
        platform: current_platform_str().to_string(),
        home,
        cwd,
        project_root: resolve_project_root(),
        exec_dir: env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf())),
        resources_path: None,
        packaged: false,
        env: env_map,
    })
}

/// Persisted player settings file (`player-settings.json` in `DesktopPaths::user_data`).
///
/// The `complete` and `values` fields match the JSON layout of
/// [`bfe_interface::DesktopSettingsSnapshot`], allowing [`bfe_interface::Settings`]
/// to load and save all 59 canonical option keys directly from this file while
/// preserving the profile and playlist metadata.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedPlayerSettings {
    /// Active player profile display name (`"Player 1"` by default).
    #[serde(default = "default_profile_name")]
    pub profile_name: String,
    /// Preserve the literal profile label when a player chose the default spelling.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typed_default_name: bool,
    /// Whether the player has accepted the online multiplayer privacy notice.
    #[serde(default)]
    pub privacy_notice_accepted: bool,
    /// Native projection revision; absent in earlier builds' records and older native files.
    #[serde(default)]
    pub native_settings_version: u32,
    /// Whether `values` holds a complete 59-key [`bfe_interface::DesktopSettingsSnapshot`].
    #[serde(default)]
    pub complete: bool,
    /// Serialized 59-key [`bfe_interface::Settings`] map (`masterVolume`, `mouseSensitivity`, keybindings, etc.).
    #[serde(default, deserialize_with = "bfe_storage::settings_json::object")]
    pub values: Map<String, Value>,
    /// Only this top-level version admits the Battlefront II maps in `values`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "bfe_storage::settings_json::optional")]
    pub swbf2_controls_version: Option<Value>,
    /// Optional accessibility preference for a dedicated Battlefront II block control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swbf2_hold_to_block: Option<bool>,
    /// The view on foot as the player last had it in a battle; the next one starts in it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "view_on_foot")]
    pub ground_first_person: Option<bool>,
    /// Synchronized [`ShellSettings`] projection consumed by `bfe-shell` audio and mission launch.
    #[serde(default)]
    pub shell: ShellSettings,
    /// Stringified key-value settings consumed by [`bfe_battle_ui::PauseMenu`] in-battle options/controls.
    #[serde(default)]
    pub pause_kv: BTreeMap<String, String>,
    /// Persisted Instant Action mission rotation playlist.
    #[serde(default)]
    pub ia_playlist: Vec<PlaylistEntry>,
    /// Whether Instant Action randomizes mission order (`ORDER: RANDOM` vs `ORDER: IN ORDER`).
    #[serde(default)]
    pub ia_random: bool,
    /// Instant Action's settings pages (AI units, type and difficulty, ...), by
    /// control id (an earlier build ignores the key; a value that is not a
    /// whole number is dropped, never the file).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "ia_settings")]
    pub ia_settings: BTreeMap<String, i32>,
    /// The Host Server screen's settings and playlist, kept for the next visit
    /// (an earlier build ignores the key).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "host_settings")]
    pub host: Option<bfe_shell::screens::HostConfig>,
    /// The profile's Battlefront II career: how many of each medal it has earned in Instant
    /// Action (an earlier build keeps the key as it found it).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "swbf2_career")]
    pub swbf2_career: Option<Swbf2Career>,
    /// Unknown top-level keys written by another build, preserved across saves so
    /// an older build does not lose a newer build's settings and vice versa.
    #[serde(flatten, deserialize_with = "extra_top_level_keys")]
    pub extra: BTreeMap<String, Value>,
}

fn extra_top_level_keys<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Value>, D::Error> {
    let mut map: BTreeMap<String, Value> = bfe_storage::settings_json::map(deserializer)?;
    // A remembered server password list an unreleased build wrote is never kept on disk.
    map.remove("serverPasswords");
    Ok(map)
}

// A saved host section an earlier or later build wrote in another shape is dropped,
// never the whole file.
fn host_settings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bfe_shell::screens::HostConfig>, D::Error> {
    let mut value = <Value as serde::Deserialize>::deserialize(deserializer)?;
    // Read each optional edit separately. A damaged rule must not discard the
    // host's other settings or reach the editor before validation.
    let mut edits = Vec::new();
    if let Some(rows) = value.get_mut("playlist").and_then(Value::as_array_mut) {
        for (index, row) in rows.iter_mut().enumerate() {
            if let Some(edit) = row.as_object_mut().and_then(|row| row.remove("scenario")) {
                edits.push((index, edit));
            }
        }
    }
    let Ok(mut host) = serde_json::from_value::<bfe_shell::screens::HostConfig>(value) else {
        return Ok(None);
    };
    let mut ids = std::collections::BTreeSet::new();
    for (index, edit) in edits {
        let Some(entry) = host.playlist.get_mut(index) else { continue };
        let Ok(scenario) = serde_json::from_value::<bfe_online::scenario::Scenario>(edit) else { continue };
        let battle = bfe_shell::screens::host::rotation_entry(entry);
        if scenario.validate_for(&battle).is_ok() && ids.insert(scenario.id) {
            entry.scenario = Some(scenario);
        }
    }
    Ok(Some(host))
}

/// A profile's Battlefront II career, as the 2005 game's profile keeps it: how many of each
/// medal (Gunslinger, Frenzy, Demolition, Technician, Marksman, Regulator, Endurance, Guardian,
/// War Hero) it has earned. From 4 of a kind the player is a Veteran of it and earns its bonus
/// with the medal, from 32 Elite (the medal takes three quarters of its count), from 64
/// Legendary (the bonus is kept for good in Instant Action). Network battles never read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Swbf2Career {
    #[serde(default)]
    pub medals: [u16; 9],
}

impl Swbf2Career {
    /// Adds a battle's medals, each kind held at the most a count can be.
    pub fn add(&mut self, medals: [u8; 9]) {
        for (kept, earned) in self.medals.iter_mut().zip(medals) {
            *kept = kept.saturating_add(u16::from(earned));
        }
    }
}

/// Frames between tries to write the profile after a write of a battle's medals failed.
pub const CAREER_SAVE_RETRY_FRAMES: u16 = 120;

/// Where an Instant Action battle's medals stand in the profile's career.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CareerRecord {
    /// Not added: no frame has shown the local player with a medal yet.
    #[default]
    Pending,
    /// Fake Console supplies were requested. This match never writes medals.
    Assisted,
    /// Added; the profile not yet written (tried again after `wait` frames).
    Unsaved { wait: u16 },
    Saved,
}

impl CareerRecord {
    /// One frame of a finished battle: the local player's medals (None before his row is known)
    /// join the career once, then the profile is written until a write succeeds.
    pub fn step<E: std::fmt::Display>(&mut self, medals: Option<[u8; 9]>, career: &mut Option<Swbf2Career>,
        save: impl FnOnce(Option<Swbf2Career>) -> Result<(), E>) {
        if *self == CareerRecord::Pending {
            let Some(medals) = medals.filter(|m| m.iter().any(|n| *n != 0)) else { return };
            career.get_or_insert_with(Default::default).add(medals);
            *self = CareerRecord::Unsaved { wait: 0 };
        }
        if let CareerRecord::Unsaved { wait } = self {
            if *wait > 0 {
                *wait -= 1;
                return;
            }
            match save(*career) {
                Ok(()) => *self = CareerRecord::Saved,
                Err(error) => {
                    eprintln!("Could not keep the career's medals (trying again): {error}");
                    *self = CareerRecord::Unsaved { wait: CAREER_SAVE_RETRY_FRAMES };
                }
            }
        }
    }
}

// A view written in another shape is dropped, never the whole file.
fn view_on_foot<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    let value: Option<Value> = bfe_storage::settings_json::optional(deserializer)?;
    Ok(value.and_then(|value| value.as_bool()))
}

// A career an earlier or later build wrote in another shape is dropped, never the whole file;
// within its list one odd number counts as none (or the most a count holds), the rest kept.
fn swbf2_career<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Swbf2Career>, D::Error> {
    let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
    let Some(list) = value.get("medals").and_then(Value::as_array) else {
        return Ok(serde_json::from_value(value).ok());
    };
    let mut career = Swbf2Career::default();
    for (kept, number) in career.medals.iter_mut().zip(list) {
        // Clamped into a count, so the conversion cannot fail.
        *kept = number.as_f64().filter(|n| n.is_finite()).map_or(0, |n| n.clamp(0., f64::from(u16::MAX)) as u16);
    }
    Ok(Some(career))
}

fn ia_settings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, i32>, D::Error> {
    let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
    let Value::Object(map) = value else { return Ok(BTreeMap::new()) };
    Ok(map.into_iter().filter_map(|(id, v)| serde_json::from_value::<i32>(v).ok().map(|v| (id, v))).collect())
}

fn default_profile_name() -> String {
    bfe_shell::profile::DEFAULT_PLAYER_NAME.to_string()
}

impl Default for PersistedPlayerSettings {
    /// Constructs default player settings with a 3-map Clone Wars playlist (`nab2`, `tat1`, `bes1`).
    fn default() -> Self {
        let mut interface = InterfaceSettings::new();
        let shell = ShellSettings::default();
        Self::apply_shell_to_interface(&shell, &mut interface);
        let snap = interface.to_desktop_snapshot();
        let pause_kv = Self::interface_to_pause_kv(&interface, &shell);
        Self {
            profile_name: bfe_shell::profile::DEFAULT_PLAYER_NAME.to_string(),
            typed_default_name: false,
            privacy_notice_accepted: false,
            native_settings_version: NATIVE_SETTINGS_VERSION,
            complete: snap.complete,
            values: snap.values,
            swbf2_controls_version: None,
            swbf2_hold_to_block: None,
            ground_first_person: None,
            shell,
            pause_kv,
            ia_playlist: Vec::new(),
            ia_random: false,
            ia_settings: BTreeMap::new(),
            host: None,
            swbf2_career: None,
            extra: BTreeMap::new(),
        }
    }
}

impl PersistedPlayerSettings {
    /// Synchronizes `ShellSettings` fields into `bfe_interface::Settings`.
    ///
    /// Maps the 9 front-end shell option fields (`masterVolume`, `musicVolume`,
    /// `effectsVolume`, `interfaceVolume`, `menuTheme`, `battleSize`, `aiDifficulty`,
    /// `mouseSensitivity`, and `invertMouse`) into the 59-key `bfe-interface` store.
    pub fn apply_shell_to_interface(shell: &ShellSettings, interface: &mut InterfaceSettings) {
        // Copy audio volumes, theme, battle size, AI difficulty, and mouse look preferences into `interface`.
        interface.set("masterVolume", shell.master_volume as f64);
        interface.set("musicVolume", shell.music_volume as f64);
        interface.set("effectsVolume", shell.effects_volume as f64);
        interface.set("interfaceVolume", shell.interface_volume as f64);
        interface.set("menuTheme", shell.menu_theme.clone());
        interface.set("battleSize", shell.battle_size.clone());
        interface.set("aiDifficulty", shell.difficulty.clone());
        // A shell round trip must preserve both the slider's decimal steps
        // and any finer value a player already saved in the interface.
        // The value is always written, as earlier releases did, even at the default.
        let raw = f64::from(shell.mouse_sensitivity);
        let tenth = (raw * 10.0).round() / 10.0;
        let same = [interface.get_f64("mouseSensitivity"), tenth].into_iter().find(|&v| v as f32 == shell.mouse_sensitivity);
        interface.set("mouseSensitivity", same.unwrap_or(raw));
        interface.set("invertMouse", shell.invert_y);
    }

    /// Reads the `ShellSettings` projection back from `bfe_interface::Settings`.
    ///
    /// Clamps normalized audio gains to `0.0..=1.0` and preserves `fallback` string values
    /// if a string setting is unexpectedly empty.
    pub fn extract_shell_from_interface(
        interface: &InterfaceSettings,
        fallback: &ShellSettings,
    ) -> ShellSettings {
        // Project the 9 overlapping keys from `bfe_interface::Settings` back onto `ShellSettings`.
        let menu_theme = interface.get_string("menuTheme");
        let battle_size = interface.get_string("battleSize");
        let difficulty = interface.get_string("aiDifficulty");
        ShellSettings {
            master_volume: (interface.get_f64("masterVolume") as f32).clamp(0.0, 1.0),
            music_volume: (interface.get_f64("musicVolume") as f32).clamp(0.0, 1.0),
            effects_volume: (interface.get_f64("effectsVolume") as f32).clamp(0.0, 1.0),
            interface_volume: (interface.get_f64("interfaceVolume") as f32).clamp(0.0, 1.0),
            menu_theme: if menu_theme.is_empty() {
                fallback.menu_theme.clone()
            } else {
                menu_theme
            },
            battle_size: if battle_size.is_empty() {
                fallback.battle_size.clone()
            } else {
                battle_size
            },
            difficulty: if difficulty.is_empty() {
                fallback.difficulty.clone()
            } else {
                difficulty
            },
            mouse_sensitivity: interface.get_f64("mouseSensitivity") as f32,
            invert_y: interface.get_bool("invertMouse"),
        }
    }

    /// Synchronizes `ShellSettings` fields into the string map expected by
    /// `bfe_battle_ui::PauseMenu`.
    pub fn shell_to_pause_kv(shell: &ShellSettings) -> BTreeMap<String, String> {
        let mut interface = InterfaceSettings::new();
        Self::apply_shell_to_interface(shell, &mut interface);
        Self::interface_to_pause_kv(&interface, shell)
    }

    /// Exports all `bfe_interface::Settings` keys plus `ShellSettings` fields
    /// into the string map expected by `bfe_battle_ui::PauseMenu`.
    pub fn interface_to_pause_kv(
        interface: &InterfaceSettings,
        shell: &ShellSettings,
    ) -> BTreeMap<String, String> {
        // First populate all 59 canonical keys from `bfe_interface::Settings`.
        let mut map = BTreeMap::new();
        let snap = interface.to_desktop_snapshot();
        for (k, v) in snap.values {
            // Online options only apply in the front end.
            if matches!(k.as_str(), "serverBrowserPrivacy" | "alwaysUseRelay") { continue; }
            let text = match v {
                Value::String(s) => s,
                Value::Bool(b) => if b { "true" } else { "false" }.to_string(),
                Value::Number(n) => n.to_string(),
                other => other.to_string(),
            };
            map.insert(k, text);
        }
        // Then format percentage volumes (`0..=100`) and `"invertY"` as expected by `bfe_battle_ui::PauseMenu`.
        map.insert(
            "masterVolume".to_string(),
            format!("{}", (shell.master_volume * 100.0).round() as i32),
        );
        map.insert(
            "musicVolume".to_string(),
            format!("{}", (shell.music_volume * 100.0).round() as i32),
        );
        map.insert(
            "effectsVolume".to_string(),
            format!("{}", (shell.effects_volume * 100.0).round() as i32),
        );
        map.insert(
            "interfaceVolume".to_string(),
            format!("{}", (shell.interface_volume * 100.0).round() as i32),
        );
        map.insert("menuTheme".to_string(), shell.menu_theme.clone());
        map.insert("battleSize".to_string(), shell.battle_size.clone());
        map.insert("aiDifficulty".to_string(), shell.difficulty.clone());
        map.insert(
            "mouseSensitivity".to_string(),
            format!("{:.2}", shell.mouse_sensitivity),
        );
        map.insert(
            "invertY".to_string(),
            if shell.invert_y { "true" } else { "false" }.to_string(),
        );
        map
    }

    fn sync_pause_kv(&mut self, interface: &InterfaceSettings) {
        // Complete profiles omit some default preferences. A reset must
        // remove their old values from the pause menu's projection too.
        self.pause_kv.remove("fullscreen");
        self.pause_kv.remove("renderer");
        self.pause_kv.remove("vrHudScale");
        self.pause_kv.remove("brightness");
        self.pause_kv.remove("contrast");
        self.pause_kv.remove("audioLanguage");
        self.pause_kv.remove("audioLanguage2004");
        self.pause_kv.remove("enhanceModAudio");
        self.pause_kv.remove("gameplayTips");
        self.pause_kv.remove("killFeed");
        self.pause_kv.remove("chatDuration");
        self.pause_kv.remove("footCamera");
        self.pause_kv.remove("utilityBindings");
        self.pause_kv.extend(Self::interface_to_pause_kv(interface, &self.shell));
    }

    /// Re-synchronizes `values` and `pause_kv` from `self.shell`.
    pub fn sync_from_shell(&mut self) {
        if self.swbf2_controls_version.as_ref().and_then(Value::as_u64) != Some(1) {
            self.sync_released_from_shell();
            return;
        }
        let controls = SWBF2_BINDINGS.map(|key| self.values.remove(key));
        self.sync_released_from_shell();
        for (key, value) in SWBF2_BINDINGS.into_iter().zip(controls) {
            if let Some(value) = value {
                self.values.insert(key.into(), value);
            }
        }
    }

    fn sync_released_from_shell(&mut self) {
        // Rebuild an `InterfaceSettings` instance from the snapshot, apply `self.shell`, and export back.
        let snapshot = DesktopSettingsSnapshot {
            complete: self.complete,
            values: self.values.clone(),
        };
        let mut interface =
            InterfaceSettings::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot));
        Self::apply_shell_to_interface(&self.shell, &mut interface);
        let snap = interface.to_desktop_snapshot();
        self.complete = snap.complete;
        self.values = snap.values;
        self.sync_pause_kv(&interface);
    }
}

enum PlayerSaveCmd {
    Write { path: PathBuf, text: String },
    Flush(mpsc::SyncSender<()>),
}

/// Serialized background writer for `player-settings.json` so atomic temp-file
/// write + `fsync` + rename never stall menu frames on the render thread.
struct PlayerSaveWriter {
    tx: Mutex<Option<mpsc::Sender<PlayerSaveCmd>>>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl fmt::Debug for PlayerSaveWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlayerSaveWriter")
    }
}

impl PlayerSaveWriter {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel::<PlayerSaveCmd>();
        let worker = std::thread::Builder::new()
            .name("bfe-player-settings-save".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        PlayerSaveCmd::Write { mut path, mut text } => {
                            let mut pending_flushes: Vec<mpsc::SyncSender<()>> = Vec::new();
                            // Coalesce consecutive writes to the same path so rapid slider/stepper
                            // changes issue one atomic write + fsync instead of piling up I/O.
                            while let Ok(next) = rx.try_recv() {
                                match next {
                                    PlayerSaveCmd::Write {
                                        path: next_path,
                                        text: next_text,
                                    } if next_path == path => {
                                        text = next_text;
                                    }
                                    PlayerSaveCmd::Write {
                                        path: next_path,
                                        text: next_text,
                                    } => {
                                        if let Err(err) = write_player_file(&path, &text) {
                                            eprintln!(
                                                "could not save player settings {}: {err}",
                                                path.display()
                                            );
                                        }
                                        path = next_path;
                                        text = next_text;
                                    }
                                    PlayerSaveCmd::Flush(ack) => pending_flushes.push(ack),
                                }
                            }
                            if let Err(err) = write_player_file(&path, &text) {
                                eprintln!(
                                    "could not save player settings {}: {err}",
                                    path.display()
                                );
                            }
                            for ack in pending_flushes {
                                let _ = ack.send(());
                            }
                        }
                        PlayerSaveCmd::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            })
            .ok();
        Self {
            tx: Mutex::new(worker.is_some().then_some(tx)),
            worker: Mutex::new(worker),
        }
    }

    fn enqueue(&self, path: PathBuf, text: String) -> bool {
        if let Ok(guard) = self.tx.lock() {
            if let Some(tx) = guard.as_ref() {
                return tx.send(PlayerSaveCmd::Write { path, text }).is_ok();
            }
        }
        false
    }

    fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
        let sent = self
            .tx
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|tx| tx.send(PlayerSaveCmd::Flush(ack_tx)).is_ok()))
            .unwrap_or(false);
        if sent {
            let _ = ack_rx.recv();
        }
    }
}

impl Drop for PlayerSaveWriter {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tx.lock() {
            guard.take();
        }
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
    }
}

fn write_player_file(path: &Path, text: &str) -> Result<(), String> {
    static SAVE_SEQUENCE: AtomicU32 = AtomicU32::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (tmp, mut file) = loop {
        let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!(
            "json.native-{}-{sequence}.tmp",
            std::process::id()
        ));
        match fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    };
    let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
    drop(file);
    let published = written
        .and_then(|()| {
            bfe_storage::preserve_unreadable(path, |bytes| {
                AppSettingsStore::parse_player_record(bytes).is_ok()
            })
        })
        .and_then(|_| fs::rename(&tmp, path));
    if published.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    published.map_err(|e| e.to_string())
}

/// Unified settings store owning [`DesktopSettings`] (`desktop-settings.json`),
/// [`bfe_interface::Settings`] (all 59 canonical option keys), and
/// [`PersistedPlayerSettings`] (`player-settings.json`).
#[derive(Clone, Debug)]
pub struct AppSettingsStore {
    /// Resolved application data and content paths.
    pub paths: DesktopPaths,
    /// Atomic store for `desktop-settings.json`.
    pub desktop_store: SettingsStore,
    /// Loaded desktop settings (`content_dir`, `game_dir`, `update_channel`, etc.).
    pub desktop: DesktopSettings,
    /// Snapshot of `desktop.extra["games"]` as last loaded from or saved to disk,
    /// so ordinary 2004 saves leave `games` on disk completely untouched while
    /// deliberate in-memory edits or clears to `games` are persisted accurately.
    saved_games: Option<Value>,
    /// Canonical 59-key [`bfe_interface::Settings`] model driving the `bfe-interface` options pages.
    pub interface: InterfaceSettings,
    /// Persisted player profile, playlist, and synchronized shell/pause settings.
    pub player: PersistedPlayerSettings,
    /// Optional serialized background writer so `save_player()` never stalls the render thread.
    player_writer: Option<Arc<PlayerSaveWriter>>,
    // Several pause menu inputs may arrive before the battle sees the new settings.
    hints_disabled_since_draw: bool,
}

// Battle view selectors are optional interface extensions, rather than new
// canonical graphics/control defaults. Keep their saved values beside those
// defaults so a shell theme change cannot silently remove a Classic override.
const BATTLE_VIEW_KEYS: [&str; 2] = ["spawnScreenView", "scoreboardView"];

impl AppSettingsStore {
    pub(super) fn apply_online_preferences(&self) {
        use bfe_online::relay_ping::{set_preferences, PingMode};
        let mode = match self.interface.get_string("serverBrowserPrivacy").as_str() {
            "standard" => PingMode::Standard,
            "private" => PingMode::Private,
            _ => PingMode::Disabled,
        };
        set_preferences(mode, self.interface.get_bool("alwaysUseRelay"));
    }

    pub(super) fn audio_language(&self, family: bfe_family::GameFamily) -> String {
        self.interface.get_string(match family {
            bfe_family::GameFamily::Swbf1 => "audioLanguage2004",
            bfe_family::GameFamily::Swbf2 => "audioLanguage",
        })
    }

    fn snapshot_with_battle_views(&self) -> DesktopSettingsSnapshot {
        let mut snapshot = self.interface.to_desktop_snapshot();
        for key in BATTLE_VIEW_KEYS {
            if let Some(value) = self.interface.values.get(key) {
                snapshot.values.insert(key.into(), value.to_json());
            }
        }
        snapshot
    }
    /// Loads `DesktopSettings`, `bfe_interface::Settings`, and `PersistedPlayerSettings`
    /// from `paths` (falling back to defaults when missing or corrupt).
    pub fn load(paths: DesktopPaths) -> Self {
        let desktop_store = SettingsStore::new(&paths.settings_file);
        let desktop = desktop_store.load();
        let saved_games = desktop.extra.get("games").cloned();
        let (player, mut interface) = Self::load_player_file(&paths.player_settings_file);
        interface.fullscreen_default = super::display_mode::fullscreen_default();
        Self {
            paths,
            desktop_store,
            desktop,
            saved_games,
            interface,
            player,
            player_writer: None,
            hints_disabled_since_draw: false,
        }
    }

    /// Reads `player-settings.json` and reconstructs both [`PersistedPlayerSettings`]
    /// and [`bfe_interface::Settings`].
    fn load_player_file(path: &Path) -> (PersistedPlayerSettings, InterfaceSettings) {
        let (player, mut interface) = Self::load_released_player_file(path);
        if player.swbf2_controls_version.as_ref().and_then(Value::as_u64) == Some(1) {
            for context in ControlContext::ALL {
                let value = match context {
                    ControlContext::Starfighter => player.values.get(SWBF2_FLIGHT_BINDINGS),
                    _ => player.values.get(SWBF2_GROUND_BINDINGS).and_then(|map| map.get(context.tab())),
                };
                if let Some(SettingValue::Bindings(map)) = value
                    .and_then(|v| SettingValue::from_json_typed(v, DefaultVal::Bindings))
                {
                    let map = context.saved_overrides(map);
                    if !map.is_empty() {
                        interface.swbf2_bindings.insert(context, map);
                    }
                }
            }
        }
        (player, interface)
    }

    fn load_released_player_file(path: &Path) -> (PersistedPlayerSettings, InterfaceSettings) {
        let Ok(bytes) = fs::read(path) else {
            let mut interface = InterfaceSettings::new();
            let player = PersistedPlayerSettings::default();
            PersistedPlayerSettings::apply_shell_to_interface(&player.shell, &mut interface);
            interface.fresh = true;
            return (player, interface);
        };
        let Ok((mut parsed, native_record, native_profile)) = Self::parse_player_record(&bytes) else {
            let mut interface = InterfaceSettings::new();
            let player = PersistedPlayerSettings::default();
            PersistedPlayerSettings::apply_shell_to_interface(&player.shell, &mut interface);
            interface.fresh = true;
            return (player, interface);
        };
        // Settings files written by earlier releases share the complete/values
        // record. Only files carrying an old native shell projection can
        // contain the erroneous 0.5 default; a 0.5 the player chose in an
        // earlier release and other saved slider values remain intentional.
        let fresh = !native_record && parsed.values.is_empty();
        let migrated = native_record && parsed.native_settings_version == 0;
        if migrated {
            let sensitivity = parsed
                .values
                .get("mouseSensitivity")
                .and_then(Value::as_f64)
                .unwrap_or(parsed.shell.mouse_sensitivity as f64);
            if sensitivity == 0.5 {
                parsed.shell.mouse_sensitivity = ShellSettings::default().mouse_sensitivity;
                if !parsed.values.is_empty() {
                    parsed.values.insert(
                        "mouseSensitivity".into(),
                        Value::from(parsed.shell.mouse_sensitivity),
                    );
                }
            }
        }
        if parsed.native_settings_version == 0 {
            parsed.native_settings_version = 1;
        }
        // Version 2: the Minimum preset's view distance became SHORT. A player still on Minimum gets it; a
        // player who set a view distance by hand is on "custom" and keeps theirs.
        if parsed.native_settings_version < 2 {
            Self::adopt_minimum_view(&mut parsed.values);
        }
        if parsed.native_settings_version < NATIVE_SETTINGS_VERSION {
            parsed.native_settings_version = NATIVE_SETTINGS_VERSION;
        }
        // Rehydrate `InterfaceSettings` from `parsed.values` when present, or seed from `parsed.shell`.
        let mut interface = if !parsed.values.is_empty() {
            let snapshot = DesktopSettingsSnapshot {
                complete: parsed.complete,
                values: parsed.values.clone(),
            };
            let iface =
                InterfaceSettings::from_storage_and_desktop(&BTreeMap::new(), Some(&snapshot));
            parsed.shell =
                PersistedPlayerSettings::extract_shell_from_interface(&iface, &parsed.shell);
            iface
        } else {
            let mut iface = InterfaceSettings::new();
            PersistedPlayerSettings::apply_shell_to_interface(&parsed.shell, &mut iface);
            let snap = iface.to_desktop_snapshot();
            parsed.complete = snap.complete;
            parsed.values = snap.values;
            iface
        };
        // Browser records have no native profile field; playerName in the
        // shared values is authoritative when importing that record.
        if !native_profile {
            parsed.profile_name = interface.get_string("playerName");
        }
        // The canonical loader intentionally accepts only DEFAULTS. Admit the
        // two battle selectors explicitly; arbitrary saved keys stay excluded.
        for key in BATTLE_VIEW_KEYS {
            if let Some(value) = parsed.values.get(key).and_then(Value::as_str) {
                interface.set(key, value.to_owned());
            }
        }
        parsed.sync_pause_kv(&interface);
        interface.fresh = fresh;
        (parsed, interface)
    }

    fn parse_player_record(bytes: &[u8]) -> serde_json::Result<(PersistedPlayerSettings, bool, bool)> {
        let record = bfe_storage::settings_json::from_slice(bytes)?;
        let native_record = record.get("shell").is_some_and(Value::is_object);
        let native_profile = record.get("profileName").is_some();
        Ok((serde_json::from_value(record)?, native_record, native_profile))
    }

    /// Version 2's change to a saved record: on the Minimum preset with the old Minimum view distance, SHORT.
    fn adopt_minimum_view(values: &mut Map<String, Value>) {
        let minimum = values.get("performancePreset").and_then(Value::as_str) == Some("minimum");
        let old = values.get("viewDistance").and_then(Value::as_str).is_none_or(|v| v == "original");
        if minimum && old {
            values.insert("viewDistance".into(), Value::from("short"));
        }
    }

    /// The first run's quality preset: Minimum for a pre-Ivy Bridge Intel GPU (as the
    /// browser build), else by the measured fill rate (`gpu_probe`), else Default.
    pub fn adopt_gpu_preset(&mut self, renderer: &str, vendor: &str, fill_ms_per_mpix: Option<f64>) -> Result<(), String> {
        if !self.interface.fresh { return Ok(()); }
        let gpu = bfe_interface::settings::classify_gpu(renderer, vendor);
        self.interface.adopt_hardware_defaults(Some(&gpu), None);
        // A software renderer draws on the CPU the game also needs: always the floor.
        let software = ["llvmpipe", "softpipe", "swiftshader", "software rasterizer", "microsoft basic", "gdi generic"]
            .iter().any(|name| renderer.to_ascii_lowercase().contains(name));
        if software {
            self.interface.set("performancePreset", "minimum");
        } else if !gpu.is_old_intel {
            if let Some(preset) = fill_ms_per_mpix.and_then(measured_preset) {
                self.interface.set("performancePreset", preset);
            } else if cfg!(target_os = "macos") || apple_gpu(renderer) {
                // A Mac's own display has two to three times the pixels of a common PC monitor and an
                // integrated GPU to fill them: a first start there keeps 60 frames a second by drawing
                // the scene smaller when it has to (an iMac's 4480x2520 at full size draws about 40).
                // The same Apple GPU under Linux has the same panel to fill: an M4 draws a 2005 battle
                // at 2560x1600 in 10 ms, so an M1 there takes about 20 and falls under 60.
                self.interface.set("dynamicResolution", "60");
            }
        }
        self.interface.fresh = false;
        eprintln!("first-run graphics: GPU={renderer} fill={} ms/Mpix preset={}",
            fill_ms_per_mpix.map_or("unmeasured".into(), |v| format!("{v:.3}")), self.interface.get_string("performancePreset"));
        self.player.shell = PersistedPlayerSettings::extract_shell_from_interface(&self.interface, &self.player.shell);
        // The preset applies whether or not it can be saved: a user folder that cannot be written
        // is said on the first screen in plain words, not as an error that stops the program.
        if matches!(self.paths.player_settings_file.try_exists(), Ok(false)) {
            if let Err(error) = self.save_player() {
                eprintln!("first-run graphics preset not saved: {error}");
            }
        }
        Ok(())
    }

    /// Synchronizes `self.player` into `self.interface` when `self.player.shell` was mutated directly.
    pub fn sync_interface_from_player(&mut self) {
        if !self.interface.swbf2_bindings.is_empty() {
            self.interface.complete = true;
        }
        self.sync_released_interface_from_player();
        let controls = &self.interface.swbf2_bindings;
        self.player.swbf2_controls_version = (!controls.is_empty()).then(|| Value::from(1));
        let mut ground = Map::new();
        for (context, bindings) in controls {
            let value = serde_json::to_value(bindings).expect("string bindings serialize");
            if *context == ControlContext::Starfighter {
                self.player.values.insert(SWBF2_FLIGHT_BINDINGS.into(), value);
            } else {
                ground.insert(context.tab().into(), value);
            }
        }
        if !ground.is_empty() {
            self.player.values.insert(SWBF2_GROUND_BINDINGS.into(), Value::Object(ground));
        }
    }

    fn sync_released_interface_from_player(&mut self) {
        PersistedPlayerSettings::apply_shell_to_interface(&self.player.shell, &mut self.interface);
        self.interface
            .set("playerName", self.player.profile_name.clone());
        let snap = self.snapshot_with_battle_views();
        self.player.complete = snap.complete;
        self.player.values = snap.values;
        self.player.sync_pause_kv(&self.interface);
    }

    pub(super) fn take_hint_reset(&mut self) -> bool {
        std::mem::take(&mut self.hints_disabled_since_draw)
    }

    /// Applies changes made in `bfe_interface::Settings` (from the `bfe-interface`
    /// `OPTIONS` pages) into `self.interface`, `self.player`, and `ShellApp`,
    /// saving to disk if anything changed.
    pub fn capture_from_interface_settings(
        &mut self,
        interface: &InterfaceSettings,
        app: &mut ShellApp,
    ) -> Result<bool, String> {
        if self.interface.swbf2_bindings != interface.swbf2_bindings
            && self.interface.complete == interface.complete && self.interface.values == interface.values
        {
            self.interface = interface.clone();
            self.save_player()?;
            return Ok(true);
        }
        self.capture_released_interface_settings(interface, app)
    }

    fn capture_released_interface_settings(
        &mut self,
        interface: &InterfaceSettings,
        app: &mut ShellApp,
    ) -> Result<bool, String> {
        if self.interface.values == interface.values
            && self.interface.complete == interface.complete
            // Toggling out of a launch override can return to the already saved value.
            && self.interface.overrides.get("fullscreen") == interface.overrides.get("fullscreen")
        {
            return Ok(false);
        }
        if self.interface.get_bool("gameplayTips") && !interface.get_bool("gameplayTips") {
            self.hints_disabled_since_draw = true;
        }
        self.interface = interface.clone();
        self.apply_online_preferences();
        let snap = self.snapshot_with_battle_views();
        self.player.complete = snap.complete;
        self.player.values = snap.values;
        self.player.shell = PersistedPlayerSettings::extract_shell_from_interface(
            &self.interface,
            &self.player.shell,
        );
        app.settings = self.player.shell.clone();
        self.player.sync_pause_kv(&self.interface);
        self.save_player()?;
        Ok(true)
    }

    // A profile without IA choices starts from Options. Compare these same
    // defaults when checking for edits, without allocating on a menu frame.
    fn initial_ia_settings(&self) -> impl Iterator<Item = (&'static str, i32)> {
        let text = |key| self.interface.overrides.get(key).or_else(|| self.interface.values.get(key))
            .and_then(SettingValue::as_str);
        [
            (text("aiDifficulty") == Some("hard")).then_some(("aiDifficulty", 1)),
            match text("aiMode") {
                Some("off") => Some(("aiUnits", 0)),
                Some("classic") => Some(("aiType", 1)),
                _ => None,
            },
        ].into_iter().flatten()
    }

    /// Applies persisted player settings into a newly constructed [`ShellApp`].
    pub fn apply_to_shell_app(&self, app: &mut ShellApp) {
        app.profile.name = self.player.profile_name.clone();
        app.profile.typed_default_name = self.player.typed_default_name;
        app.mp_needs_notice = !self.player.privacy_notice_accepted;
        app.settings = self.player.shell.clone();
        if !self.player.ia_playlist.is_empty() {
            app.ia_entries = self.player.ia_playlist.clone();
        }
        app.ia_random = self.player.ia_random;
        app.ia_setup.settings = if self.player.ia_settings.is_empty() {
            self.initial_ia_settings().map(|(k, v)| (k.to_owned(), v)).collect()
        } else {
            self.player.ia_settings.clone()
        };
        if let Some(host) = &self.player.host {
            app.host_config = host.clone();
        }
    }

    /// Captures changes made in [`ShellApp`] and persists them to disk if dirty.
    pub fn capture_from_shell_app(&mut self, app: &ShellApp) -> Result<bool, String> {
        use bfe_shell::screens::HostConfig;
        static DEFAULT_HOST: std::sync::LazyLock<HostConfig> = std::sync::LazyLock::new(HostConfig::default);
        let same_ia = if self.player.ia_settings.is_empty() {
            let settings = &app.ia_setup.settings;
            self.initial_ia_settings().count() == settings.len()
                && self.initial_ia_settings().all(|(k, v)| settings.get(k) == Some(&v))
        } else {
            self.player.ia_settings == app.ia_setup.settings
        };
        let notice_accepted = !app.mp_needs_notice;
        let changed = self.player.profile_name != app.profile.name
            || self.player.typed_default_name != app.profile.typed_default_name
            || self.player.privacy_notice_accepted != notice_accepted
            || self.player.shell != app.settings
            || self.player.ia_playlist != app.ia_entries
            || self.player.ia_random != app.ia_random
            || !same_ia
            || self.player.host.as_ref().unwrap_or(&DEFAULT_HOST) != &app.host_config;
        if !changed {
            return Ok(false);
        }
        self.player.profile_name = app.profile.name.clone();
        self.player.typed_default_name = app.profile.typed_default_name;
        self.player.privacy_notice_accepted = notice_accepted;
        self.player.shell = app.settings.clone();
        self.player.ia_playlist = app.ia_entries.clone();
        self.player.ia_random = app.ia_random;
        self.player.ia_settings = app.ia_setup.settings.clone();
        self.player.host = Some(app.host_config.clone());
        self.sync_interface_from_player();
        self.save_player()?;
        Ok(true)
    }

    /// Enables non-blocking serialized background writes for [`Self::save_player`].
    /// Pending saves are flushed automatically when the last store clone drops.
    pub fn enable_async_player_save(&mut self) {
        if self.player_writer.is_none() {
            self.player_writer = Some(Arc::new(PlayerSaveWriter::new()));
        }
    }

    /// Waits until every previously queued background player-settings save has
    /// finished writing to disk. No-op when async saving is not enabled.
    pub fn flush_player_saves(&self) {
        if let Some(writer) = &self.player_writer {
            writer.flush();
        }
    }

    /// Saves `player-settings.json` atomically after synchronizing `self.interface`
    /// with `self.player`. When [`Self::enable_async_player_save`] has been called,
    /// hands the serialized JSON off to the background writer thread so `fsync`
    /// never blocks menu rendering.
    pub fn save_player(&mut self) -> Result<(), String> {
        let text = self.player_json()?;
        if let Some(writer) = &self.player_writer {
            if writer.enqueue(self.paths.player_settings_file.clone(), text.clone()) {
                return Ok(());
            }
        }
        write_player_file(&self.paths.player_settings_file, &text)
    }

    /// A setting switched by a key in a battle: no option page closes after it to save it.
    pub(super) fn keep_toggle(&mut self, key: &str, on: bool) {
        self.interface.set(key, on);
        if let Err(error) = self.save_player() {
            eprintln!("Could not save {key}: {error}");
        }
    }

    fn player_json(&mut self) -> Result<String, String> {
        self.sync_interface_from_player();
        let mut text = serde_json::to_string_pretty(&self.player).map_err(|e| e.to_string())?;
        text.push('\n');
        Ok(text)
    }

    /// A restart needs the result of the atomic write, even when menu saves are asynchronous.
    pub(super) fn save_for_restart(&mut self) -> Result<(), String> {
        self.flush_player_saves();
        let text = self.player_json()?;
        write_player_file(&self.paths.player_settings_file, &text)
    }

    /// Replaces `self.desktop` from a completed background search while keeping
    /// the last-saved `games` snapshot synchronized.
    pub fn adopt_desktop(&mut self, desktop: DesktopSettings) {
        self.saved_games = desktop.extra.get("games").cloned();
        self.desktop = desktop;
    }

    /// Updates and atomically persists a single game family's install directory
    /// without touching unrelated settings fields or sibling families.
    pub fn save_game_dir_for(
        &mut self,
        family: bfe_family::GameFamily,
        dir: Option<String>,
    ) -> Result<(), String> {
        let mut patch = SettingsPatch::default();
        if family == bfe_family::GameFamily::Swbf1 {
            patch.game_dir = Some(dir);
        } else {
            patch.game_dirs.insert(family, dir);
        }
        self.desktop = self.desktop_store.save(&patch)?;
        self.saved_games = self.desktop.extra.get("games").cloned();
        Ok(())
    }

    /// Saves `DesktopSettings` (`desktop-settings.json`) atomically.
    ///
    /// Leaves `extra["games"]` on disk completely untouched unless `self.desktop.extra["games"]`
    /// was explicitly mutated or cleared in memory since load/last save.
    pub fn save_desktop(&mut self) -> Result<(), String> {
        let current_games = self.desktop.extra.get("games").cloned();
        let games_extra = if current_games != self.saved_games {
            Some(current_games)
        } else {
            None
        };
        let patch = SettingsPatch {
            record_battles: self.desktop.record_battles,
            enhanced_sound: self.desktop.enhanced_sound,
            content_dir: Some(
                self.desktop
                    .chosen_content_dir
                    .clone()
                    .or_else(|| self.desktop.content_dir.clone()),
            ),
            game_dir: Some(self.desktop.game_dir.clone()),
            game_dirs: BTreeMap::new(),
            update_channel: Some(self.desktop.update_channel.clone()),
            auto_check_updates: Some(self.desktop.auto_check_updates),
            discord_presence: Some(self.desktop.discord_presence),
            presence: self.desktop.presence.clone(),
            steam: self.desktop.steam.clone(),
            preparations: Some(self.desktop.preparations.clone()),
            game_preparations: BTreeMap::new(),
            games_extra,
        };
        self.desktop = self.desktop_store.save(&patch)?;
        self.saved_games = self.desktop.extra.get("games").cloned();
        Ok(())
    }
}

/// The preset a measured fill rate (milliseconds per million blended, textured
/// pixels, `gpu_probe`) starts at. Measured: Radeon 890M 0.063, Radeon R5 (A8-6410
/// laptop, Default 19-25 fps at 1600x900) 1.66; GPUs two to three times slower than
/// that one (Sandy Bridge's HD 2000/3000) land above 2.5 and start at Minimum.
/// An Apple GPU (M1 and later) by its renderer name, on macOS or under Linux, where the Asahi
/// driver names it "Apple M1 (G13G B1)" (older versions "AGX ...").
fn apple_gpu(renderer: &str) -> bool {
    let renderer = renderer.trim();
    renderer.starts_with("Apple M") || renderer.starts_with("AGX")
}

pub fn measured_preset(fill_ms_per_mpix: f64) -> Option<&'static str> {
    if !fill_ms_per_mpix.is_finite() { return None; }
    if fill_ms_per_mpix > 2.5 { Some("minimum") } else if fill_ms_per_mpix > 0.4 { Some("performance") } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths() -> DesktopPaths {
        // A folder of its own for every call. A name from the clock alone is not: macOS counts
        // microseconds, and tests that start together read the same one.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "bfe-player-migration-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        DesktopPaths {
            user_data_dir: dir.clone(),
            user_data: dir.clone(),
            managed_content_dir: dir.join("game-data"),
            content_root: dir.join("game-data"),
            settings_file: dir.join("desktop-settings.json"),
            player_settings_file: dir.join("player-settings.json"),
            timings_file: dir.join("prepare-timings.json"),
            prepare_log_file: dir.join("logs/prepare.log"),
            update_root: None,
            project_root: dir,
        }
    }

    #[test]
    fn a_bad_saved_scenario_only_resets_that_entry() {
        use bfe_shell::launch::PlaylistEntry;
        let battle = PlaylistEntry::with_family_and_mode(bfe_family::GameFamily::Swbf2, "yard", Some("cw"), "ctf");
        let host = bfe_shell::screens::HostConfig { playlist: vec![battle; 2], ..Default::default() };
        let mut record = serde_json::json!({"host": host});
        record["host"]["playlist"][0]["scenario"] = serde_json::json!({"id": 1, "ctfScore": 7});
        for bad in [
            serde_json::json!({"id": 2, "label": "a\n\u{202e}b"}),
            serde_json::json!({"id": 2, "displayName": "x".repeat(41)}),
            serde_json::json!({"id": 2, "ctfScore": 21}),
            serde_json::json!({"id": 2, "ctfScore": -1}),
            serde_json::json!({"id": 2, "heroes": true}),
            serde_json::json!({"id": 1, "label": "Repeated ID"}),
        ] {
            record["host"]["playlist"][1]["scenario"] = bad;
            let saved: PersistedPlayerSettings = serde_json::from_value(record.clone()).unwrap();
            let list = saved.host.unwrap().playlist;
            assert_eq!(list[0].scenario.as_ref().unwrap().ctf_score, Some(7));
            assert_eq!(list[1], host.playlist[1]);
        }
    }

    #[test]
    fn scenario_settings_save_the_edited_copy_only_and_preserve_the_legacy_row() {
        use bfe_shell::screens::HostControl;
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        app.host_config.playlist = vec![bfe_shell::launch::PlaylistEntry::with_family_and_mode(
            bfe_family::GameFamily::Swbf2, "yard", Some("gcw"), "1flag",
        )];
        let legacy = serde_json::to_value(&app.host_config.playlist[0]).unwrap();
        assert!(legacy.get("scenario").is_none());
        app.host_control(HostControl::EditScenario);
        app.host_control(HostControl::ScenarioName("Freight yard".into()));
        app.host_control(HostControl::ScenarioLabel("Short round".into()));
        for _ in 0..5 {
            app.host_control(HostControl::ScenarioRule(1));
        }
        app.host_control(HostControl::SaveScenario { copy: true });
        app.host_control(HostControl::Move(-1));
        assert!(store.capture_from_shell_app(&app).unwrap());
        let mut fresh = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        AppSettingsStore::load(paths).apply_to_shell_app(&mut fresh);
        assert_eq!(fresh.host_config, app.host_config);
        let saved = &fresh.host_config.playlist;
        assert_eq!(saved[0].scenario.as_ref().unwrap().ctf_score, Some(5));
        assert_eq!(serde_json::to_value(&saved[1]).unwrap(), legacy);
    }

    #[test]
    fn the_host_screen_settings_are_kept_and_a_malformed_copy_is_dropped_alone() {
        use bfe_shell::screens::match_pages::{hero_rule, set};
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        app.host_config.server_name = "Kept".into();
        set(&mut app.host_config.settings, "heroHumansOnly", 0);
        set(&mut app.ia_setup.settings, "heroHumansOnly", 0);
        app.host_config.playlist = vec![bfe_shell::launch::PlaylistEntry::with_family_and_mode(
            bfe_family::GameFamily::Swbf2,
            "dune7",
            Some("gcw"),
            "eli",
        )];
        assert!(store.capture_from_shell_app(&app).unwrap());
        let reopened = AppSettingsStore::load(paths.clone());
        let mut fresh = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        reopened.apply_to_shell_app(&mut fresh);
        assert_eq!(fresh.host_config, app.host_config);
        assert!(hero_rule(&fresh.host_config.settings).humans_only);
        assert!(hero_rule(&fresh.ia_setup.settings).humans_only);

        fs::write(&paths.player_settings_file, br#"{"profileName":"Amber","nativeSettingsVersion":2,"host":{"serverName":7}}"#).unwrap();
        let odd = AppSettingsStore::load(paths.clone());
        assert_eq!(odd.player.profile_name, "Amber", "the rest of the file is read");
        assert!(odd.player.host.is_none());
    }

    // A password is never on disk: the host page's is held in memory only (the saved host
    // settings come back without it), a join's is never written, and a remembered list an
    // unreleased build wrote (`serverPasswords`) is dropped on load and never written back.
    #[test]
    fn no_password_is_ever_written_to_the_settings_files() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        app.host_config.server_name = "Locked".into();
        app.host_config.password = bfe_shell::screens::password::Secret::new("open sesame");
        assert!(store.capture_from_shell_app(&app).unwrap());
        let written = |paths: &DesktopPaths| {
            [&paths.player_settings_file, &paths.settings_file]
                .iter()
                .filter_map(|file| fs::read_to_string(file).ok())
                .collect::<String>()
        };
        assert!(written(&paths).contains("Locked") && !written(&paths).contains("open sesame"));
        let mut fresh = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        AppSettingsStore::load(paths.clone()).apply_to_shell_app(&mut fresh);
        assert_eq!(fresh.host_config.server_name, "Locked");
        assert!(fresh.host_config.password.is_empty(), "the next run starts with no password");

        fs::write(&paths.player_settings_file, br#"{"profileName":"Amber","nativeSettingsVersion":2,"serverPasswords":{"s1":"hunter2"}}"#).unwrap();
        let mut legacy = AppSettingsStore::load(paths.clone());
        assert_eq!(legacy.player.profile_name, "Amber");
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        legacy.apply_to_shell_app(&mut app);
        app.host_config.server_name = "Changed".into();
        assert!(legacy.capture_from_shell_app(&app).unwrap());
        assert!(!written(&paths).contains("hunter2") && !written(&paths).contains("serverPasswords"));
    }

    #[test]
    fn a_profile_keeps_its_2005_career_and_drops_one_of_another_shape() {
        let mut kept: PersistedPlayerSettings =
            serde_json::from_value(serde_json::json!({"swbf2Career": {"medals": [1, 2, 3, 4, 5, 6, 7, 8, 9]}})).unwrap();
        kept.swbf2_career.as_mut().unwrap().add([1, 0, 0, 0, 0, 0, 0, 0, 255]);
        let back = serde_json::to_value(&kept).unwrap();
        assert_eq!((back["swbf2Career"]["medals"][0].as_u64(), back["swbf2Career"]["medals"][8].as_u64()), (Some(2), Some(264)));
        let odd: PersistedPlayerSettings =
            serde_json::from_value(serde_json::json!({"swbf2Career": "lots", "profileName": "Amber"})).unwrap();
        assert_eq!((odd.swbf2_career, odd.profile_name.as_str()), (None, "Amber"));
        assert!(serde_json::to_value(PersistedPlayerSettings::default()).unwrap().get("swbf2Career").is_none());
    }

    #[test]
    fn one_odd_career_number_keeps_the_rest_of_the_career() {
        let career = |medals: serde_json::Value| {
            serde_json::from_value::<PersistedPlayerSettings>(serde_json::json!({"swbf2Career": {"medals": medals}}))
                .unwrap().swbf2_career.map(|c| c.medals)
        };
        // Too large, a fraction, not a number, below zero, one too many.
        assert_eq!(career(serde_json::json!([70000, 2.5, "x", -4, 5, 6, 7, 8, 9, 10])), Some([u16::MAX, 2, 0, 0, 5, 6, 7, 8, 9]));
        assert_eq!(career(serde_json::json!([3])), Some([3, 0, 0, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn the_career_waits_for_the_local_player_and_tries_a_failed_save_again() {
        let mut career = None;
        let mut record = CareerRecord::default();
        let mut saves = 0;
        // No local row yet, then one without medals: nothing added, nothing sealed.
        record.step(None, &mut career, |_| -> Result<(), &str> { saves += 1; Ok(()) });
        record.step(Some([0; 9]), &mut career, |_| -> Result<(), &str> { saves += 1; Ok(()) });
        assert_eq!((record, career, saves), (CareerRecord::Pending, None, 0));
        // The medals arrive; one write fails and is tried again later; the medals count once.
        let won = [1, 0, 0, 0, 0, 0, 0, 0, 2];
        let mut fail = true;
        for _ in 0..u32::from(CAREER_SAVE_RETRY_FRAMES) + 2 {
            record.step(Some(won), &mut career, |_| {
                saves += 1;
                if std::mem::take(&mut fail) { Err("disk full") } else { Ok(()) }
            });
        }
        assert_eq!((record, career.map(|c| c.medals), saves), (CareerRecord::Saved, Some([1, 0, 0, 0, 0, 0, 0, 0, 2]), 2));
    }

    /// docs/invariants.md rule 9: starting and quitting without a change writes nothing, even for a
    /// file an older build wrote (its migrations apply in memory); the next change saves all of it.
    #[test]
    fn a_launch_without_changes_leaves_the_player_file_untouched_until_an_edit() {
        let paths = test_paths();
        let mut old = PersistedPlayerSettings {
            native_settings_version: 1,
            profile_name: "Amber".into(),
            ..PersistedPlayerSettings::default()
        };
        old.values.insert("performancePreset".into(), Value::from("minimum"));
        old.values.insert("viewDistance".into(), Value::from("original"));
        let mut record = serde_json::to_value(old).unwrap();
        record["futureKey"] = serde_json::json!([3, 1]);
        // Unusual spacing shows any rewrite, even one that keeps the same values.
        let bytes = (serde_json::to_string(&record).unwrap().replace(',', ",  ") + "\n\n").into_bytes();
        fs::write(&paths.player_settings_file, &bytes).unwrap();
        let before = fs::metadata(&paths.player_settings_file).unwrap().modified().unwrap();
        let mut store = AppSettingsStore::load(paths.clone());
        assert_eq!(store.interface.get_string("viewDistance"), "short", "the migration applies in memory");
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        store.apply_to_shell_app(&mut app);
        assert!(!store.capture_from_shell_app(&app).unwrap(), "nothing changed");
        assert_eq!(fs::read(&paths.player_settings_file).unwrap(), bytes);
        assert_eq!(fs::metadata(&paths.player_settings_file).unwrap().modified().unwrap(), before);
        assert!(!paths.settings_file.exists(), "no desktop settings file appears");

        app.profile.name = "Birch".into();
        assert!(store.capture_from_shell_app(&app).unwrap());
        let saved: Value = serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        assert_eq!(saved["profileName"], "Birch");
        assert_ne!(saved["values"]["viewDistance"], "original", "the change saves the migrated record");
        assert_eq!(saved["nativeSettingsVersion"], NATIVE_SETTINGS_VERSION);
        assert_eq!(AppSettingsStore::load(paths.clone()).interface.get_string("viewDistance"), "short");
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn settings_switched_by_a_key_in_a_battle_are_there_after_a_restart() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.keep_toggle("flightFirstPerson", true);
        store.keep_toggle("showStats", false);
        let again = AppSettingsStore::load(paths);
        assert!(again.interface.get_bool("flightFirstPerson"));
        assert!(!again.interface.get_bool("showStats"));
    }

    #[test]
    fn unknown_top_level_keys_survive_setting_saves() {
        let paths = test_paths();
        let initial = serde_json::json!({
            "profileName": "Amber",
            "nativeSettingsVersion": NATIVE_SETTINGS_VERSION,
            "futureList": [3, 1],
            "futureSection": {"mode": "beta", "enabled": true},
            "olderFlag": "kept",
            "futureNull": null,
            "serverPasswords": {"s1": "hunter2"}
        });
        fs::write(
            &paths.player_settings_file,
            serde_json::to_vec_pretty(&initial).unwrap(),
        )
        .unwrap();

        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        store.apply_to_shell_app(&mut app);
        app.profile.name = "Birch".into();
        app.settings.invert_y = true;
        assert!(store.capture_from_shell_app(&app).unwrap());

        let after_shell: Value =
            serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        assert_eq!(after_shell["profileName"], "Birch");
        assert_eq!(after_shell["futureList"], serde_json::json!([3, 1]));
        assert_eq!(
            after_shell["futureSection"],
            serde_json::json!({"mode": "beta", "enabled": true})
        );
        assert_eq!(after_shell["olderFlag"], "kept");
        assert_eq!(after_shell["futureNull"], Value::Null);
        assert!(after_shell.get("serverPasswords").is_none());

        let mut page = store.interface.clone();
        page.set("viewDistance", "far");
        assert!(store
            .capture_from_interface_settings(&page, &mut app)
            .unwrap());

        let mut reloaded = AppSettingsStore::load(paths.clone());
        assert_eq!(reloaded.player.profile_name, "Birch");
        assert_eq!(reloaded.interface.get_string("viewDistance"), "far");
        assert_eq!(
            reloaded.player.extra.get("futureList"),
            Some(&serde_json::json!([3, 1]))
        );
        assert_eq!(
            reloaded.player.extra.get("futureSection"),
            Some(&serde_json::json!({"mode": "beta", "enabled": true}))
        );
        assert_eq!(
            reloaded.player.extra.get("olderFlag"),
            Some(&Value::from("kept"))
        );
        assert_eq!(reloaded.player.extra.get("futureNull"), Some(&Value::Null));
        assert!(!reloaded.player.extra.contains_key("serverPasswords"));

        reloaded.save_player().unwrap();
        let after_reload_save: Value =
            serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        assert_eq!(after_reload_save["futureList"], serde_json::json!([3, 1]));
        assert_eq!(
            after_reload_save["futureSection"],
            serde_json::json!({"mode": "beta", "enabled": true})
        );
        assert_eq!(after_reload_save["olderFlag"], "kept");
        assert_eq!(after_reload_save["futureNull"], Value::Null);
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn the_view_on_foot_is_there_after_a_restart() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.player.ground_first_person = Some(true);
        store.save_player().unwrap();
        assert_eq!(AppSettingsStore::load(paths.clone()).player.ground_first_person, Some(true));
        // One of another shape is dropped alone: the rest of the profile stays.
        let mut saved: Value = serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        saved["groundFirstPerson"] = "yes".into();
        saved["swbf2HoldToBlock"] = true.into();
        fs::write(&paths.player_settings_file, saved.to_string()).unwrap();
        let player = AppSettingsStore::load(paths).player;
        assert_eq!((player.ground_first_person, player.swbf2_hold_to_block), (None, Some(true)));
    }

    #[test]
    fn profile_extension_keys_survive_or_get_the_original_file_backup() {
        let paths = test_paths();
        let bytes = br#"{"profileName":"Amber","nativeSettingsVersion":2,"iaRandom":true,"iaPlaylist":[{"family":"swbf1","map":"moss","era":"cw","mode":"conquest"}],"extra":{"$serde_json::private::RawValue":7}}"#;
        fs::write(&paths.player_settings_file, bytes).unwrap();
        let mut store = AppSettingsStore::load(paths.clone());
        let backup = paths.user_data.join("player-settings.json.bak");
        store.save_player().unwrap();
        let reopened = AppSettingsStore::load(paths.clone());
        if bfe_storage::settings_json::from_slice(bytes).is_ok() {
            assert_eq!(reopened.player.profile_name, "Amber");
            assert_eq!(reopened.player.ia_playlist[0].map, "moss");
            assert!(reopened.player.ia_random);
            assert!(!backup.exists());
        } else {
            assert_eq!(fs::read(backup).unwrap(), bytes);
            assert_eq!(reopened.player.profile_name, default_profile_name());
            assert!(reopened.player.ia_playlist.is_empty());
        }
        fs::remove_dir_all(paths.user_data).unwrap();
    }

    #[test]
    fn online_preferences_survive_restarts_and_reset_without_touching_old_profiles() {
        let paths = test_paths();
        let old = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        fs::write(&paths.player_settings_file, old).unwrap();
        let mut store = AppSettingsStore::load(paths.clone());
        assert_eq!(store.interface.get_string("serverBrowserPrivacy"), "standard");
        assert!(!store.interface.get_bool("alwaysUseRelay"));
        assert_eq!(fs::read(&paths.player_settings_file).unwrap(), old);

        store.interface.set("serverBrowserPrivacy", "private");
        store.interface.set("alwaysUseRelay", true);
        store.save_player().unwrap();
        let mut reopened = AppSettingsStore::load(paths.clone());
        assert_eq!(reopened.interface.get_string("serverBrowserPrivacy"), "private");
        assert!(reopened.interface.get_bool("alwaysUseRelay"));
        assert_eq!(reopened.interface.get_string("shadows"), "medium");
        reopened.interface.set("frameLimit", "60");
        reopened.save_player().unwrap();
        let mut edited = AppSettingsStore::load(paths.clone());
        assert_eq!(edited.interface.get_string("serverBrowserPrivacy"), "private");
        assert!(edited.interface.get_bool("alwaysUseRelay"));
        edited.interface.reset_keys(["serverBrowserPrivacy", "alwaysUseRelay"]);
        edited.save_player().unwrap();
        for key in ["serverBrowserPrivacy", "alwaysUseRelay"] {
            assert!(!edited.player.values.contains_key(key));
            assert!(!edited.player.pause_kv.contains_key(key));
        }
        for bad in [serde_json::json!("unknown"), Value::Null] {
            let profile = serde_json::json!({"values":{"serverBrowserPrivacy":bad}});
            let interface = InterfaceSettings::from_json_str(&profile.to_string());
            assert_eq!(interface.get_string("serverBrowserPrivacy"), "disabled");
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn mod_sound_is_opt_in_and_independent_of_the_library_mix() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let context = |store: &AppSettingsStore| crate::app::mods_manager::context_for(store, None, [true, true]);
        assert!(!context(&store).enhanced_sound);
        store.interface.set("enhanceModAudio", true);
        store.save_player().unwrap();
        let mut saved = AppSettingsStore::load(paths.clone());
        assert!(context(&saved).enhanced_sound);
        saved.desktop.enhanced_sound = Some(false);
        assert!(!context(&saved).enhanced_sound);
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn audio_language_survives_upgrading_a_partial_profile_and_resets_in_pause() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        fs::write(&paths.player_settings_file, br#"{"complete":false,"values":{"shadows":"medium"}}"#).unwrap();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut page = store.interface.clone();
        assert_eq!(page.get_string("audioLanguage"), "");
        page.set("audioLanguage", "de");
        page.set("audioLanguage2004", "es");
        assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
        let mut reopened = AppSettingsStore::load(paths.clone());
        assert_eq!(reopened.player.pause_kv["audioLanguage"], "de");
        reopened.interface.set("frameLimit", "60");
        reopened.save_player().unwrap();

        let mut saved = AppSettingsStore::load(paths.clone());
        assert_eq!(saved.audio_language(bfe_family::GameFamily::Swbf2), "de");
        assert_eq!(saved.audio_language(bfe_family::GameFamily::Swbf1), "es");
        assert_eq!(saved.interface.get_string("shadows"), "medium");
        saved.interface.reset_keys(["audioLanguage"]);
        saved.save_player().unwrap();
        assert!(!saved.player.values.contains_key("audioLanguage"));
        assert!(!saved.player.pause_kv.contains_key("audioLanguage"));
        let mut reset = AppSettingsStore::load(paths.clone());
        assert_eq!(reset.audio_language(bfe_family::GameFamily::Swbf2), "");
        assert_eq!(reset.player.pause_kv["audioLanguage2004"], "es");
        reset.interface.reset_keys(["audioLanguage2004"]);
        reset.save_player().unwrap();
        assert!(!reset.player.pause_kv.contains_key("audioLanguage2004"));
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn fullscreen_uses_the_desktop_until_chosen_and_preserves_both_explicit_modes() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let legacy = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        for chosen in [true, false] {
            fs::write(&paths.player_settings_file, legacy).unwrap();
            let mut store = AppSettingsStore::load(paths.clone());
            store.interface.fullscreen_default = chosen;
            assert_eq!(store.interface.get_bool("fullscreen"), chosen);
            assert_eq!(fs::read(&paths.player_settings_file).unwrap(), legacy);
            assert!(!store.interface.to_desktop_snapshot().values.contains_key("fullscreen"));
            store.interface.override_value("fullscreen", !chosen);
            let mut page = store.interface.clone();
            page.set("fullscreen", chosen);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let mut saved = AppSettingsStore::load(paths.clone());
            saved.interface.fullscreen_default = !chosen;
            assert_eq!(saved.interface.get_bool("fullscreen"), chosen);
            assert_eq!(saved.player.values["fullscreen"], chosen);
            assert_eq!(saved.player.pause_kv["fullscreen"], chosen.to_string());
            assert_eq!(saved.interface.get_string("shadows"), "medium");

            // A launcher or compositor override alone must never rewrite the preference.
            saved.interface.override_value("fullscreen", !chosen);
            saved.interface.set("frameLimit", "60");
            saved.save_player().unwrap();
            assert_eq!(saved.player.values["fullscreen"], chosen);
            let mut page = saved.interface.clone();
            page.set("fullscreen", chosen);
            assert!(saved.capture_from_interface_settings(&page, &mut app).unwrap());
            assert_eq!(saved.interface.get_bool("fullscreen"), chosen);
            bfe_interface::options::reset_page("video", &mut page);
            assert!(saved.capture_from_interface_settings(&page, &mut app).unwrap());
            assert_eq!(saved.interface.get_bool("fullscreen"), !chosen);
            assert!(!saved.player.values.contains_key("fullscreen"));
            assert!(!saved.player.pause_kv.contains_key("fullscreen"));
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn picture_controls_round_trip_and_reset_in_saved_and_pause_settings() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let mut store = AppSettingsStore::load(paths.clone());
        let mut page = store.interface.clone();
        page.set("brightness", 1.09);
        page.set("contrast", 0.86);
        assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
        let mut reopened = AppSettingsStore::load(paths.clone());
        assert_eq!(reopened.interface.get_f64("brightness"), 1.09);
        assert_eq!(reopened.interface.get_f64("contrast"), 0.86);
        reopened.interface.reset_keys(["brightness", "contrast"]);
        reopened.save_player().unwrap();
        let saved = AppSettingsStore::load(paths.clone());
        for key in ["brightness", "contrast"] {
            assert_eq!(saved.interface.get_f64(key), 1.);
            assert!(!saved.player.values.contains_key(key));
            assert!(!saved.player.pause_kv.contains_key(key));
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn disabling_and_enabling_hints_between_draws_still_requests_one_reset() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let mut page = store.interface.clone();
        assert!(!store.take_hint_reset());
        for on in [false, true] {
            page.set("gameplayTips", on);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
        }
        assert!(store.interface.get_bool("gameplayTips"));
        assert!(store.take_hint_reset());
        assert!(!store.take_hint_reset());
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    // From a pause menu page, over a profile an older build saved: OFF and ON both outlive a restart
    // and a later edit of something else.
    #[test]
    fn gameplay_tooltips_survive_restarts_and_leave_an_old_profile_alone_until_changed() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let old = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        fs::write(&paths.player_settings_file, old).unwrap();
        assert!(AppSettingsStore::load(paths.clone()).interface.get_bool("gameplayTips"));
        assert_eq!(fs::read(&paths.player_settings_file).unwrap(), old);
        for on in [false, true, false] {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut page = store.interface.clone();
            page.set("gameplayTips", on);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let mut reopened = AppSettingsStore::load(paths.clone());
            assert_eq!(reopened.interface.get_bool("gameplayTips"), on);
            reopened.interface.set("frameLimit", if on { "60" } else { "120" });
            reopened.save_player().unwrap();
            let saved = AppSettingsStore::load(paths.clone());
            assert_eq!(saved.interface.get_bool("gameplayTips"), on);
            assert_eq!(saved.interface.get_string("shadows"), "medium");
            assert_eq!(saved.player.values.contains_key("gameplayTips"), !on);
            assert_eq!(saved.player.pause_kv.contains_key("gameplayTips"), !on);
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    // From a pause menu page, over a profile an older build saved: "own" and "all" both outlive a
    // restart and a later edit of something else.
    #[test]
    fn kill_feed_survives_restarts_and_leaves_an_old_profile_alone_until_changed() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let old = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        fs::write(&paths.player_settings_file, old).unwrap();
        assert_eq!(AppSettingsStore::load(paths.clone()).interface.get_string("killFeed"), "all");
        assert_eq!(fs::read(&paths.player_settings_file).unwrap(), old);
        for mode in ["own", "all", "own"] {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut page = store.interface.clone();
            page.set("killFeed", mode);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let mut reopened = AppSettingsStore::load(paths.clone());
            assert_eq!(reopened.interface.get_string("killFeed"), mode);
            reopened.interface.set("frameLimit", if mode == "all" { "60" } else { "120" });
            reopened.save_player().unwrap();
            let saved = AppSettingsStore::load(paths.clone());
            assert_eq!(saved.interface.get_string("killFeed"), mode);
            assert_eq!(saved.interface.get_string("shadows"), "medium");
            assert_eq!(saved.player.values.contains_key("killFeed"), mode == "own");
            assert_eq!(saved.player.pause_kv.contains_key("killFeed"), mode == "own");
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn chat_duration_survives_restarts_and_leaves_an_old_profile_alone_until_changed() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let old = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        fs::write(&paths.player_settings_file, old).unwrap();
        assert_eq!(AppSettingsStore::load(paths.clone()).interface.get_string("chatDuration"), "standard");
        assert_eq!(fs::read(&paths.player_settings_file).unwrap(), old);
        for value in ["long", "standard", "long"] {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut page = store.interface.clone();
            page.set("chatDuration", value);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let saved = AppSettingsStore::load(paths.clone());
            assert_eq!(saved.interface.get_string("chatDuration"), value);
            assert_eq!(saved.interface.get_string("shadows"), "medium");
            assert_eq!(saved.player.values.contains_key("chatDuration"), value == "long");
            assert_eq!(saved.player.pause_kv.contains_key("chatDuration"), value == "long");
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn the_on_foot_camera_is_saved_and_its_default_leaves_nothing_behind() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        assert_eq!(AppSettingsStore::load(paths.clone()).interface.get_string("footCamera"), "enhanced");
        for value in ["classic", "enhanced", "classic"] {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut page = store.interface.clone();
            page.set("footCamera", value);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let saved = AppSettingsStore::load(paths.clone());
            assert_eq!(saved.interface.get_string("footCamera"), value);
            assert_eq!(saved.player.values.contains_key("footCamera"), value == "classic");
            assert_eq!(saved.player.pause_kv.contains_key("footCamera"), value == "classic");
        }
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn renderer_survives_restarts_and_later_profile_edits_until_reset() {
        let paths = test_paths();
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        let old = br#"{"complete":false,"values":{"shadows":"medium"}}"#;
        fs::write(&paths.player_settings_file, old).unwrap();
        let mut round_trip = |renderer: &str| {
            let mut store = AppSettingsStore::load(paths.clone());
            let mut page = store.interface.clone();
            page.set("renderer", renderer);
            page.set("vrHudScale", 1.1);
            assert!(store.capture_from_interface_settings(&page, &mut app).unwrap());
            let mut reopened = AppSettingsStore::load(paths.clone());
            assert_eq!(reopened.interface.get_string("renderer"), renderer);
            assert_eq!(reopened.interface.get_f64("vrHudScale"), 1.1);
            assert_eq!(reopened.interface.get_string("shadows"), "medium");
            assert_eq!(reopened.player.pause_kv["renderer"], renderer);
            reopened.interface.set("frameLimit", "60");
            reopened.save_player().unwrap();
            let mut saved = AppSettingsStore::load(paths.clone());
            assert_eq!(saved.interface.get_string("renderer"), renderer);
            assert_eq!(saved.interface.get_f64("vrHudScale"), 1.1);
            saved.interface.set("renderer", "opengl");
            saved.interface.set("vrHudScale", 1.);
            saved.save_player().unwrap();
            assert!(!saved.player.values.contains_key("renderer"));
            assert!(!saved.player.pause_kv.contains_key("renderer"));
            assert!(!saved.player.values.contains_key("vrHudScale"));
            assert!(!saved.player.pause_kv.contains_key("vrHudScale"));
        };
        round_trip("modern");
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        round_trip("openxr");
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn first_run_gpu_choice_matches_browser_and_keeps_saved_settings() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.adopt_gpu_preset("Intel(R) HD Graphics 3000", "Intel", None).unwrap();
        assert_eq!(store.interface.get_string("performancePreset"), "minimum");
        store.interface.set("performancePreset", "quality");
        store.player.shell = PersistedPlayerSettings::extract_shell_from_interface(&store.interface, &store.player.shell);
        store.save_player().unwrap();
        let mut saved = AppSettingsStore::load(paths.clone());
        saved.adopt_gpu_preset("Intel(R) HD Graphics 3000", "Intel", None).unwrap();
        assert_eq!(saved.interface.get_string("performancePreset"), "quality");
        fs::remove_dir_all(&paths.user_data_dir).unwrap();
        let mut fresh = AppSettingsStore::load(paths.clone());
        fresh.adopt_gpu_preset("AMD Radeon R5 Graphics (radeonsi, kabini)", "AMD", None).unwrap();
        let record: Value = serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        assert_eq!(record["values"]["performancePreset"], "custom");
        assert_eq!(record["values"]["renderScale"], 1.);
        let mut reloaded = AppSettingsStore::load(paths.clone());
        reloaded.adopt_gpu_preset("Intel(R) HD Graphics 3000", "Intel", Some(9.)).unwrap();
        assert_eq!(reloaded.interface.get_string("performancePreset"), "custom");
        for name in ["AMD Radeon R5 Graphics (radeonsi, kabini)", "Intel(R) HD Graphics 4000", "llvmpipe (Intel(R) HD Graphics 3000)"] {
            assert!(!bfe_interface::settings::classify_gpu(name, "").is_old_intel, "{name}");
        }
        assert!(bfe_interface::settings::classify_gpu("Mesa Intel(R) HD Graphics 2000 (SNB GT1)", "").is_old_intel);
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn first_run_preset_follows_the_measured_fill_rate() {
        assert_eq!(super::measured_preset(0.063), None);
        assert_eq!(super::measured_preset(1.66), Some("performance"));
        assert_eq!(super::measured_preset(4.0), Some("minimum"));
        assert_eq!(super::measured_preset(f64::NAN), None);
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.adopt_gpu_preset("llvmpipe (LLVM 20.1.2, 256 bits)", "Mesa", Some(0.1)).unwrap();
        assert_eq!(store.interface.get_string("performancePreset"), "minimum");
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn a_first_start_on_an_apple_gpu_keeps_sixty_frames_under_linux_too() {
        for (renderer, vendor, fill, expected) in [
            ("Apple M1 (G13G B1)", "Asahi", None, "60"),
            ("AGX G13G", "Asahi", None, "60"),
            ("Apple M2 Pro", "Apple", None, "60"),
            // A measured slow fill rate picks its preset instead, as on any GPU.
            ("Apple M1 (G13G B1)", "Asahi", Some(1.66), "30"),
            ("AMD Radeon 890M Graphics (radeonsi, gfx1150)", "AMD", None, if cfg!(target_os = "macos") { "60" } else { "0" }),
        ] {
            let paths = test_paths();
            let mut store = AppSettingsStore::load(paths.clone());
            store.adopt_gpu_preset(renderer, vendor, fill).unwrap();
            assert_eq!(store.interface.get_string("dynamicResolution"), expected, "{renderer} {fill:?}");
            fs::remove_dir_all(paths.user_data_dir).unwrap();
        }
    }

    #[test]
    fn minimum_players_get_the_short_view_and_hand_set_distances_stay() {
        for (preset, saved, expected) in [("minimum", "original", "short"), ("custom", "original", "original"), ("minimum", "far", "far"), ("balanced", "original", "original")] {
            let paths = test_paths();
            let mut old = PersistedPlayerSettings::default();
            old.native_settings_version = 1;
            old.values.insert("performancePreset".into(), Value::from(preset));
            old.values.insert("viewDistance".into(), Value::from(saved));
            fs::write(&paths.player_settings_file, serde_json::to_vec(&old).unwrap()).unwrap();
            let store = AppSettingsStore::load(paths.clone());
            assert_eq!(store.interface.get_string("viewDistance"), expected, "{preset} {saved}");
            // The menus use the new default immediately. Only an edit writes it.
            let written: Value = serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
            assert_eq!(written["values"]["viewDistance"], saved);
            fs::remove_dir_all(paths.user_data_dir).unwrap();
        }
    }

    #[test]
    fn native_mouse_default_is_the_neutral_browser_slider_value() {
        let player = PersistedPlayerSettings::default();
        assert_eq!(player.shell.mouse_sensitivity, 5.);
        assert_eq!(player.values["mouseSensitivity"], 5.);
        let mut interface = InterfaceSettings::new();
        PersistedPlayerSettings::apply_shell_to_interface(&player.shell, &mut interface);
        assert_eq!(interface.mouse_scale(), 1.);
    }

    #[test]
    fn old_native_mouse_default_migrates_once_without_losing_preferences() {
        for shell_only in [false, true] {
            let paths = test_paths();
            let mut old = PersistedPlayerSettings::default();
            old.shell.mouse_sensitivity = 0.5;
            old.shell.invert_y = true;
            old.profile_name = "SCOUT".into();
            old.sync_from_shell();
            let mut record = serde_json::to_value(old).unwrap();
            record["values"]["spawnScreenView"] = Value::from("classic");
            record["values"]["scoreboardView"] = Value::from("page");
            record
                .as_object_mut()
                .unwrap()
                .remove("nativeSettingsVersion");
            if shell_only {
                record.as_object_mut().unwrap().remove("values");
            }
            fs::write(
                &paths.player_settings_file,
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let mut store = AppSettingsStore::load(paths.clone());
            assert_eq!(store.interface.mouse_scale(), 1.);
            assert_eq!(store.player.shell.mouse_sensitivity, 5.);
            assert_eq!(store.player.profile_name, "SCOUT");
            if !shell_only {
                assert_eq!(store.interface.get_string("spawnScreenView"), "classic");
                assert_eq!(store.interface.get_string("scoreboardView"), "page");
            }
            assert!(store.player.shell.invert_y);
            assert_eq!(store.player.pause_kv["mouseSensitivity"], "5.00");
            let saved: Value =
                serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
            assert_eq!(saved, record);
            // A subsequent intentional minimum slider value must survive reload.
            store.player.shell.mouse_sensitivity = 0.5;
            store.save_player().unwrap();
            let reloaded = AppSettingsStore::load(paths.clone());
            assert_eq!(reloaded.player.shell.mouse_sensitivity, 0.5);
            fs::remove_dir_all(paths.user_data).unwrap();
        }
    }

    #[test]
    fn browser_records_preserve_sensitivity_profile_and_binding_overrides() {
        for sensitivity in [0.1, 0.2, 0.5, 3.2, 5.] {
            let paths = test_paths();
            let record = serde_json::json!({"complete": true, "values": {
                "mouseSensitivity": sensitivity, "playerName": "PILOT", "masterVolume": 0.3,
                "keyBindings": {"presses.jump": ["KeyJ"]}
            }});
            fs::write(
                &paths.player_settings_file,
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let mut store = AppSettingsStore::load(paths.clone());
            assert_eq!(store.interface.get_f64("mouseSensitivity"), sensitivity);
            assert_eq!(store.player.profile_name, "PILOT");
            assert_eq!(store.interface.get_f64("masterVolume"), 0.3);
            assert_eq!(
                store.interface.get_bindings_ref("keyBindings").unwrap()["presses.jump"],
                ["KeyJ"]
            );
            store.save_player().unwrap();
            // Earlier releases read only complete/values from the same file.
            let saved: Value =
                serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
            assert!(
                (saved["values"]["mouseSensitivity"].as_f64().unwrap() - sensitivity).abs() < 1e-6
            );
            assert_eq!(saved["values"]["playerName"], "PILOT");
            fs::remove_dir_all(paths.user_data).unwrap();
        }
    }

    #[test]
    fn low_mouse_sensitivity_0_1_persists_cleanly_through_app_settings_store() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        store.apply_to_shell_app(&mut app);

        let mut edited = store.interface.clone();
        edited.set("mouseSensitivity", 0.1);
        assert!(store.capture_from_interface_settings(&edited, &mut app).unwrap());
        assert_eq!(store.interface.get_f64("mouseSensitivity"), 0.1);
        assert_eq!(store.player.shell.mouse_sensitivity, 0.1_f32);
        assert_eq!(store.player.pause_kv["mouseSensitivity"], "0.10");
        let mut projection = InterfaceSettings::new();
        PersistedPlayerSettings::apply_shell_to_interface(&store.player.shell, &mut projection);
        assert_eq!(projection.get_f64("mouseSensitivity"), 0.1);
        let mut custom = store.player.shell.clone();
        projection.set("mouseSensitivity", 3.75872);
        custom.mouse_sensitivity = 3.75872;
        PersistedPlayerSettings::apply_shell_to_interface(&custom, &mut projection);
        assert_eq!(projection.get_f64("mouseSensitivity"), 3.75872);
        // Re-capturing the unchanged 0.1 interface store must not report a spurious f32 drift diff.
        assert!(!store.capture_from_interface_settings(&edited, &mut app).unwrap());

        let saved: Value =
            serde_json::from_slice(&fs::read(&paths.player_settings_file).unwrap()).unwrap();
        assert_eq!(saved["values"]["mouseSensitivity"].as_f64(), Some(0.1));
        assert_eq!(saved["pauseKv"]["mouseSensitivity"], "0.10");

        let reloaded = AppSettingsStore::load(paths.clone());
        assert_eq!(reloaded.interface.get_f64("mouseSensitivity"), 0.1);
        assert_eq!(reloaded.player.shell.mouse_sensitivity, 0.1_f32);
        assert_eq!(reloaded.player.pause_kv["mouseSensitivity"], "0.10");
        let expected_scale = 2.0_f64.powf((0.5 - 5.0) / 5.0) * (0.1 / 0.5);
        assert!((reloaded.interface.mouse_scale() - expected_scale).abs() < 1e-12);
        fs::remove_dir_all(paths.user_data).unwrap();
    }

    /// Verifies that `AppSettingsStore` persists and reloads `bfe_interface::Settings`,
    /// `ShellSettings`, and `pause_kv` across a round-trip to `player-settings.json`.
    #[test]
    fn wording_explicit_default_spelling_survives_restart_without_renaming_the_player() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        store.apply_to_shell_app(&mut app);
        app.profile.begin_edit("");
        app.profile.draft = "PLAYER 1".into();
        app.profile.submit();
        assert!(store.capture_from_shell_app(&app).unwrap());
        let mut reopened = AppSettingsStore::load(paths.clone());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        reopened.apply_to_shell_app(&mut app);
        assert!(app.profile.typed_default_name);
        assert_eq!(app.profile.name, "PLAYER 1");
        assert!(!app.profile.has_profile());
        assert!(!reopened.capture_from_shell_app(&app).unwrap());
        app.profile.delete_profile();
        assert!(reopened.capture_from_shell_app(&app).unwrap());
        assert_eq!(reopened.player.profile_name, "PLAYER 1");
        fs::remove_dir_all(paths.user_data_dir).unwrap();
    }

    #[test]
    fn round_trip_persisted_player_settings() {
        let paths = test_paths();
        let dir = paths.user_data.clone();
        let mut store = AppSettingsStore::load(paths.clone());
        store.player.profile_name = "Commander Cody".to_string();
        store.player.privacy_notice_accepted = true;
        store.player.shell.master_volume = 0.6;
        store.player.shell.invert_y = true;
        store.player.sync_from_shell();
        store.interface.set("spawnScreenView", "classic");
        store.interface.set("scoreboardView", "page");
        store.save_player().expect("save player settings");

        // Each offer answer must survive the atomic store's read/patch/write,
        // otherwise a fresh client shows the question again on every launch.
        for detail in ["off", "game", "full"] {
            store
                .desktop
                .presence
                .get_or_insert_with(Default::default)
                .discord = Some(detail.into());
            store.desktop.discord_presence = detail != "off";
            store.save_desktop().expect("save presence choice");
            let saved = AppSettingsStore::load(paths.clone());
            assert_eq!(
                saved.desktop.presence.unwrap().discord.as_deref(),
                Some(detail)
            );
            assert_eq!(saved.desktop.discord_presence, detail != "off");
        }

        // NOT NOW on the Steam offer must also survive a relaunch.
        store.desktop.steam.get_or_insert_with(Default::default).declined = Some(true);
        store.save_desktop().expect("save steam answer");
        let saved = AppSettingsStore::load(paths.clone());
        assert_eq!(saved.desktop.steam.and_then(|s| s.declined), Some(true));

        let reloaded = AppSettingsStore::load(paths);
        assert_eq!(reloaded.interface.get_string("spawnScreenView"), "classic");
        assert_eq!(reloaded.interface.get_string("scoreboardView"), "page");
        assert_eq!(reloaded.player.profile_name, "Commander Cody");
        assert!(reloaded.player.privacy_notice_accepted);
        assert!((reloaded.player.shell.master_volume - 0.6).abs() < 1e-5);
        assert!(reloaded.player.shell.invert_y);
        assert!((reloaded.interface.get_f64("masterVolume") - 0.6).abs() < 1e-5);
        assert!(reloaded.interface.get_bool("invertMouse"));
        assert_eq!(
            reloaded
                .player
                .pause_kv
                .get("masterVolume")
                .map(String::as_str),
            Some("60")
        );
        assert_eq!(
            reloaded.player.pause_kv.get("invertY").map(String::as_str),
            Some("true")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_desktop_preserves_swbf2_extensions_and_persists_explicit_clear() {
        let paths = test_paths();
        let initial = serde_json::json!({
            "gameDir": "/games/bf1",
            "games": {
                "swbf2": {
                    "gameDir": "/keep",
                    "preparations": {
                        "/a": {
                            "gameDir": "/g",
                            "addOns": [],
                            "updatedAt": "2026-01-01T00:00:00Z",
                            "extension": ["keep"]
                        },
                        "future-record": "keep-as-is"
                    }
                }
            }
        });
        fs::write(
            &paths.settings_file,
            serde_json::to_string_pretty(&initial).unwrap(),
        )
        .unwrap();

        // 1. Ordinary 2004 startup save must NOT strip extensions or non-record entries under games.swbf2.
        let mut store = AppSettingsStore::load(paths.clone());
        store.desktop.found_content_dir = Some("/found".to_string());
        store.save_desktop().unwrap();
        let after_2004_save: Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings_file).unwrap()).unwrap();
        assert_eq!(
            after_2004_save["games"]["swbf2"]["preparations"]["/a"]["extension"],
            serde_json::json!(["keep"]),
            "ordinary 2004 save_desktop stripped games.swbf2.preparations extension"
        );
        assert_eq!(
            after_2004_save["games"]["swbf2"]["preparations"]["future-record"],
            serde_json::json!("keep-as-is"),
            "ordinary 2004 save_desktop dropped games.swbf2.preparations future-record"
        );

        // 2. Explicitly clearing swbf2 gameDir and preparations in memory then calling save_desktop
        //    must actually clear them on disk rather than resurrecting "/keep".
        store
            .desktop
            .set_game_dir_for(bfe_family::GameFamily::Swbf2, None);
        store
            .desktop
            .set_preparations_for(bfe_family::GameFamily::Swbf2, BTreeMap::new());
        store.save_desktop().unwrap();
        let after_clear: Value =
            serde_json::from_str(&fs::read_to_string(&paths.settings_file).unwrap()).unwrap();
        assert!(
            after_clear.get("games").and_then(|g| g.get("swbf2")).is_none(),
            "clearing swbf2 then calling save_desktop resurrected old data: {after_clear}"
        );

        let _ = fs::remove_dir_all(&paths.user_data_dir);
    }

    #[test]
    fn restarting_saves_the_latest_renderer_and_reports_a_failed_write() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.enable_async_player_save();
        store.interface.set("renderer", "opengl");
        store.save_player().unwrap();
        store.interface.set("renderer", "modern");
        store.save_for_restart().unwrap();
        let saved = AppSettingsStore::load(paths.clone());
        assert_eq!(saved.interface.get_string("renderer"), "modern");
        // The current settings file cannot also be a directory.
        store.paths.player_settings_file.push("missing.json");
        assert!(store.save_for_restart().is_err());
        drop(store);
        let _ = fs::remove_dir_all(paths.user_data_dir);
    }

    #[test]
    fn async_player_save_coalesces_and_persists_cleanly() {
        let paths = test_paths();
        let mut store = AppSettingsStore::load(paths.clone());
        store.enable_async_player_save();
        for name in ["Alpha", "Bravo", "Charlie"] {
            store.player.profile_name = name.to_string();
            store.save_player().expect("queue async player save");
        }
        store.flush_player_saves();
        let reloaded = AppSettingsStore::load(paths.clone());
        assert_eq!(reloaded.player.profile_name, "Charlie");
        drop(store);
        let _ = fs::remove_dir_all(&paths.user_data_dir);
    }
}
