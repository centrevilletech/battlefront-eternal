//! Instant Action playlist and battle request rules (and
//! `MULTIPLAYER.md` lines 106-183).

use bfe_content_native::setup::BattleOptions;
use serde::{Deserialize, Serialize};

/// The original's mission queue limit (`ScriptCB_GetMaxMissionQueue`).
/// Mirrors `MAX_PLAYLIST`.
pub const MAX_PLAYLIST: usize = 64;

/// Valid era identifiers in Instant Action playlists (`"cw"`, `"gcw"`).
/// Mirrors `ERAS`.
pub const ERAS: [&str; 2] = ["cw", "gcw"];

/// Default game mode for 2004 content (`"conquest"`).
/// Mirrors the mode field in `MULTIPLAYER.md` ("Two games from day one").
pub use bfe_family::DEFAULT_MODE;

pub use bfe_family::GameFamily;

/// The shell's names for a [`GameFamily`].
pub trait GameFamilyExt {
    /// Display label in the Instant Action game picker (`src/shell/index.js`
    /// `gamePicker`).
    fn picker_label(self) -> &'static str;
}

impl GameFamilyExt for GameFamily {
    fn picker_label(self) -> &'static str {
        picker_label(self)
    }
}

/// Display label in the Instant Action game picker (`src/shell/index.js`
/// `gamePicker`).
pub const fn picker_label(family: GameFamily) -> &'static str {
    match family {
        GameFamily::Swbf1 => "BATTLEFRONT (2004)",
        GameFamily::Swbf2 => "BATTLEFRONT II (2005), PLANNED",
    }
}

/// One entry in an Instant Action or server playlist (`family`, `map`, `era`,
/// `mode`).
///
/// Mirrors the `{ map, era }` objects handled by `parseRotation` and
/// `formatRotation` in `src/launch.js` together with `family` and `mode` from
/// `MULTIPLAYER.md` (`swbf1/nab2:cw:conquest`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistEntry {
    /// Game family (`swbf1` or `swbf2`) that owns the map and mode rules.
    pub family: GameFamily,
    /// Lowercase map identifier (`"geo1"`, `"hot1"`, `"nab2"`, etc.).
    pub map: String,
    /// Optional era identifier (`Some("cw")` or `Some("gcw")`), or `None` when omitted.
    pub era: Option<String>,
    /// Lowercase game mode identifier (defaults to `"conquest"` for 2004 content).
    pub mode: String,
    /// Metadata set only in the multiplayer host editor. Older playlists have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<bfe_online::scenario::Scenario>,
}

impl PlaylistEntry {
    /// Creates an entry for `Swbf1` and `"conquest"`.
    pub fn new(map: impl Into<String>, era: Option<impl Into<String>>) -> Self {
        Self {
            family: GameFamily::Swbf1,
            scenario: None,
            map: map.into(),
            era: era.map(Into::into),
            mode: DEFAULT_MODE.to_string(),
        }
    }

    /// Creates an entry with an explicit [`GameFamily`] and `mode`.
    pub fn with_family_and_mode(
        family: GameFamily,
        map: impl Into<String>,
        era: Option<impl Into<String>>,
        mode: impl Into<String>,
    ) -> Self {
        let mode = mode.into();
        Self {
            family,
            scenario: None,
            map: map.into(),
            era: era.map(Into::into),
            mode: if mode.is_empty() {
                DEFAULT_MODE.to_string()
            } else {
                mode
            },
        }
    }

    /// Formats this entry in the full family-prefixed form used by server
    /// configs and `MULTIPLAYER.md`: `"swbf1/geo1:cw:conquest"` (or
    /// `"swbf1/geo1:conquest"` when `era` is `None`). A 2005 entry with no era
    /// keeps the empty era field (`"swbf2/tat2::eli"`), so the text reads back as
    /// the same entry.
    pub fn format_prefixed(&self) -> String {
        format_entry(self.family, &self.map, self.era.as_deref(), &self.mode)
    }
}

// The released spelling for both families, except that a 2005 entry with no
// era keeps its empty era field (the 2004 spelling reads its mode as an era).
fn format_entry(family: GameFamily, map: &str, era: Option<&str>, mode: &str) -> String {
    let era = era.unwrap_or("");
    if era.is_empty() && family != GameFamily::Swbf2 {
        format!("{family}/{map}:{mode}")
    } else {
        format!("{family}/{map}:{era}:{mode}")
    }
}

/// Instant Action playlist state carried across battles (`entries`, `round`,
/// `random`).
///
/// Mirrors the playlist state `{ entries, round, random }` in
/// (`readPlaylist`, `launchUrl`, `nextUrl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Playlist {
    /// Ordered or shuffled mission queue entries for the current lap (up to 64).
    pub entries: Vec<PlaylistEntry>,
    /// Zero-based index of the current battle within `entries`.
    pub round: usize,
    /// Whether `entries` should be reshuffled via [`shuffle`] each time `round` wraps to `0`.
    pub random: bool,
}

impl Playlist {
    /// Constructs a playlist from `entries`, wrapping `round` into
    /// `0..entries.len()` with Euclidean remainder (`((round % len) + len) % len`),
    /// matching `readPlaylist` and `battleUrl`.
    pub fn new(entries: Vec<PlaylistEntry>, round: isize, random: bool) -> Option<Self> {
        let entries: Vec<PlaylistEntry> = entries.into_iter().take(MAX_PLAYLIST).collect();
        if entries.is_empty() {
            return None;
        }
        let len = entries.len() as isize;
        let wrapped = (((round % len) + len) % len) as usize;
        Some(Self {
            entries,
            round: wrapped,
            random,
        })
    }

    /// Returns the active [`PlaylistEntry`] for the current `round`.
    pub fn current(&self) -> Option<&PlaylistEntry> {
        if self.entries.is_empty() {
            None
        } else {
            let idx = self.round % self.entries.len();
            self.entries.get(idx)
        }
    }
}

/// Native battle request produced by the shell (or a playlist step) and
/// consumed by [`BattleOptions`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleRequest {
    /// Which game family (`swbf1` or `swbf2`) owns the battle.
    pub family: GameFamily,
    /// Lowercase map identifier (`"geo1"`, `"nab2"`, etc.).
    pub map: String,
    /// Era identifier (`"cw"` or `"gcw"`), if specified by the caller or playlist entry.
    pub era: Option<String>,
    /// Game mode identifier (`"conquest"` by default).
    pub mode: String,
    /// Explicit mission sub-level name (used for historical campaign battles;
    /// dropped when advancing to the next playlist round, matching `PICK_KEYS`).
    pub mission: Option<String>,
    /// Explicit faction/side pick (`"rep"`, `"cis"`, `"all"`, `"imp"`, or a local side;
    /// dropped when advancing to the next playlist round, matching `PICK_KEYS`).
    pub side: Option<String>,
    /// Active Instant Action mission queue carried across rounds, if any.
    pub playlist: Option<Playlist>,
    /// The AI the player chose on Instant Action's Global page, for every
    /// battle of the playlist; none keeps the Options screen's AI settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<BattleAi>,
    /// Explicit battle seed assigned at the app boundary for this launch or
    /// playlist round; `None` keeps the deterministic default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

/// The AI of an Instant Action battle, as its Global settings page sets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BattleAi {
    /// `"enhanced"`, `"classic"` or `"off"` (AI Units Per Team at No AI).
    pub mode: String,
    /// `"medium"` (Normal) or `"hard"` (Elite).
    pub difficulty: String,
    /// AI units on each team of a 2005 battle; none keeps the mission's own
    /// (the game's starting 16 sends what a battle always sent).
    pub units_per_team: Option<u32>,
    /// The settings pages' values the player changed, by control id: a battle
    /// takes its mode page's (`screens::ia_setup::mode_rules`).
    #[serde(default)]
    pub rules: std::collections::BTreeMap<String, i32>,
}

impl BattleRequest {
    /// Creates a single-battle request without a playlist, defaulting `family`
    /// to [`GameFamily::Swbf1`] and `mode` to [`DEFAULT_MODE`] (`"conquest"`).
    /// Mirrors `battleUrl({ map, era })` in `src/launch.js` when no rotation is
    /// given.
    pub fn single(map: impl Into<String>, era: Option<impl Into<String>>) -> Result<Self, String> {
        let raw_map = map.into();
        let (family, bare_map) = split_family_prefix(&raw_map).unwrap_or((GameFamily::Swbf1, &raw_map));
        if bare_map.is_empty() {
            return Err("battle request needs a map or a rotation".into());
        }
        Ok(Self {
            family,
            map: bare_map.to_string(),
            era: era.map(Into::into),
            mode: DEFAULT_MODE.to_string(),
            mission: None,
            side: None,
            playlist: None,
            ai: None,
            seed: None,
        })
    }

    /// Creates a battle request at `round` of `entries` (capped at
    /// [`MAX_PLAYLIST`]), defaulting `family`, `map`, `era`, and `mode` from
    /// `entries[index]` when not explicitly overridden.
    ///
    /// Ports the playlist entry selection of `battleUrl`.
    pub fn from_rotation(
        map: Option<&str>,
        era: Option<&str>,
        entries: Vec<PlaylistEntry>,
        round: isize,
        random: bool,
    ) -> Result<Self, String> {
        let playlist = Playlist::new(entries, round, random);
        let entry = playlist.as_ref().and_then(Playlist::current);
        let (override_family, override_map) = match map.filter(|m| !m.is_empty()) {
            Some(m) => match split_family_prefix(m) {
                Some((f, bare)) => (Some(f), Some(bare.to_string())),
                None => (None, Some(m.to_string())),
            },
            None => (None, None),
        };
        // Mirror `battleUrl`: `map` defaults to `entry.map`,
        // and `era` only falls back to `entry.era` when `map == entry.map`.
        let resolved_map = override_map
            .or_else(|| entry.map(|e| e.map.clone()))
            .ok_or_else(|| "battle request needs a map or a rotation".to_string())?;
        // An override that names a family matches the entry only in that family,
        // so it never takes the era and mode of the other game's map.
        let matching_entry = entry
            .filter(|e| e.map == resolved_map && override_family.is_none_or(|f| f == e.family));
        let resolved_family = override_family
            .or_else(|| matching_entry.map(|e| e.family))
            .unwrap_or(GameFamily::Swbf1);
        let resolved_era = era
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .or_else(|| matching_entry.and_then(|e| e.era.clone()));
        let resolved_mode = matching_entry
            .map(|e| e.mode.clone())
            .unwrap_or_else(|| DEFAULT_MODE.to_string());
        Ok(Self {
            family: resolved_family,
            map: resolved_map,
            era: resolved_era,
            mode: resolved_mode,
            mission: None,
            side: None,
            playlist,
            ai: None,
            seed: None,
        })
    }

    /// Launches an Instant Action playlist: slices `entries` to [`MAX_PLAYLIST`],
    /// shuffles them first when `random == true`, and starts at `round = 0`.
    ///
    /// Ports `launchUrl(entries, { random, rand })`.
    pub fn launch<F>(entries: &[PlaylistEntry], random: bool, rand: F) -> Result<Self, String>
    where
        F: FnMut() -> f64,
    {
        let capped: Vec<PlaylistEntry> = entries.iter().take(MAX_PLAYLIST).cloned().collect();
        let list = if random {
            shuffle(&capped, rand)
        } else {
            capped
        };
        if list.is_empty() {
            return Err("launch needs at least one entry".into());
        }
        Self::from_rotation(None, None, list, 0, random)
    }

    /// Returns the same battle request unchanged for a restart.
    /// Ports `restartUrl`.
    pub fn restart(&self) -> Self {
        self.clone()
    }

    /// Advances to the next battle in the playlist: increments `round + 1`,
    /// wraps to `0` after the last entry (reshuffling `entries` on the wrap when
    /// `playlist.random` is `true`), and clears single-map picks (`side`,
    /// `mission`). Without a playlist, restarts the current battle.
    ///
    /// Ports `nextUrl(from, { random })`.
    pub fn next<F>(&self, rand: F) -> Self
    where
        F: FnMut() -> f64,
    {
        let Some(playlist) = &self.playlist else {
            return self.restart();
        };
        if playlist.entries.is_empty() {
            return self.restart();
        }
        let mut entries = playlist.entries.clone();
        let mut round = (playlist.round % entries.len()) + 1;
        if round >= entries.len() {
            round = 0;
            if playlist.random {
                entries = shuffle(&entries, rand);
            }
        }
        let mut next = Self::from_rotation(None, None, entries, round as isize, playlist.random)
            .unwrap_or_else(|_| self.restart());
        next.ai = self.ai.clone();
        next
    }

    /// Formats this battle request in the family-prefixed form (`"swbf1/nab2:cw:conquest"`).
    pub fn format_prefixed(&self) -> String {
        format_entry(self.family, &self.map, self.era.as_deref(), &self.mode)
    }

    /// Converts this battle request into [`BattleOptions`] for native battle
    /// setup (`bfe_content_native::setup`).
    pub fn to_battle_options(&self) -> BattleOptions {
        let side = self
            .side
            .clone()
            .unwrap_or_else(|| match self.era.as_deref() {
                Some("gcw") => "all".to_string(),
                _ => "rep".to_string(),
            });
        BattleOptions {
            family: self.family,
            map: self.map.clone(),
            side,
            mode: self.mode.clone(),
            seed: self.seed.unwrap_or(1),
            ..BattleOptions::default()
        }
    }
}

/// The battle a [`BattleRequest`] plays at one playlist index: the one reading
/// that the battle preparation and its loading screen share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlannedBattle<'a> {
    /// The game the battle belongs to.
    pub family: GameFamily,
    /// The map id, bare.
    pub map: &'a str,
    /// The era the entry names, if any.
    pub era: Option<&'a str>,
    /// The mode.
    pub mode: &'a str,
}

impl BattleRequest {
    /// The battle played at `playlist_index`. A playlist's entry decides it, as
    /// it always did (its map and era win over the request's, whose era fills in
    /// for one the entry leaves out), unless the
    /// request overrides the current round with a map of the other game; then
    /// the request is the battle.
    pub fn battle_at(&self, playlist_index: usize) -> PlannedBattle<'_> {
        let playlist = self.playlist.as_ref();
        match playlist.and_then(|p| p.entries.get(playlist_index)) {
            Some(entry)
                if !(playlist.is_some_and(|p| p.round == playlist_index) && entry.family != self.family) =>
            {
                PlannedBattle { family: entry.family, map: &entry.map, era: entry.era.as_deref().or(self.era.as_deref()), mode: &entry.mode }
            }
            _ => PlannedBattle { family: self.family, map: &self.map, era: self.era.as_deref(), mode: &self.mode },
        }
    }
}

/// Splits a `"<family>/<map>"` string (such as `"swbf1/nab2"` or `"swbf2/hot1"`)
/// into its parsed [`GameFamily`] and bare map slice, returning `None` when no
/// `'/'` separator is present or the prefix is not `"swbf1"` / `"swbf2"`.
fn split_family_prefix(raw: &str) -> Option<(GameFamily, &str)> {
    let (prefix, rest) = raw.split_once('/')?;
    let family = GameFamily::parse(prefix)?;
    Some((family, rest))
}

/// Parses `"geo1:cw,hot1:gcw"` or family/mode-prefixed
/// `"swbf1/geo1:cw:conquest,swbf2/hot1:gcw:ctf"` into a list of
/// [`PlaylistEntry`] items.
pub fn parse_rotation(text: Option<&str>) -> Vec<PlaylistEntry> {
    let Some(text) = text else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for part in text.split(',') {
        let lower = part.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        let mut pieces = lower.split(':');
        let raw_map = pieces.next().unwrap_or("");
        let (family, map) = if raw_map.contains('/') {
            let Some((f, m)) = split_family_prefix(raw_map) else {
                continue;
            };
            (f, m)
        } else {
            (GameFamily::Swbf1, raw_map)
        };
        let era = pieces.next();
        let mode = pieces.next();
        let extra = pieces.next();
        if extra.is_some()
            || !is_ident(map)
            || era.is_some_and(|e| !e.is_empty() && !is_ident(e))
            || mode.is_some_and(|m| !m.is_empty() && !is_ident(m))
        {
            continue;
        }
        // In bare 2-field form (`bad:x:y`), if there was no family prefix and a
        // third field is not a known mode while the second isn't an era or side,
        // rejected `bad:x:y`. Preserve that rejection when no
        // family prefix is present and `era` is not a valid era/side identifier.
        if !raw_map.contains('/')
            && mode.is_some()
            && !era.is_some_and(|e| matches!(e, "cw" | "gcw" | "rep" | "cis" | "all" | "imp"))
        {
            continue;
        }
        // A 2005 entry also follows the shared 2005 field rules (short form).
        if family == GameFamily::Swbf2 && bfe_family::swbf2::Entry::from_fields(map, era, mode).is_none() {
            continue;
        }
        let era = era.filter(|e| !e.is_empty()).map(str::to_string);
        let mode = mode
            .filter(|m| !m.is_empty())
            .unwrap_or(DEFAULT_MODE)
            .to_string();
        entries.push(PlaylistEntry {
            scenario: None,
            family,
            map: map.to_string(),
            era,
            mode,
        });
        if entries.len() >= MAX_PLAYLIST {
            break;
        }
    }
    entries
}

/// Formats a slice of [`PlaylistEntry`] items.
///
/// Entries with the default `Swbf1` family and `"conquest"` mode format as
/// `"geo1:cw,nab2"` (matching `formatRotation(entries)`),
/// while entries with a non-default family (`Swbf2`) or non-default mode format
/// with their family prefix and mode (`"swbf2/hot1:gcw:ctf"`).
pub fn format_rotation(entries: &[PlaylistEntry]) -> String {
    entries
        .iter()
        .map(|entry| {
            if entry.family == GameFamily::Swbf1 && entry.mode == DEFAULT_MODE {
                match &entry.era {
                    Some(era) if !era.is_empty() => format!("{}:{era}", entry.map),
                    _ => entry.map.clone(),
                }
            } else {
                entry.format_prefixed()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Formats a slice of [`PlaylistEntry`] items unconditionally in the full
/// family-prefixed server configuration form (`"swbf1/geo1:cw:conquest"`).
pub fn format_rotation_prefixed(entries: &[PlaylistEntry]) -> String {
    entries
        .iter()
        .map(PlaylistEntry::format_prefixed)
        .collect::<Vec<_>>()
        .join(",")
}

/// Shuffles `entries` with the 2004 game's mission-queue algorithm: `7 * n`
/// swaps of two entries picked at random (`min(floor(random() * n), n - 1)`),
/// where `random()` yields `[0, 1)`.
///
/// Mirrors `shuffle(entries, random)`.
pub fn shuffle<T: Clone, F>(entries: &[T], mut random: F) -> Vec<T>
where
    F: FnMut() -> f64,
{
    let mut list = entries.to_vec();
    let n = list.len();
    for _ in 0..(7 * n) {
        let a = ((random() * (n as f64)).floor() as isize).min((n as isize) - 1).max(0) as usize;
        let b = ((random() * (n as f64)).floor() as isize).min((n as isize) - 1).max(0) as usize;
        list.swap(a, b);
    }
    list
}

/// Checks whether `s` matches `/^[a-z0-9_]+$/` as required for map, era, and
/// mode tokens in `parseRotation`.
fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeded `[0, 1)` LCG matching `seeded(seed)`.
    fn seeded(seed: u32) -> impl FnMut() -> f64 {
        let mut s = seed;
        move || {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s as f64) / ((1u64 << 32) as f64)
        }
    }

    #[test]
    fn rotation_text_parses_map_era_family_and_mode_drops_malformed_and_caps_at_64() {
        assert_eq!(
            parse_rotation(Some("geo1:cw,hot1:gcw")),
            vec![
                PlaylistEntry::new("geo1", Some("cw")),
                PlaylistEntry::new("hot1", Some("gcw")),
            ]
        );
        assert_eq!(
            parse_rotation(Some(" GEO1:CW , nab2 ,, bad:x:y, ?:cw, tat2:, kam1:c-w")),
            vec![
                PlaylistEntry::new("geo1", Some("cw")),
                PlaylistEntry::new("nab2", None::<&str>),
                PlaylistEntry::new("tat2", None::<&str>),
            ]
        );
        // Family-prefixed and mode-qualified entries (`MULTIPLAYER.md`):
        let mixed = parse_rotation(Some("swbf1/nab2:cw:conquest,swbf2/hot1:gcw:ctf"));
        assert_eq!(
            mixed,
            vec![
                PlaylistEntry::with_family_and_mode(
                    GameFamily::Swbf1,
                    "nab2",
                    Some("cw"),
                    "conquest"
                ),
                PlaylistEntry::with_family_and_mode(GameFamily::Swbf2, "hot1", Some("gcw"), "ctf"),
            ]
        );
        assert_eq!(
            format_rotation_prefixed(&mixed),
            "swbf1/nab2:cw:conquest,swbf2/hot1:gcw:ctf"
        );
        assert_eq!(format_rotation(&mixed), "nab2:cw,swbf2/hot1:gcw:ctf");

        assert_eq!(parse_rotation(None), Vec::<PlaylistEntry>::new());

        let long = (0..70)
            .map(|i| format!("m{i}:cw"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(parse_rotation(Some(&long)).len(), MAX_PLAYLIST);
        assert_eq!(
            format_rotation(&[
                PlaylistEntry::new("geo1", Some("cw")),
                PlaylistEntry::new("nab2", None::<&str>),
            ]),
            "geo1:cw,nab2"
        );
    }

    #[test]
    fn battle_request_resolves_playlist_entry_and_wraps_out_of_range_rounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let entries = parse_rotation(Some("geo1:cw,swbf2/hot1:gcw:ctf"));
        let req = BattleRequest::from_rotation(None, None, entries, 1, true)?;
        assert_eq!(req.family, GameFamily::Swbf2);
        assert_eq!(req.map, "hot1");
        assert_eq!(req.era.as_deref(), Some("gcw"));
        assert_eq!(req.mode, "ctf");
        let req_pl = req.playlist.as_ref().ok_or("missing playlist")?;
        assert_eq!(req_pl.round, 1);
        assert!(req_pl.random);

        let single = BattleRequest::single("nab2", Some("cw"))?;
        assert_eq!(single.family, GameFamily::Swbf1);
        assert_eq!(single.map, "nab2");
        assert_eq!(single.era.as_deref(), Some("cw"));
        assert_eq!(single.mode, "conquest");
        assert!(single.playlist.is_none());

        let wrapped = BattleRequest::from_rotation(
            None,
            None,
            vec![PlaylistEntry::new("kam1", Some("cw"))],
            5,
            false,
        )?;
        assert_eq!(wrapped.map, "kam1");
        assert_eq!(
            wrapped.playlist.as_ref().ok_or("missing playlist")?.round,
            0
        );

        // Negative rounds wrap via Euclidean remainder (`round -1` is the last entry).
        let neg = BattleRequest::from_rotation(
            None,
            None,
            parse_rotation(Some("geo1:cw,hot1:gcw")),
            -1,
            false,
        )?;
        assert_eq!(neg.playlist.as_ref().ok_or("missing playlist")?.round, 1);
        assert_eq!(neg.map, "hot1");
        assert_eq!(neg.next(seeded(1)).map, "geo1");
        Ok(())
    }

    #[test]
    fn launch_and_shuffle_match_js_7_times_n_swaps_and_clamping()
    -> Result<(), Box<dyn std::error::Error>> {
        let entries = parse_rotation(Some("geo1:cw,hot1:gcw,rhn1:cw,tat2:gcw"));
        let ordered = BattleRequest::launch(&entries, false, seeded(1))?;
        assert_eq!(ordered.map, "geo1");
        assert_eq!(ordered.era.as_deref(), Some("cw"));
        assert_eq!(
            format_rotation(
                &ordered
                    .playlist
                    .as_ref()
                    .ok_or("missing playlist")?
                    .entries
            ),
            "geo1:cw,hot1:gcw,rhn1:cw,tat2:gcw"
        );

        let launched = BattleRequest::launch(&entries, true, seeded(7))?;
        let expected_shuffled = shuffle(&entries, seeded(7));
        let launched_pl = launched.playlist.as_ref().ok_or("missing playlist")?;
        assert_eq!(launched_pl.entries, expected_shuffled);
        assert_eq!(launched.map, expected_shuffled[0].map);
        assert!(launched_pl.random);
        assert_eq!(launched_pl.round, 0);

        // 7 * 4 swaps, two random draws each, even for n == 1 (7 * 1 * 2 = 14 draws).
        let mut draws = 0;
        shuffle(&entries, || {
            draws += 1;
            0.5
        });
        assert_eq!(draws, 2 * 7 * 4);

        let mut single_draws = 0;
        let single = vec![PlaylistEntry::new("geo1", Some("cw"))];
        shuffle(&single, || {
            single_draws += 1;
            0.5
        });
        assert_eq!(single_draws, 2 * 7);

        // Extreme random value 1.0 clamps to n - 1 rather than wrapping to 0.
        let clamped = shuffle(&entries, || 1.0);
        assert_eq!(clamped, entries);

        assert!(BattleRequest::launch(&[], false, seeded(1)).is_err());
        Ok(())
    }

    // Verifies that in PLAY IN ORDER mode (`random == false`), `next` steps
    // through each entry in sequence and wraps from the last entry back to 0
    // without reordering the playlist (`nextUrl`).
    #[test]
    fn next_advances_round_in_order_and_wraps_forever() -> Result<(), Box<dyn std::error::Error>> {
        let entries = parse_rotation(Some("geo1:cw,hot1:gcw,nab2:cw"));
        let mut req = BattleRequest::launch(&entries, false, seeded(1))?;
        let mut maps = Vec::new();
        for _ in 0..7 {
            maps.push(req.map.clone());
            req = req.next(seeded(1));
        }
        assert_eq!(
            maps,
            vec!["geo1", "hot1", "nab2", "geo1", "hot1", "nab2", "geo1"]
        );
        let req_pl = req.playlist.as_ref().ok_or("missing playlist")?;
        assert_eq!(format_rotation(&req_pl.entries), "geo1:cw,hot1:gcw,nab2:cw");
        assert_eq!(req.era.as_deref(), Some("gcw"));
        assert!(!req_pl.random);
        Ok(())
    }

    // Verifies that in RANDOM ORDER mode (`random == true`), `next` preserves
    // the current lap's shuffled order across all `entries.len()` rounds and
    // only reshuffles when `round` wraps back to 0 (`nextUrl`).
    #[test]
    fn next_in_random_order_keeps_lap_order_then_reshuffles_on_wrap()
    -> Result<(), Box<dyn std::error::Error>> {
        let entries = parse_rotation(Some("bes1:cw,end1:gcw,geo1:cw,hot1:gcw,kam1:cw,nab2:cw"));
        let mut rand = seeded(11);
        let mut req = BattleRequest::launch(&entries, true, &mut rand)?;
        let mut laps = Vec::new();

        for _ in 0..4 {
            let lap_rotation = format_rotation(
                &req.playlist
                    .as_ref()
                    .ok_or("missing playlist")?
                    .entries,
            );
            let mut played = Vec::new();
            for i in 0..entries.len() {
                let pl = req.playlist.as_ref().ok_or("missing playlist")?;
                assert_eq!(format_rotation(&pl.entries), lap_rotation);
                assert_eq!(pl.round, i);
                played.push(format!("{}:{}", req.map, req.era.as_deref().unwrap_or("")));
                req = req.next(&mut rand);
            }
            assert_eq!(played.join(","), lap_rotation);
            let mut sorted_played = played.clone();
            sorted_played.sort();
            let mut sorted_orig: Vec<String> = format_rotation(&entries)
                .split(',')
                .map(str::to_string)
                .collect();
            sorted_orig.sort();
            assert_eq!(sorted_played, sorted_orig);
            laps.push(lap_rotation);
        }

        // At least two of the 4 laps must have different shuffled orders.
        let unique: std::collections::BTreeSet<_> = laps.iter().collect();
        assert!(unique.len() > 1);
        assert!(req.playlist.as_ref().ok_or("missing playlist")?.random);
        Ok(())
    }

    #[test]
    fn next_without_playlist_restarts_same_battle_and_converts_to_battle_options()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut single = BattleRequest::single("nab2", Some("cw"))?;
        single.side = Some("rep".to_string());
        assert_eq!(single.next(seeded(1)), single);

        let opts = single.to_battle_options();
        assert_eq!(opts.map, "nab2");
        assert_eq!(opts.era(), "cw");
        assert_eq!(opts.side, "rep");
        Ok(())
    }

    #[test]
    fn battle_request_seed_defaults_to_none_survives_restart_clears_on_playlist_next_and_roundtrips_json()
    -> Result<(), Box<dyn std::error::Error>> {
        let single = BattleRequest::single("nab2", Some("cw"))?;
        assert_eq!(single.seed, None);
        assert_eq!(single.to_battle_options().seed, 1);
        let legacy_json = serde_json::to_string(&single)?;
        assert!(!legacy_json.contains("\"seed\""));
        let decoded: BattleRequest = serde_json::from_str(&legacy_json)?;
        assert_eq!(decoded.seed, None);

        let mut explicit_single = BattleRequest::single("nab2", Some("cw"))?;
        explicit_single.seed = Some(42);
        assert_eq!(explicit_single.restart().seed, Some(42));
        assert_eq!(explicit_single.next(seeded(1)).seed, Some(42));
        assert_eq!(explicit_single.to_battle_options().seed, 42);
        let roundtripped: BattleRequest =
            serde_json::from_str(&serde_json::to_string(&explicit_single)?)?;
        assert_eq!(roundtripped, explicit_single);

        let entries = parse_rotation(Some("swbf2/tat2:cw:con,swbf2/nab2:cw:con"));
        let mut playlist_req = BattleRequest::launch(&entries, false, seeded(1))?;
        assert_eq!(playlist_req.seed, None);
        playlist_req.seed = Some(99);
        assert_eq!(playlist_req.restart().seed, Some(99));
        let next_req = playlist_req.next(seeded(1));
        assert_eq!(next_req.seed, None);
        assert_eq!(next_req.map, "nab2");
        Ok(())
    }

    #[test]
    fn playlist_next_preserves_instant_action_ai_and_mode_rules() -> Result<(), String> {
        let mut rules = crate::screens::match_pages::Values::new();
        crate::screens::match_pages::set(&mut rules, "conReinforcements", 200);
        crate::screens::match_pages::set(&mut rules, "conAiUnits", 10);
        let ai = BattleAi {
            mode: "enhanced".into(),
            difficulty: "hard".into(),
            units_per_team: Some(12),
            rules,
        };
        let entries = parse_rotation(Some("end1:gcw,nab2:cw,swbf2/tat2:cw:con"));
        let mut req = BattleRequest::launch(&entries, false, seeded(1))?;
        req.ai = Some(ai.clone());
        for expected in ["nab2", "tat2", "end1"] {
            req = req.next(seeded(1));
            assert_eq!(req.map, expected);
            assert_eq!(req.ai.as_ref(), Some(&ai), "ai rules kept on {expected}");
        }
        Ok(())
    }
}
