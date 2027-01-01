// Battle statistics, personal stats rows, post-battle awards, and scoreboard port.
//
// Ports `src/battle-stats.js` (`RING_SIZE`, `slotOf`, `recordOf`, `packRecord`,
// `applyRecord`, `clock`, `personalStats`, `awards`), `src/scoreboard/port.js`
// (`LINK_LABELS`, `scoreboardPort`), and `src/runtime/network-entity-summary.js`
// (schemas 1 through 5).
//
// Statistical rules matching the 2004 game (and `docs/scoreboard.md`):
// - Two-slot per-character records (`slot_of`): Team 2 accumulates tallies in `slots[1]` and
//   every other team in `slots[0]`, so a character who switches teams mid-battle retains
//   separate tallies for each side.
// - Net scoreboard kills (`shown_kills`): the main scoreboard table displays `kills - 2 * team_kills`,
//   penalizing each friendly-fire or suicide kill by subtracting one from the score.
// - Personal stats (`personal_stats`, `ifs_personalstats`): sums `headshots`, `life_best`
//   (truncated per slot before summing), `escapes`, and `vehicles_destroyed` across both slots;
//   selects the single `TimedEntry` with the highest accumulated `time` across both slots for
//   `FAVORITE CLASS` (5-entry cap per slot), `FAVORITE WEAPON` (10-entry cap), and
//   `FAVORITE VEHICLE` (5-entry cap); finds `NEMESIS` (the other character who killed this
//   character most often) and `BAIT` (the victim this character killed most often); and in
//   network games appends a 10th `CONNECTION` row (`DIRECT IPV4`, `RELAY IPV6`, etc.) for human players.
// - Post-battle awards (`awards`, `ifs_awardstats`): scans `slots[0]` across every character in
//   roster order, then `slots[1]` across every character in roster order. Only a strictly greater
//   value (`v > best`, starting from `best = 0`) takes the lead, so zero never wins an award
//   and ties go to the earliest slot/roster entry.

use std::collections::BTreeMap;

use crate::shapes::GameFamily;

/// Ring buffer size for the shared 5-second killing spree window (`RING_SIZE`).
pub const RING_SIZE: usize = 100;

/// Maps a team number to its per-character record slot (`slotOf`).
///
/// Team 2 uses slot 1; every other team uses slot 0.
#[inline]
pub fn slot_of(team: i32) -> usize {
    if team == 2 {
        1
    } else {
        0
    }
}

/// Connection label strings displayed in the `CONNECTION` row of `DETAILS` (`LINK_LABELS`).
pub fn link_label(kind: &str) -> &'static str {
    match kind {
        "direct4" => "DIRECT IPV4",
        "direct6" => "DIRECT IPV6",
        "relay4" => "RELAY IPV4",
        "relay6" => "RELAY IPV6",
        _ => "",
    }
}

/// Time-tracked entry for favorite class, weapon, or vehicle.
///
/// Tracks the internal ODF/class `key`, an optional pre-resolved display `label` (which may be
/// `None` when replicated from a network summary by numeric registry ID alone), and accumulated
/// `time` in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct TimedEntry {
    pub key: String,
    pub label: Option<String>,
    pub time: f64,
}

/// Per-team-slot tallies inside a character's record (`slotRecord`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotRecord {
    /// Friendly-fire kills and suicides (`TRAITOR` award).
    pub team_kills: i32,
    /// Non-turret vehicles destroyed (`TANK BUSTER` award and `VEHICLES DESTROYED` personal stat).
    pub vehicles_destroyed: i32,
    /// Most enemy kills within a 5-second window in the shared 100-kill ring (`KILLING SPREE` award).
    pub spree: i32,
    /// Enemy kills scored while the killer's own health was below `64 / 255` (`SURVIVALIST` award).
    pub survivalist: i32,
    /// Enemy kills in the current life (reset to `0` on death).
    pub life_kills: i32,
    /// Highest `life_kills` achieved in any single life (`PUBLIC ENEMY` award).
    pub life_kills_best: i32,
    /// Fatal head hits (`DEAD EYE` award and `HEAD SHOTS` personal stat).
    pub headshots: i32,
    /// Total deaths (`BANTHA FODDER` award).
    pub deaths: i32,
    /// Elapsed seconds alive in the current life.
    pub life: f64,
    /// Longest single-life duration in seconds (`LONGEST LIVING STREAK` personal stat).
    pub life_best: f64,
    /// Elapsed seconds spent within 10 meters of the current camping anchor.
    pub camp: f64,
    /// Longest camping duration in seconds (`CAMPER` award).
    pub camp_best: f64,
    /// Count of times health dropped below 10% and recovered to full (`NARROW ESCAPES` personal stat).
    pub escapes: i32,
    /// Victim character slot -> number of kills of that victim (`victims`).
    pub victims: BTreeMap<usize, i32>,
    /// Up to 5 classes tracked by time (`classes`).
    pub classes: Vec<TimedEntry>,
    /// Up to 10 weapons tracked by time (`weapons`).
    pub weapons: Vec<TimedEntry>,
    /// Up to 5 vehicles tracked by time (`vehicles`).
    pub vehicles: Vec<TimedEntry>,
}

impl SlotRecord {
    /// Adds elapsed time to a timed table (`classes`, `weapons`, or `vehicles`),
    /// evicting the entry with the least accumulated time when full.
    pub fn add_time(
        table: &mut Vec<TimedEntry>,
        capacity: usize,
        key: &str,
        label: Option<&str>,
        dt: f64,
    ) {
        if key.is_empty() || dt <= 0.0 {
            return;
        }
        if let Some(existing) = table.iter_mut().find(|e| e.key == key) {
            existing.time += dt;
            if existing.label.is_none() {
                existing.label = label.map(|s| s.to_string());
            }
            return;
        }
        let entry = TimedEntry {
            key: key.to_string(),
            label: label.map(|s| s.to_string()),
            time: dt,
        };
        if table.len() < capacity {
            table.push(entry);
        } else if let Some((min_idx, _)) = table
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal))
        {
            table[min_idx] = entry;
        }
    }
}

/// Complete two-slot battle record for one character (`recordOf`).
///
/// `slots[0]` stores tallies accumulated while on Team 1 (or any non-2 team) and `slots[1]`
/// stores tallies accumulated while on Team 2. Also holds the live camping `anchor` position
/// and low-health (`low`, `health`) state for `NARROW ESCAPES` tracking.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterRecord {
    pub slots: [SlotRecord; 2],
    pub anchor: Option<[f64; 3]>,
    pub health: i32,
    pub low: bool,
}

impl Default for CharacterRecord {
    fn default() -> Self {
        Self {
            slots: [SlotRecord::default(), SlotRecord::default()],
            anchor: None,
            health: 255,
            low: false,
        }
    }
}

/// Character entry combining roster scores and detailed `CharacterRecord` (`src/battle.js` + `src/battle-stats.js`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterStatsEntry {
    /// 0-based index in `battle.characters` (used as the tie-break key in `compare_rows` and victim key in `SlotRecord`).
    pub slot: usize,
    /// Current team number (`1` or `2` for active combatants; `0` for unspawned headless/spectator slots).
    pub team: i32,
    /// Display name shown on the scoreboard, `DETAILS` heading, and `AWARDS` winner strings.
    pub name: String,
    /// All credited kills, including team kills.
    pub kills: i32,
    /// Friendly-fire kills and suicides (`shown_kills = kills - 2 * team_kills`).
    pub team_kills: i32,
    /// Total deaths shown in the `DEATHS` column.
    pub deaths: i32,
    /// Command post capture/defense points shown in the `CP POINTS` column.
    pub points: i32,
    /// Whether this character is controlled by a human player (`true`) or AI bot (`false`).
    pub human: bool,
    /// Whether this character is the local human player on this client (`true` renders in `WHITE` and receives initial selection).
    pub local: bool,
    /// Round-trip network latency in milliseconds for human players in multiplayer, or `None` offline / for bots.
    pub ping: Option<i32>,
    /// Network transport path kind (`"direct4"`, `"direct6"`, `"relay4"`, `"relay6"`, or `""`/`"unknown"`).
    pub link_kind: String,
    /// Two-slot detailed battle record powering `DETAILS` and `AWARDS`.
    pub record: CharacterRecord,
    /// What a 2005 battle counts beside the points (zero in a 2004 battle).
    pub tally: BoardTally,
}

/// The 2005 game's medals by its own names, in its order (`game.awards.medal.<name>`).
pub const MEDALS: [&str; 9] = [
    "gunslinger", "frenzy", "demolition", "technician", "marksman", "regulator", "endurance", "guardian", "warhero",
];

/// A player's 2005 tallies beside his points: flags captured, the points he scored as a hero,
/// and how many of each medal (in [`MEDALS`] order) he earned this battle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoardTally {
    pub flags: i32,
    pub hero_points: i32,
    pub medals: [u8; 9],
}

/// The HUD and the boards show +1 per enemy and -1 per friendly kill.
/// A friendly kill already added one to the raw total, so it costs two here.
pub fn net_kills(kills: i32, team_kills: i32) -> i32 {
    kills - 2 * team_kills
}

impl CharacterStatsEntry {
    /// Net kills shown on the scoreboard (`kills - 2 * teamKills`, `shownStats`).
    #[inline]
    pub fn shown_kills(&self) -> i32 {
        net_kills(self.kills, self.team_kills)
    }

    /// Converts this character into a `ScoreRow` for the scoreboard table (`roster`).
    pub fn to_score_row(&self, network: bool) -> ScoreRow {
        ScoreRow {
            slot: self.slot,
            team: self.team,
            name: self.name.clone(),
            kills: self.shown_kills(),
            deaths: self.deaths,
            points: self.points,
            human: self.human,
            local: self.local,
            ping: if network && self.human {
                self.ping
            } else {
                None
            },
            flags: self.tally.flags,
        }
    }
}

/// Formats whole seconds as `m:ss` with unpadded minutes (`clock`).
pub fn clock(seconds: f64) -> String {
    let s = (seconds.trunc() as i64).max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

/// A labeled personal stat row for the `DETAILS` page (`personalStats`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonalStatRow {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
}

/// The 9 personal stat keys and fallback labels in screen order (`PERSONAL`).
pub const PERSONAL: [(&str, &str); 9] = [
    ("ifs.stats.headshots", "HEAD SHOTS"),
    ("ifs.stats.favclass", "FAVORITE CLASS"),
    ("ifs.stats.favweapon", "FAVORITE WEAPON"),
    ("ifs.stats.favvehicle", "FAVORITE VEHICLE"),
    ("ifs.stats.livingstreak", "LONGEST LIVING STREAK"),
    ("ifs.stats.narrowescapes", "NARROW ESCAPES"),
    ("ifs.stats.vehiclesdestroyed", "VEHICLES DESTROYED"),
    ("ifs.stats.nemesis", "NEMESIS"),
    ("ifs.stats.bait", "BAIT"),
];

/// Finds the `TimedEntry` with the strictly greatest accumulated `time` across both team slots
/// (`favourite`).
///
/// Ties keep the first entry encountered when walking `slots[0]` then `slots[1]`.
fn favourite<'a>(
    record: &'a CharacterRecord,
    select: impl Fn(&'a SlotRecord) -> &'a [TimedEntry],
) -> Option<&'a TimedEntry> {
    let mut best: Option<&'a TimedEntry> = None;
    for s in &record.slots {
        for e in select(s) {
            if best.map(|b| e.time > b.time).unwrap_or(true) {
                best = Some(e);
            }
        }
    }
    best
}

/// Finds the index in `characters` (and kill count) of the opponent who killed `target_slot`
/// most often across both of that opponent's team slots (`nemesis`).
///
/// Ignores self-kills (`other.slot == target_slot`) and requires at least 1 kill (`n > most`).
fn nemesis(target_slot: usize, characters: &[CharacterStatsEntry]) -> Option<(usize, i32)> {
    let mut best = None;
    let mut most = 0;
    for (idx, other) in characters.iter().enumerate() {
        if other.slot == target_slot {
            continue;
        }
        let n: i32 = other
            .record
            .slots
            .iter()
            .map(|s| s.victims.get(&target_slot).copied().unwrap_or(0))
            .sum();
        if n > most {
            most = n;
            best = Some(idx);
        }
    }
    best.map(|idx| (idx, most))
}

/// Finds the victim `slot` (and kill count) that `record` killed most often across both team slots
/// (`bait`).
///
/// Sums victim counts across `slots[0]` and `slots[1]` while preserving first-seen slot order
/// so ties break identically to JS `Map` insertion order.
fn bait(record: &CharacterRecord) -> Option<(usize, i32)> {
    let mut counts: BTreeMap<usize, i32> = BTreeMap::new();
    // Preserve insertion/slot iteration order by walking slot 0 then slot 1.
    let mut order: Vec<usize> = Vec::new();
    for s in &record.slots {
        for (&victim, &n) in &s.victims {
            if !counts.contains_key(&victim) {
                order.push(victim);
            }
            *counts.entry(victim).or_insert(0) += n;
        }
    }
    let mut best = None;
    let mut most = 0;
    for victim in order {
        let n = counts.get(&victim).copied().unwrap_or(0);
        if n > most {
            most = n;
            best = Some(victim);
        }
    }
    best.map(|v| (v, most))
}

/// Builds the 9 personal stat rows for `character` (`personalStats`).
///
/// `label_fn(kind, key)` resolves display names for `"class"`, `"weapon"`, or `"vehicle"` keys
/// when a `TimedEntry` has no inline label.
pub fn personal_stats(
    character: &CharacterStatsEntry,
    characters: &[CharacterStatsEntry],
    mut label_fn: impl FnMut(&str, &str) -> Option<String>,
) -> Vec<PersonalStatRow> {
    let rec = &character.record;
    let fav = |entries: Option<&TimedEntry>,
               kind: &str,
               label_fn: &mut dyn FnMut(&str, &str) -> Option<String>|
     -> String {
        if let Some(e) = entries {
            let named = e.label.clone().or_else(|| label_fn(kind, &e.key));
            if let Some(n) = named {
                if !n.is_empty() {
                    return format!("{} {}", bfe_render::hud_model2::captions::caption(&n), clock(e.time));
                }
            }
        }
        String::new()
    };

    let headshots: i32 = rec.slots.iter().map(|s| s.headshots).sum();
    let fav_class = fav(favourite(rec, |s| &s.classes), "class", &mut label_fn);
    let fav_weapon = fav(favourite(rec, |s| &s.weapons), "weapon", &mut label_fn);
    let fav_vehicle = fav(favourite(rec, |s| &s.vehicles), "vehicle", &mut label_fn);
    let best_life: i64 = rec.slots.iter().map(|s| s.life_best.trunc() as i64).sum();
    let escapes: i32 = rec.slots.iter().map(|s| s.escapes).sum();
    let vehicles_destroyed: i32 = rec.slots.iter().map(|s| s.vehicles_destroyed).sum();
    let nemesis_str = nemesis(character.slot, characters)
        .and_then(|(idx, count)| characters.get(idx).map(|c| format!("{} ({})", c.name, count)))
        .unwrap_or_default();
    let bait_str = bait(rec)
        .and_then(|(slot, count)| {
            characters
                .iter()
                .find(|c| c.slot == slot)
                .map(|c| format!("{} ({})", c.name, count))
        })
        .unwrap_or_default();

    // Note the leading space before `clock(best_life)` on row 4 (`LONGEST LIVING STREAK`):
    // matches `` ` ${clock(best)}` ``.
    let values = [
        headshots.to_string(),
        fav_class,
        fav_weapon,
        fav_vehicle,
        format!(" {}", clock(best_life as f64)),
        escapes.to_string(),
        vehicles_destroyed.to_string(),
        nemesis_str,
        bait_str,
    ];

    PERSONAL
        .iter()
        .enumerate()
        .map(|(i, &(key, label))| PersonalStatRow {
            key,
            label,
            value: values[i].clone(),
        })
        .collect()
}

/// The 2005 game's Personal Stats rows, in its order (its `ifs_personalstats` list, the
/// blank row after Deaths with no key and no text).
pub const PERSONAL_2005: [(&str, &str); 10] = [
    ("ifs.stats.points", "PLAYER POINTS"),
    ("ifs.stats.hero_points", "HERO POINTS"),
    ("ifs.stats.kills", "KILLS"),
    ("ifs.stats.deaths", "DEATHS"),
    ("", ""),
    ("ifs.stats.favclass", "FAVORITE CLASS"),
    ("ifs.stats.favweapon", "FAVORITE WEAPON"),
    ("ifs.stats.headshots", "HEAD SHOTS"),
    ("ifs.stats.nemesis", "NEMESIS"),
    ("ifs.stats.bait", "BAIT"),
];

/// The 2005 Personal Stats rows for `character`: his points apart from those he scored as a
/// hero, his hero points, kills (team kills taken off twice, as the team list counts them),
/// deaths, favourite class and weapon by time, head shots, and his nemesis and bait with
/// their counts. The 2004 rows of [`personal_stats`] the 2005 game has none of (favourite
/// vehicle, longest living streak, narrow escapes, vehicles destroyed) are not shown.
pub fn personal_stats_2005(
    character: &CharacterStatsEntry,
    characters: &[CharacterStatsEntry],
    label_fn: impl FnMut(&str, &str) -> Option<String>,
) -> Vec<PersonalStatRow> {
    let shared = personal_stats(character, characters, label_fn);
    let value = |key: &str| shared.iter().find(|row| row.key == key).map(|row| row.value.clone()).unwrap_or_default();
    let hero = character.tally.hero_points;
    let values = [
        character.points.saturating_sub(hero).to_string(),
        hero.to_string(),
        character.shown_kills().to_string(),
        character.deaths.to_string(),
        String::new(),
        value("ifs.stats.favclass"),
        value("ifs.stats.favweapon"),
        value("ifs.stats.headshots"),
        value("ifs.stats.nemesis"),
        value("ifs.stats.bait"),
    ];
    PERSONAL_2005
        .iter()
        .zip(values)
        .map(|(&(key, label), value)| PersonalStatRow { key, label, value })
        .collect()
}

/// The medals `character` earned this battle as the 2005 Personal Stats medal box lists them:
/// each medal's name key and count, in the game's order, those he has none of left out.
pub fn medal_rows(character: &CharacterStatsEntry) -> Vec<(&'static str, u8)> {
    MEDALS.iter().zip(character.tally.medals).filter(|(_, n)| *n > 0).map(|(name, n)| (*name, n)).collect()
}

/// One post-battle award row for the `AWARDS` page (`awards`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwardRow {
    pub key: &'static str,
    pub label: &'static str,
    pub winner_slot: Option<usize>,
    pub team: Option<i32>,
    pub value: i32,
    pub text: String,
}

/// The 8 post-battle awards in screen order (`AWARDS`).
pub const AWARDS: [(&str, &str); 8] = [
    ("ifs.stats.tankbuster", "TANK BUSTER"),
    ("ifs.stats.killingspree", "KILLING SPREE"),
    ("ifs.stats.camper", "CAMPER"),
    ("ifs.stats.survivalist", "SURVIVALIST"),
    ("ifs.stats.traitor", "TRAITOR"),
    ("ifs.stats.publicenemy", "PUBLIC ENEMY"),
    ("ifs.stats.meat", "BANTHA FODDER"),
    ("ifs.stats.deadeye", "DEAD EYE"),
];

/// Computes the 8 post-battle awards across `characters` (`awards`).
///
/// Scans slot 0 across every character in roster order, then slot 1 across every character
/// in roster order; only strictly greater (`v > best`) wins, so ties go to the first and 0 wins nothing.
pub fn awards(characters: &[CharacterStatsEntry]) -> Vec<AwardRow> {
    // Evaluate all 8 `AWARDS` in screen order (`TANK BUSTER`, `KILLING SPREE`, `CAMPER`,
    // `SURVIVALIST`, `TRAITOR`, `PUBLIC ENEMY`, `BANTHA FODDER`, `DEAD EYE`).
    // Walking `slot_idx = 0` across all `characters` before `slot_idx = 1` with a strict
    // `v > best` check (initialized at `best = 0`) guarantees that:
    // 1. A score of `0` never wins an award (`winner` remains `None` and `text` is `""`).
    // 2. Ties are broken in favor of slot 0 first, then the earliest character in roster order.
    // 3. `CAMPER` (`award_idx == 2`) formats its winning seconds via `clock(best)` (`m:ss`),
    //    whereas all other awards format `best` as a plain integer.
    AWARDS
        .iter()
        .enumerate()
        .map(|(award_idx, &(key, label))| {
            let mut best: i32 = 0;
            let mut winner: Option<&CharacterStatsEntry> = None;
            for slot_idx in [0usize, 1usize] {
                for ch in characters {
                    let s = &ch.record.slots[slot_idx];
                    let v = match award_idx {
                        0 => s.vehicles_destroyed,
                        1 => s.spree,
                        2 => s.camp_best.trunc() as i32,
                        3 => s.survivalist,
                        4 => s.team_kills,
                        5 => s.life_kills_best,
                        6 => s.deaths,
                        7 => s.headshots,
                        _ => 0,
                    };
                    if v > best {
                        best = v;
                        winner = Some(ch);
                    }
                }
            }
            let formatted = if award_idx == 2 {
                clock(best as f64)
            } else {
                best.to_string()
            };
            let text = winner
                .map(|w| format!("{} ({})", w.name, formatted))
                .unwrap_or_default();
            AwardRow {
                key,
                label,
                winner_slot: winner.map(|w| w.slot),
                team: winner.map(|w| w.team),
                value: best,
                text,
            }
        })
        .collect()
}

/// One row of the scoreboard table (`roster()`).
///
/// Contains plain value copies of a character's `slot`, `team`, `name`, net `kills`
/// (`kills - 2 * team_kills`), `deaths`, command-post `points`, `human` / `local` flags,
/// and optional multiplayer `ping` so `ScoreboardModel` never holds mutable world references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScoreRow {
    pub slot: usize,
    pub team: i32,
    pub name: String,
    pub kills: i32,
    pub deaths: i32,
    pub points: i32,
    pub human: bool,
    pub local: bool,
    pub ping: Option<i32>,
    /// Flags captured (the 2005 board's flags column; the 2004 board has none).
    pub flags: i32,
}

impl ScoreRow {
    /// Creates a `ScoreRow` for a team member.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        slot: usize,
        team: i32,
        name: impl Into<String>,
        kills: i32,
        deaths: i32,
        points: i32,
        human: bool,
        local: bool,
        ping: Option<i32>,
    ) -> Self {
        Self {
            slot,
            team,
            name: name.into(),
            kills,
            deaths,
            points,
            human,
            local,
            ping,
            flags: 0,
        }
    }
}

/// One row of the pause menu's network `PLAYER LIST` (`players()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerListRow {
    pub slot: usize,
    pub team: i32,
    pub name: String,
    pub ping: Option<i32>,
    pub link: String,
    pub human: bool,
    pub local: bool,
}

/// Team header metadata for a team column (`teams()`).
///
/// Supplies the uppercase display `name` (`"REPUBLIC"`, `"CIS"`, etc.), remaining ticket
/// `reinforcements` (`ceil(reinforcements).max(0)`), faction `side` key (`"rep"`, `"cis"`,
/// `"imp"`, `"all"`), and 3D hologram `logo` model name (`"com_icon_republic"`, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamHeader {
    pub name: String,
    pub reinforcements: i32,
    pub side: Option<String>,
    pub logo: Option<String>,
}

/// Match lifecycle flags read by the scoreboard (`state()`).
///
/// - `over`: a team's reinforcement tickets reached 0 (victory/defeat banner begins).
/// - `game_over`: scoring has stopped and `Tab` `Peek` is no longer allowed.
/// - `finished`: the victory/defeat banner has completed and the end-of-match scoreboard opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchStateFlags {
    pub over: bool,
    pub game_over: bool,
    pub finished: bool,
}

/// Port interface between the battle world and the scoreboard.
pub trait ScoreboardPort {
    /// Game family of the map (`Swbf1` today, `Swbf2` later; `MULTIPLAYER.md`).
    fn family(&self) -> GameFamily {
        GameFamily::Swbf1
    }

    /// Whether this battle is a network game (enables `PING` and `CONNECTION` rows).
    fn network(&self) -> bool {
        false
    }

    /// Attached human players in roster order for network games, or `None` offline.
    fn players(&self) -> Option<Vec<PlayerListRow>> {
        None
    }

    /// Every character on teams 1 and 2 in roster order, bots included.
    fn roster(&self) -> Vec<ScoreRow>;

    /// Team headers for teams 1 and 2 (`[team_1, team_2]`).
    fn teams(&self) -> [Option<TeamHeader>; 2];

    /// `DETAILS` rows for the character at `slot`.
    fn personal(&self, slot: usize) -> Vec<PersonalStatRow>;

    /// `AWARDS` rows for the end-of-match screen.
    fn awards(&self) -> Vec<AwardRow>;

    /// The 2005 medals the character at `slot` earned (name key and count, the game's order).
    fn medals(&self, _slot: usize) -> Vec<(&'static str, u8)> {
        Vec::new()
    }

    /// The local human player's team (`1` or `2`).
    fn human_team(&self) -> i32 {
        1
    }

    /// Team `a`'s relation to team `b` (`1` friend, `0` neutral, `-1` enemy).
    fn relation(&self, a: i32, b: i32) -> i32 {
        if a == b {
            1
        } else {
            -1
        }
    }

    /// Match end flags (`over`, `game_over`, `finished`).
    fn state(&self) -> MatchStateFlags {
        MatchStateFlags::default()
    }

    /// Whether the `DONE` button on the end screen can advance/restart the battle.
    fn can_restart(&self) -> bool {
        true
    }

    /// Advances/restarts the battle when `DONE` or the 30s idle timer fires.
    fn restart(&mut self) -> bool {
        true
    }

    /// What an online battle's results say of the next one; none in a battle of one's own.
    /// `DONE` is then `NEXT`, and only the player presses it: the idle timer does not.
    fn next(&self) -> Option<&NextFoot> {
        None
    }
}

/// The foot of an online battle's results.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NextFoot {
    /// The button's word, shown while `press`.
    pub label: String,
    /// Who is ready, how long it takes, or what is loading.
    pub text: String,
    pub press: bool,
}

/// Self-contained implementation of `ScoreboardPort` backed by a slice of `CharacterStatsEntry`
/// (`scoreboardPort`).
#[derive(Clone, Debug, Default)]
pub struct WorldScoreboardPort {
    pub family: GameFamily,
    pub network: bool,
    pub characters: Vec<CharacterStatsEntry>,
    pub teams: [Option<TeamHeader>; 2],
    pub human_team: i32,
    pub state: MatchStateFlags,
    pub can_restart: bool,
    /// The foot of an online battle's results ([`ScoreboardPort::next`]).
    pub next: Option<NextFoot>,
    pub restarted_count: usize,
    pub class_labels: BTreeMap<String, String>,
    pub weapon_labels: BTreeMap<String, String>,
    pub vehicle_labels: BTreeMap<String, String>,
}

impl WorldScoreboardPort {
    /// Creates a new `WorldScoreboardPort` with sensible defaults for teams 1 and 2.
    pub fn new() -> Self {
        Self {
            family: GameFamily::Swbf1,
            network: false,
            characters: Vec::new(),
            teams: [
                Some(TeamHeader {
                    name: "REPUBLIC".to_string(),
                    reinforcements: 150,
                    side: Some("rep".to_string()),
                    logo: Some("com_icon_republic".to_string()),
                }),
                Some(TeamHeader {
                    name: "CIS".to_string(),
                    reinforcements: 150,
                    side: Some("cis".to_string()),
                    logo: Some("com_icon_cis".to_string()),
                }),
            ],
            human_team: 1,
            state: MatchStateFlags::default(),
            can_restart: true,
            next: None,
            restarted_count: 0,
            class_labels: BTreeMap::new(),
            weapon_labels: BTreeMap::new(),
            vehicle_labels: BTreeMap::new(),
        }
    }
}

impl ScoreboardPort for WorldScoreboardPort {
    fn family(&self) -> GameFamily {
        self.family
    }

    fn network(&self) -> bool {
        self.network
    }

    /// Returns attached human players on teams 1 and 2 in roster order when `self.network` is `true`,
    /// defaulting an empty `link_kind` to `"unknown"` (`players()`).
    fn players(&self) -> Option<Vec<PlayerListRow>> {
        if !self.network {
            return None;
        }
        let mut out = Vec::new();
        for ch in &self.characters {
            if !ch.human || (ch.team != 1 && ch.team != 2) {
                continue;
            }
            out.push(PlayerListRow {
                slot: ch.slot,
                team: ch.team,
                name: ch.name.clone(),
                ping: ch.ping,
                link: if ch.link_kind.is_empty() {
                    "unknown".to_string()
                } else {
                    ch.link_kind.clone()
                },
                human: true,
                local: ch.local,
            });
        }
        Some(out)
    }

    /// Returns `ScoreRow` entries for every character on Team 1 and Team 2 in roster order,
    /// bots included (`roster()`; indigenous locals on teams > 2
    /// and unspawned team 0 placeholders are excluded).
    fn roster(&self) -> Vec<ScoreRow> {
        self.characters
            .iter()
            .filter(|ch| ch.team == 1 || ch.team == 2)
            .map(|ch| ch.to_score_row(self.network))
            .collect()
    }

    fn teams(&self) -> [Option<TeamHeader>; 2] {
        self.teams.clone()
    }

    /// Computes the 9 `PERSONAL` stat rows for `slot`, plus a 10th `"CONNECTION"` row
    /// (`ifs.MPLobby.qos_header`) when inspecting a human player in a network game
    /// (`personal(slot)`).
    fn personal(&self, slot: usize) -> Vec<PersonalStatRow> {
        let Some(ch) = self.characters.iter().find(|c| c.slot == slot) else {
            return Vec::new();
        };
        let labels = |kind: &str, key: &str| match kind {
            "class" => self.class_labels.get(key).cloned(),
            "weapon" => self.weapon_labels.get(key).cloned(),
            "vehicle" => self.vehicle_labels.get(key).cloned(),
            _ => None,
        };
        let mut rows = if self.family == GameFamily::Swbf2 {
            personal_stats_2005(ch, &self.characters, labels)
        } else {
            personal_stats(ch, &self.characters, labels)
        };
        if self.network && ch.human {
            rows.push(PersonalStatRow {
                key: "ifs.MPLobby.qos_header",
                label: "CONNECTION",
                value: bfe_render::hud_model2::captions::caption(link_label(&ch.link_kind)).to_string(),
            });
        }
        rows
    }

    fn awards(&self) -> Vec<AwardRow> {
        awards(&self.characters)
    }

    fn medals(&self, slot: usize) -> Vec<(&'static str, u8)> {
        self.characters.iter().find(|c| c.slot == slot).map(medal_rows).unwrap_or_default()
    }

    fn human_team(&self) -> i32 {
        self.human_team
    }

    fn state(&self) -> MatchStateFlags {
        self.state
    }

    fn next(&self) -> Option<&NextFoot> {
        self.next.as_ref()
    }

    fn can_restart(&self) -> bool {
        self.next.as_ref().map_or(self.can_restart, |next| next.press)
    }

    fn restart(&mut self) -> bool {
        if !self.can_restart() {
            return false;
        }
        self.restarted_count += 1;
        true
    }
}

/// Network player row carried in `NetworkEntitySummary`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NetworkPlayerRow {
    /// Network peer identifier assigned by the session host.
    pub peer_id: i32,
    /// Sanitized player display name (up to `ROSTER_NAME_BYTES = 32` UTF-8 bytes on the wire).
    pub name: String,
    /// Team number (`1` or `2`, or `0` when unspawned).
    pub team: i32,
    /// Active soldier ODF class name.
    pub class_name: String,
    /// Replicated world unit ID currently controlled by this player (`0` if unspawned/dead).
    pub unit_id: i32,
    /// Net or raw kills carried in the summary row.
    pub kills: i32,
    /// Total deaths carried in the summary row.
    pub deaths: i32,
    /// Command post captures (present in schema 5; zeroed by `decode` for schemas 1..4).
    pub captures: i32,
    /// Round-trip ping in milliseconds (present in schema 5; `None` in schemas 1..4).
    pub ping: Option<i32>,
}

/// Decoded network entity summary (schemas 1..5).
///
/// Represents a versioned world/roster/record summary datagram (`schema` 1: battle tickets & clocks;
/// 2: command post state; 3: authoritative human spawn state; 4: chunked character roster with
/// ping & link code; 5: chunked per-slot `CharacterRecord` tallies, favourites, and victims).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkEntitySummary {
    pub schema: u32,
    pub tick: u32,
    pub match_state: u32,
    pub winner_team: i32,
    pub tickets1: i32,
    pub tickets2: i32,
    pub players: Vec<NetworkPlayerRow>,
}

impl NetworkEntitySummary {
    /// Normalizes a network entity summary supporting schemas 1 through 5.
    ///
    /// Schemas 1..4 zero out `captures` and clear `ping` to `None`; schemas outside `1..=5` return `None`.
    pub fn decode(mut summary: Self) -> Option<Self> {
        if !(1..=5).contains(&summary.schema) {
            return None;
        }
        if summary.schema < 5 {
            for p in &mut summary.players {
                p.captures = 0;
                p.ping = None;
            }
        }
        Some(summary)
    }
}

#[cfg(test)]
mod tests_2005 {
    use super::*;

    fn entry(slot: usize, team: i32, name: &str) -> CharacterStatsEntry {
        CharacterStatsEntry { slot, team, name: name.into(), ..CharacterStatsEntry::default() }
    }

    #[test]
    fn the_2005_personal_stats_are_the_games_rows_with_hero_points_apart() {
        let mut aster = entry(0, 1, "Aster");
        (aster.points, aster.kills, aster.team_kills, aster.deaths) = (30, 12, 1, 4);
        aster.tally = BoardTally { flags: 2, hero_points: 18, medals: [0, 1, 0, 0, 0, 0, 2, 0, 0] };
        aster.record.slots[0].headshots = 3;
        aster.record.slots[0].victims.insert(1, 5);
        SlotRecord::add_time(&mut aster.record.slots[0].weapons, 10, "rep_weap_inf_rifle", Some("DC-15A"), 90.0);
        let mut wren = entry(1, 2, "Wren");
        wren.record.slots[1].victims.insert(0, 2);
        let all = [aster.clone(), wren];
        let rows = personal_stats_2005(&aster, &all, |_, _| None);
        let shown: Vec<(&str, &str)> = rows.iter().map(|r| (r.key, r.value.as_str())).collect();
        assert_eq!(shown, [
            ("ifs.stats.points", "12"),
            ("ifs.stats.hero_points", "18"),
            ("ifs.stats.kills", "10"),
            ("ifs.stats.deaths", "4"),
            ("", ""),
            ("ifs.stats.favclass", ""),
            ("ifs.stats.favweapon", "DC-15A 1:30"),
            ("ifs.stats.headshots", "3"),
            ("ifs.stats.nemesis", "Wren (2)"),
            ("ifs.stats.bait", "Wren (5)"),
        ]);
        assert_eq!(medal_rows(&aster), [("frenzy", 1), ("endurance", 2)]);
        assert_eq!(aster.to_score_row(false).flags, 2);
    }

    #[test]
    fn the_port_gives_a_2004_battle_its_own_rows_and_no_medals() {
        let mut port = WorldScoreboardPort::new();
        let mut one = entry(0, 1, "Aster");
        one.tally.medals[0] = 1;
        port.characters = vec![one];
        assert_eq!(port.personal(0)[0].key, PERSONAL[0].0);
        port.family = GameFamily::Swbf2;
        assert_eq!(port.personal(0)[0].key, PERSONAL_2005[0].0);
        assert_eq!(port.medals(0), [("gunslinger", 1)]);
    }
}
