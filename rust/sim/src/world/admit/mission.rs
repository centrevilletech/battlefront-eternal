//! Cold admission for a resolved 2005 mission on its authority.
use super::{sequence, AdmitError, Admitted, Options, Rows, Stage};
use crate::battle::rules::events::Reinforcements;
use crate::battle::rules::ModeParameters;
use crate::battle::script::{
    ScriptChain, ScriptChunk, ScriptRules, ScriptRulesConfig, ScriptTelemetryHandle,
    DEFAULT_SCRIPT_COMMAND_LIMIT, DEFAULT_SCRIPT_TIMER_LIMIT,
};
use crate::world::owner::World;
use bfe_content::battle::{Battle, Loader, MissionSides};
use bfe_content::files::Files;
use bfe_family::GameFamily;
use bfe_content::value::{Object, Value as ContentValue};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// Maximum per-army roster places admitted for a 2005 Conquest mission.
///
/// Each roster place reserves two body slots (live body + corpse), each body
/// emits a unit presentation field (`unit_field_largest(12) = 500` B plus wire
/// framing), and every place adds to the `schema = 5` player-record chunks
/// (`900` B framed into `1072` B datagram room, `Capacity::FULL.parts = 256`).
/// For a two-army Conquest map with remote droids, the default 50-mine and
/// 25-powerup pools, 8 four-seat vehicles, 16 interactive props and 6 command
/// posts, 36 units per army (`72` places -> `144` bodies + `144` remotes) fits
/// within both the 512-slot entity limit and the 256-part keyframe ceiling,
/// while 37 units per army crosses 256 parts. Every stock 2005 Conquest mission
/// declares 32 or fewer units per army.
pub const CONQUEST_MAX_ARMY_UNITS: u32 = 36;

/// Cold resources retained by a native host for this selection.
pub struct MissionResources {
    pub selection: MissionSelection,
    pub preferences: MissionPreferences,
    pub query: String,
    /// Movement ceiling composed by the authority before bodies are admitted, in metres.
    pub max_fly_height: f64,
    /// Identity of the exact bytes read to construct and replay this developer world.
    pub admission_digest: String,
    /// The ordered mission object used to build the authority and its local scene.
    pub mission_json: String,
    pub building_sources: Vec<usize>,
    pub definitions: bfe_content::defs::Defs,
    pub registry: bfe_content::Value,
}

struct AdmissionFiles<'a> {
    files: &'a dyn Files,
    reads: RefCell<BTreeMap<String, Option<[u8; 32]>>>,
}

impl Files for AdmissionFiles<'_> {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        let path = path.trim_start_matches('/');
        let bytes = self.files.read(path);
        // A mod's composed options and class rules are read for the play rules they give the
        // battle's definitions, which the fingerprint names; the record leaves them out, so a battle
        // without mods, or one whose rules only draw, admits as it did before they were read.
        if bfe_content::mod_rules::rules_path(path) {
            return bytes;
        }
        self.reads
            .borrow_mut()
            .entry(path.to_owned())
            .or_insert_with(|| bytes.as_ref().map(|b| Sha256::digest(b).into()));
        bytes
    }
}

impl AdmissionFiles<'_> {
    fn admission_digest(
        &self,
        selection: &MissionSelection,
        battle: bfe_content::mod_rules::battle::Rules,
        notify_override: Option<f64>,
    ) -> String {
        let mut hash = Sha256::new();
        hash.update(b"BFE prepared mission v1");
        for id in [
            selection.family.as_str(),
            &selection.map,
            &selection.era,
            &selection.mode,
        ] {
            hash.update((id.len() as u32).to_le_bytes());
            hash.update(id);
        }
        if let Some(flags) = battle.changes() {
            hash.update(b"battle-options");
            hash.update(flags);
        }
        if let Some(radius) = notify_override {
            hash.update(b"mission-vehicle-notify-radius");
            hash.update(radius.to_le_bytes());
        }
        for (path, body) in self.reads.borrow().iter() {
            hash.update(bfe_wide::Wide::from_u32(u32::try_from(path.len()).unwrap_or(u32::MAX)).to_le_bytes());
            hash.update(path);
            hash.update([u8::from(body.is_some())]);
            if let Some(bytes) = body {
                hash.update(bytes);
            }
        }
        format!("bfe-admission-sha256-{:x}", hash.finalize())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissionSelection {
    pub family: GameFamily,
    pub map: String,
    pub era: String,
    pub mode: String,
    pub seed: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MissionPreferences {
    pub assault_target: Option<u32>,
    pub bots_per_team: Option<u32>,
    /// The hero page's settings for a battle with heroes on (`None`: the game's Instant Action page as it opens).
    pub heroes: Option<crate::battle::rules::hero_award::HeroSettings>,
    /// Start a local developer session with its selected body already deployed.
    pub direct_spawn: bool,
    /// The battle's time limit in minutes (0: none), for Conquest, Hunt or Capture the Flag.
    pub time_limit_minutes: Option<u32>,
    /// Points or flag captures needed to win a scored battle.
    pub score_limit: Option<u32>,
    /// A Conquest battle's reinforcements as a percentage of the count its script sets.
    pub reinforcement_percent: Option<u32>,
    /// A network battle's spawn wave in seconds (the host's, 0 to 30; `None`: the game's 15 s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_wave_seconds: Option<u32>,
    /// The Instant Action player's career: how many of each 2005 medal his profile holds
    /// (none: a fresh career). Network battles do not read it.
    pub career: Option<[u16; 9]>,
    /// Offline preference for medal weapons. Network admission uses only the host composition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disable_award_weapons: Option<bool>,
}

/// The journal retains the resolved request and its native construction rows.
/// Replaying admission reads the same fingerprinted files and starts a fresh VM.
pub struct MissionJournal {
    /// An explicitly requested authored starting node in a direct local battle.
    local_spawn_path: Option<String>,
    pub selection: MissionSelection,
    pub preferences: MissionPreferences,
    pub options: Options,
    pub rows: Rows,
    pub resources: MissionResources,
}

impl MissionJournal {
    /// Recreate the selected authority, accepting only its original content and construction rows.
    pub fn replay(&self, files: &dyn Files) -> Result<(Box<World>, Admitted), AdmitError> {
        let mut world = World::new();
        world.units.spawn_path.clone_from(&self.local_spawn_path);
        let (admitted, journal, _) = admit_developer_mission(
            &mut world, files, &self.options, &self.selection, self.preferences,
        )?;
        if journal.resources.admission_digest != self.resources.admission_digest {
            return Err(error("mission replay content differs from its admission journal"));
        }
        compare_rows(&self.rows, &journal.rows)?;
        Ok((world, admitted))
    }
}

fn compare_rows(expected: &Rows, actual: &Rows) -> Result<(), AdmitError> {
    use super::rows::{units::call, Call};
    use crate::gen::{F3ColdStage, WorldTickSetup};

    // Native rows carry signed zeros and NaN payloads, including absent water levels.
    fn words_match(a: &[f64], b: &[f64]) -> bool {
        a.iter().map(|n| n.to_bits()).eq(b.iter().map(|n| n.to_bits()))
    }
    fn calls_match(a: &Call, b: &Call) -> bool {
        words_match(&a.args, &b.args) && words_match(&a.row, &b.row)
            && words_match(&a.heap, &b.heap) && a.scratch == b.scratch && a.strings == b.strings
    }
    let setup = |s: &WorldTickSetup| call(WorldTickSetup::WORDS, |r, h| s.put(r, h));
    if !calls_match(&setup(&expected.setup), &setup(&actual.setup)) {
        return Err(error("mission replay world setup differs"));
    }
    let cold = |s: &F3ColdStage| call(F3ColdStage::WORDS, |r, h| s.put(r, h));
    if expected.cold_stages.len() != actual.cold_stages.len()
        || !expected.cold_stages.iter().zip(&actual.cold_stages)
            .all(|(a, b)| calls_match(&cold(a), &cold(b))) {
        return Err(error("mission replay cold bodies differ"));
    }
    if expected.calls.len() != actual.calls.len() {
        return Err(error("mission replay stage count differs"));
    }
    for ((stage, calls), (other, replay)) in expected.calls.iter().zip(&actual.calls) {
        if stage != other || calls.len() != replay.len() {
            return Err(error(format!("mission replay stage differs at {stage:?}")));
        }
        for ((s, name, a), (t, other_name, b)) in calls.iter().zip(replay) {
            if s != t || name != other_name || !calls_match(a, b) {
                return Err(error(format!("mission replay call differs at {s:?}/{name}")));
            }
        }
    }
    Ok(())
}

fn error(message: impl Into<String>) -> AdmitError {
    AdmitError::Content {
        stage: Stage::Content,
        message: message.into(),
    }
}

/// The prepared bleed values of the mission's command posts, by name; a post prepared without them
/// keeps the game's own defaults (10 for each army side, 0 for the rest).
fn post_bleeds(world: &ContentValue) -> Vec<(std::rc::Rc<str>, [i32; 8])> {
    const DEFAULT: [i32; 8] = [0, 10, 10, 10, 10, 0, 10, 10];
    world.get("commandPosts").and_then(ContentValue::as_array).map_or(&[][..], |posts| &posts[..]).iter()
        .filter_map(|post| {
            let name = post.get("name").and_then(ContentValue::as_str)?;
            let mut bleed = DEFAULT;
            if let Some(values) = post.get("bleed").and_then(ContentValue::as_array) {
                for (slot, value) in bleed.iter_mut().zip(values) {
                    if let Some(n) = value.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= 1e6) {
                        *slot = n as i32;
                    }
                }
            }
            Some((std::rc::Rc::from(name), bleed))
        })
        .collect()
}

fn basename(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

impl MissionSelection {
    fn menu_title(&self, common: &ContentValue) -> String {
        let strings = common.get("strings");
        let label = |key: String| strings?.get(&bfe_content::zero_hash::fnv1a_hex(&key))?.as_str().filter(|s| !s.is_empty());
        let map = label(format!("mapname.name.{}", self.map));
        let mode_key = if self.mode == "eli" { "elimination" } else { &self.mode };
        let mode = label(format!("modename.name.{mode_key}"));
        format!("{} ({})", map.unwrap_or(&self.map), mode.unwrap_or(mode_key))
    }

    fn validate(&self, options: &Options) -> Result<(), AdmitError> {
        if self.family != GameFamily::Swbf2
            || self.family != options.family
            || self.mode != options.mode
            || options.practice_target.is_some()
            || self.map != options.map
            || self.seed != options.seed
            || !basename(&self.map)
            || self.era.is_empty()
            || !bfe_family::swbf2::valid_era(&self.era)
            || !match self.era.as_str() {
                "cw" => matches!(options.side.as_str(), "rep" | "cis"),
                "gcw" => matches!(options.side.as_str(), "all" | "imp"),
                _ => matches!(options.side.as_str(), "rep" | "cis" | "all" | "imp"),
            }
            // Every mode of the 2005 game is its mission scripts: the prepared mission manifest
            // of this era and mode, read next, decides whether the mission exists.
            || !basename(&self.mode)
        {
            return Err(error("invalid scripted mission selection"));
        }
        Ok(())
    }

    /// Check a catalog entry's complete script chain without constructing
    /// an authority. A menu may read a mod before the map is composed.
    pub fn verify_manifest(&self, files: &dyn Files, map: Option<&Value>) -> Result<String, AdmitError> {
        if map.is_some_and(|m| m["family"] != self.family.as_str() || m["name"] != self.map) {
            return Err(error("mission entry is absent from the selected world"));
        }
        self.read_scripts(files, map).map(|(chain, _)| chain.entry)
    }

    pub(crate) fn read_chain(
        &self,
        files: &dyn Files,
        map: &Value,
    ) -> Result<(ScriptChain, Vec<String>), AdmitError> {
        self.read_scripts(files, Some(map)).map_err(|failure| match failure {
            AdmitError::Content { stage, message } => AdmitError::Content {
                stage, message: format!("prepared mission scripts: {message}"),
            },
            other => other,
        })
    }

    fn read_scripts(
        &self,
        files: &dyn Files,
        map: Option<&Value>,
    ) -> Result<(ScriptChain, Vec<String>), AdmitError> {
        let path = format!("maps/{}/scripts/{}-{}.json", self.map, self.era, self.mode);
        let bytes = files
            .read(&path)
            .ok_or_else(|| error(format!("missing mission manifest {path}")))?;
        if bytes.len() > 64 * 1024 {
            return Err(error("mission manifest too large"));
        }
        let manifest: Value = serde_json::from_slice(&bytes).map_err(|e| error(format!("invalid mission manifest {path}: {e}")))?;
        if manifest["version"] != 1
            || manifest["family"] != self.family.as_str()
            || manifest["map"] != self.map
            || manifest["era"] != self.era
            || manifest["mode"] != self.mode
        {
            return Err(error("mission manifest does not match selection"));
        }
        let entry = manifest["entry"]
            .as_str()
            .filter(|s| basename(s))
            .ok_or_else(|| error("invalid mission entry"))?;
        if let Some(reason) = manifest["scripts"][0].get("error").and_then(Value::as_str) {
            return Err(error(format!("mission entry {entry} unavailable: {reason}")));
        }
        let trace = manifest["chunks"]
            .as_array()
            .ok_or_else(|| error("invalid mission chunk list"))?;
        if trace.first().and_then(Value::as_str) != Some(entry) || trace.len() > 256 {
            return Err(error("invalid mission chunk order or count"));
        }
        let rows = manifest["scripts"]
            .as_array()
            .filter(|rows| rows.len() <= 512)
            .ok_or_else(|| error("invalid script records"))?;
        if !rows.first().is_some_and(|row| row["id"] == entry && row.get("error").is_none()) {
            return Err(error("prepared script records must start with the mission entry"));
        }
        if let Some(map) = map {
            let mission = &map["missions"][entry];
            if mission["scriptManifest"] != path || mission["scripts"] != manifest["scripts"] {
                return Err(error("mission script references do not match"));
            }
            if mission.get("era").is_some_and(|v| v != &self.era)
                || mission.get("mode").is_some_and(|v| v != &self.mode)
            {
                return Err(error("map mission does not match selection"));
            }
        }
        let mut chunks: Vec<ScriptChunk> = Vec::new();
        let mut by_name = BTreeMap::new();
        let mut bodies: BTreeMap<&str, Rc<[u8]>> = BTreeMap::new();
        let mut order = Vec::new();
        let mut total = 0usize;
        for row in rows {
            let name = row["id"]
                .as_str()
                .filter(|s| basename(s))
                .ok_or_else(|| error("invalid script identifier"))?;
            if !row["name"].as_str().is_some_and(|s| s.eq_ignore_ascii_case(name))
                || !row["archive"].as_str().is_some_and(|s| !s.is_empty())
            {
                return Err(error("invalid prepared script name or archive"));
            }
            if let Some(failure) = row.get("error") {
                if !failure.as_str().is_some_and(|s| !s.is_empty())
                    || ["file", "length", "sha256"].iter().any(|key| row.get(*key) != Some(&Value::Null))
                {
                    return Err(error("invalid unresolved script request"));
                }
                continue;
            }
            let hash = row["sha256"]
                .as_str()
                .filter(|s| {
                    s.len() == 64
                        && s.bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
                .ok_or_else(|| error("invalid script hash"))?;
            let file = format!("scripts/{hash}.luac");
            if row["file"] != file
                || trace.get(order.len()).and_then(Value::as_str) != Some(name)
            {
                return Err(error("invalid script record order or path"));
            }
            order.push(name.to_string());
            let length = row["length"]
                .as_u64()
                .ok_or_else(|| error("missing script length"))?;
            if let Some(previous) = by_name.insert(name, (length, hash)) {
                if previous != (length, hash) {
                    return Err(error("conflicting repeated script reference"));
                }
                continue;
            }
            let bytes = if let Some(body) = bodies.get(hash) {
                Rc::clone(body)
            } else {
                let body = files
                    .read(&file)
                    .ok_or_else(|| error(format!("missing script {name}")))?;
                total = total.saturating_add(body.len());
                if total > 16 * 1024 * 1024 || format!("{:x}", Sha256::digest(&body)) != hash {
                    return Err(error("mission script size or digest mismatch"));
                }
                bfe_script::load_chunk(&body).map_err(|e| error(format!("{name}: {e}")))?;
                bodies.insert(hash, body.clone());
                body
            };
            if usize::try_from(length).ok() != Some(bytes.len()) {
                return Err(error("mission script length mismatch"));
            }
            chunks.push(ScriptChunk {
                name: name.to_owned(),
                bytes,
            });
        }
        if order.len() != trace.len() {
            return Err(error("incomplete script chain"));
        }
        let mut chain = ScriptChain::new(entry, chunks);
        if let Some(paths) = manifest.get("presentFiles") {
            let mut names: Vec<String> = serde_json::from_value(paths.clone()).map_err(|_| error("invalid file probe list"))?;
            names.sort();
            names.dedup();
            chain.present_files = names.into();
        }
        Ok((chain, order))
    }
}

/// Any scripted map can run out of identities, entity slots or keyframe parts.
/// Budget the placed objects and equipment before assigning class quotas.
/// Session admission still checks the constructed world's full census and keyframe.
fn roster_limit(
    battle: &Battle, mode: &str, buildings: &[usize], teams: &ContentValue, scale: f64, ceiling: u32, network: bool,
) -> Result<u32, AdmitError> {
    let hulls = match &battle.vehicle_def {
        Some(data) => super::rows::fleet::hulls(data, &battle.world)?.len(),
        None => 0,
    };
    let instances = battle.props.as_ref().and_then(|p| p.get("instances"))
        .and_then(ContentValue::as_array).unwrap_or(&[]);
    let turrets = buildings.iter().filter(|&&i| {
        instances[i].get("base").and_then(ContentValue::as_str) == Some("armedbuilding")
    }).count();
    // Fleet registration gives a target to each turret, destructible
    // building and command post. Slot zero and the viewpoint precede them.
    let objectives = buildings.iter().filter(|&&i| matches!(
        instances[i].get("base").and_then(ContentValue::as_str), Some("commandpost" | "destructablebuilding")
    )).count();
    let fixed_ids = 2 + hulls + turrets + objectives;
    let mut remotes = false;
    let mut portable = false;
    let mut weapons = 0;
    for side in &battle.sides {
        let Some(units) = side.units.as_object() else { continue };
        for unit in units.values() {
            for key in ["weapons", "awardWeapons"] {
                let list = unit.get(key).and_then(ContentValue::as_array).unwrap_or(&[]);
                for weapon in list {
                    remotes |= super::rows::recon::droid_of(weapon).is_some();
                    portable |= weapon.get("item").and_then(|item| item.get("base"))
                        .and_then(ContentValue::as_str) == Some("portableturret");
                }
            }
            weapons = weapons.max(super::session::largest_arsenal(unit));
        }
    }
    let pool = if portable { crate::items::TURRET_POOL as usize } else { 0 };
    let items = super::session::item_capacity(battle, pool) as usize;
    let seats = battle.vehicle_def.as_ref().and_then(|v| v.get("classes"))
        .and_then(ContentValue::as_object).into_iter().flat_map(|classes| classes.values())
        .map(|v| v.get("seats").and_then(ContentValue::as_array).map_or(0, <[ContentValue]>::len))
        .max().unwrap_or(0);
    let map = battle.swbf2.as_ref().map(|data| &data.map_admission);
    let counts = super::session::FieldCounts {
        weapons,
        both_sides: super::session::both_sides(!network),
        props: buildings.len(),
        asteroids: crate::wire::world_anim::asteroids::count(battle),
        animations: instances.iter().filter(|v| matches!(v.get("base").and_then(ContentValue::as_str),
            Some("animatedprop" | "door"))).count(),
        traps: buildings.iter().filter(|&&i| instances[i].get("base").and_then(ContentValue::as_str) == Some("trap")).count(),
        posts: battle.world.get("commandPosts").and_then(ContentValue::as_array).map_or(0, <[ContentValue]>::len),
        // Either army can field a specialist once the roster is composed.
        specialists: Some(2),
        world_anims: map.is_some_and(|m| !m.world_animations.groups.is_empty()),
        space: map.is_some_and(|m| !m.has_terrain),
        one_flag: mode == "1flag",
    };
    let bounds = crate::wire::bounds::for_battle(battle.family, &battle.map_data).map_err(error)?;
    let capacity = crate::wire::bounds::Capacity::FULL;
    Ok(army_limit(teams, scale, ceiling, |places| {
        // Each roster place can have a soldier and a corpse, each with a remote.
        let bodies = 2 * places;
        let producers = counts.producers(battle, places + 1, bodies, hulls);
        let census = crate::wire::bounds::Census {
            bodies, hulls, items, turrets, remotes: if remotes { bodies } else { 0 },
            fields: producers.iter().map(|p| p.count).sum(),
            // Warm stock is limited to leave one new id per place (stock::build).
            identities: fixed_ids + bodies,
        };
        // roster::create_with removes the dormant viewpoint from its team,
        // then fills its place. The original Character remains in the battle
        // summaries and mission records, without needing another body slot.
        census.check(capacity).is_ok() && census.check_keyframe(&producers, seats, &bounds, capacity).is_ok()
    }))
}

/// Match the battle-size multiplier in spawning::new_spawning before the roster exists.
pub(super) fn scaled_places(count: u32, scale: f64) -> usize {
    if count == 0 || scale == 0.0 { 0 } else { (jsrt::js_round(f64::from(count) * scale) as usize).max(1) }
}

/// Keep a common ceiling for the two armies, preserving smaller teams and local factions.
fn army_limit(teams: &ContentValue, scale: f64, ceiling: u32, fits: impl Fn(usize) -> bool) -> u32 {
    let scaled = |n| scaled_places(n, scale);
    let mut armies = [0; 2];
    let mut locals = 0;
    for (id, row) in teams.as_object().expect("team rows").entries() {
        let units = row.get("units").and_then(ContentValue::as_f64).unwrap_or_default() as u32;
        match id {
            "1" => armies[0] = units,
            "2" => armies[1] = units,
            _ => locals += scaled(units),
        }
    }
    // If no positive roster fits, let normal admission report the full census.
    let largest = ceiling.min(armies[0].max(armies[1]));
    (1..=largest).rev().find(|&limit| {
        fits(locals + scaled(armies[0].min(limit)).max(1) + scaled(armies[1].min(limit)).max(1))
    }).filter(|&limit| limit < largest).unwrap_or(ceiling)
}

/// AddUnitClass uses -1 for no guaranteed places. Match the wave allocator,
/// preserving the explicit maximum (including a specialist's single place).
fn class_limits(minimum: i32, maximum: Option<i32>, population: u32) -> Result<(u32, u32), AdmitError> {
    let max = maximum.unwrap_or(population as i32);
    if minimum < -1 || max < 0 {
        return Err(error("invalid class limits"));
    }
    let limit = (max as u32).min(population);
    Ok(((minimum.max(0) as u32).min(limit), limit))
}

/// Shared Space Assault scripts may name hangars absent from this layout.
/// Register every authored match, retaining the refusal for an unusable list.
fn landing_regions(names: &[String], campaign: bool, mut register: impl FnMut(&str) -> bool) -> Result<(), AdmitError> {
    let mut registered = false;
    for name in names {
        registered |= register(name);
    }
    if !campaign && !registered {
        if let Some(name) = names.first() {
            return Err(error(format!("unknown landing region {name}")));
        }
    }
    Ok(())
}

// Some add-ons declare extra guards or specialists even on maps that do
// not load their side package, or only supply a model name. Resolve the
// script list once so spawning, deployment and the wire roster agree.
fn retain_infantry(team: &mut crate::battle::script::state::TeamSetup, roster: &bfe_content::battle::RosterReport) {
    team.classes.retain(|class| {
        roster.classes.iter().find(|entry| entry.class == class.class_name)
            .is_some_and(|entry| entry.has_actor && matches!(entry.base.as_str(), "soldier" | "walkerdroid"))
    });
}

// Keep file paths out of the deterministic script notes. Only the log and
// admission error need to distinguish a missing class from a missing body.
fn unavailable_infantry(
    battle: &Battle,
    roster: &bfe_content::battle::RosterReport,
    reads: &[crate::battle::script::state::DataFileRequest],
    name: &str,
) -> String {
    if let Some(entry) = roster.classes.iter().find(|entry| entry.class == name) {
        let file = format!("sides/{}/units.json", entry.side);
        if !matches!(entry.base.as_str(), "soldier" | "walkerdroid") {
            return format!("{file} has non-infantry or unresolved base {:?}", entry.base);
        }
        return format!("{file} has no actor for model {:?}", entry.model.as_deref().unwrap_or("<unset>"));
    }
    let files = battle.sides.iter().map(|side| format!("sides/{}/units.json", side.name))
        .collect::<Vec<_>>().join(", ");
    // An optional file missing at preparation time has no prepared side.
    // Use the live script's spelling even for a renamed or nested archive.
    let archives: Vec<_> = reads.iter().filter_map(|read| {
        let path = read.path.split(';').next()?;
        path.split([':', '/', '\\']).any(|part| ["side", "sides", "entity"].iter()
            .any(|folder| part.eq_ignore_ascii_case(folder))).then_some(path)
    }).collect();
    format!("absent from the selected packages in {files} (army reads {archives:?})")
}

// The script's first slot can be an optional specialist or a walker droid.
// Only an implicit selection may move to another slot, and only within the
// player's declared team. Explicit choices keep the normal admission checks.
fn load_starting_battle<'a>(
    classes: &'a [crate::battle::script::state::UnitClassSetup],
    requested: Option<&str>,
    mut load: impl FnMut(&str) -> Result<Battle, AdmitError>,
) -> Result<(&'a str, Battle), AdmitError> {
    let mut checked = |name: &str| {
        if !basename(name) { return Err(error("invalid mission class")); }
        load(name)
    };
    let mut names = classes.iter().map(|c| c.class_name.as_str());
    if let Some(unit) = requested {
        let selected = names.find(|name| name.eq_ignore_ascii_case(unit))
            .ok_or_else(|| error("selected class is outside the mission roster"))?;
        return Ok((selected, checked(selected)?));
    }
    let first = names.next().ok_or_else(|| error("selected team has no classes"))?;
    let battle = checked(first)?;
    let roster = battle.roster_report().ok_or_else(|| error("missing prepared roster"))?;
    let available = |name: &str| roster.classes.iter().find(|entry| entry.class == name)
        .is_some_and(|entry| entry.has_actor && entry.base == "soldier");
    if !available(first) {
        if let Some(selected) = names.find(|name| available(name)) {
            // Load the same packages in the same order as a client using
            // the final query. Release the first world's buffers first.
            drop(battle);
            return Ok((selected, checked(selected)?));
        }
    }
    Ok((first, battle))
}

fn team_rows(
    rules: &ScriptRules,
    battle: &Battle,
    limit: u32,
    local_limit: u32,
    reason: &str,
) -> Result<(ContentValue, Vec<String>), AdmitError> {
    let host = rules.host();
    let roster = battle.roster_report()
        .ok_or_else(|| error("missing prepared roster"))?;
    let mut teams = Object::new();
    let mut notes = Vec::new();
    for (&id, team) in &host.setup.teams {
        if !(1..=7).contains(&id) {
            return Err(error("invalid mission team"));
        }
        let declared = team.unit_count.unwrap_or(0);
        if id > 2 && team.classes.is_empty() {
            continue;
        }
        // The primary armies have separate places for reserves. Local
        // teams have no player reserve and keep their population setting.
        let population = declared.min(if id <= 2 { limit } else { local_limit });
        if population > 64
            || team.classes.is_empty()
            || team.classes.len() > crate::battle::spawning::CLASS_CAPACITY
        {
            return Err(error("unsupported mission roster size"));
        }
        let mut quotas = Vec::with_capacity(team.classes.len());
        let mut limits = Vec::with_capacity(team.classes.len());
        for class in &team.classes {
            if !basename(&class.class_name) {
                return Err(error("invalid mission class"));
            }
            let (min, max) = class_limits(class.min_units, class.max_units, population)?;
            quotas.push(min);
            limits.push(max);
        }
        let class_places = population.min(limits.iter().sum());
        // Class maxima govern simultaneous deployments. A primary army
        // keeps its reserve characters even when every class is full.
        let places = if id <= 2 { population } else { class_places };
        if places < declared {
            let reason = if places < population { "class maxima" }
                else if id > 2 { "local AI limit" } else { reason };
            notes.push(format!("team {id}: {declared} declared, {places} places before scaling ({reason})"));
        }
        if class_places < places {
            notes.push(format!("team {id}: {places} roster places, {class_places} deployable under class maxima"));
        }
        // When admission shrinks the roster, share the available
        // places between the declared minimums before filling flexible slots.
        let minimums = quotas.clone();
        quotas.fill(0);
        let mut left = class_places;
        while left > 0 && quotas.iter().zip(&minimums).any(|(n, min)| n < min) {
            for (n, min) in quotas.iter_mut().zip(&minimums) {
                if left > 0 && *n < *min {
                    *n += 1;
                    left -= 1;
                }
            }
        }
        while left > 0 {
            for (quota, max) in quotas.iter_mut().zip(&limits) {
                if left > 0 && *quota < *max {
                    *quota += 1;
                    left -= 1;
                }
            }
        }
        let slots: Vec<ContentValue> = team.classes.iter().zip(quotas).map(|(class, count)| {
            ContentValue::Array(Rc::new(vec![
                ContentValue::str(&class.class_name),
                ContentValue::Number(count.into()),
            ]))
        }).collect();
        let tickets = team.initial_reinforcements.map(|t| match t {
            Reinforcements::Finite(n) => f64::from(n),
            Reinforcements::Unlimited => -1.0,
        });
        let mut row = Object::from_written(vec![
            ("name".into(), team.name.as_deref().map_or(ContentValue::Null, ContentValue::str)),
            ("classes".into(), ContentValue::Array(Rc::new(slots))),
            ("units".into(), ContentValue::Number(places.into())),
            ("reinforcements".into(), tickets.map_or(ContentValue::Null, ContentValue::Number)),
        ]);
        // The hero the script names for the team (SetHeroClass), when its class is prepared: the shared
        // hero rules field it.
        if let Some(hero) = mission_hero(host, id, roster) {
            row.set("hero".into(), ContentValue::str(hero));
        }
        teams.set(id.to_string().into(), ContentValue::Object(Rc::new(row)));
    }
    Ok((ContentValue::Object(Rc::new(teams)), notes))
}

/// The team's hero from the script's SetHeroClass, when the battle prepared that class.
fn mission_hero<'a>(host: &'a crate::battle::script::state::HostState, team: i32, roster: &bfe_content::battle::RosterReport) -> Option<&'a str> {
    let (_, class) = host.post_rules.heroes.iter().find(|(t, _)| *t == team)?;
    roster.classes.iter().find(|entry| entry.class.eq_ignore_ascii_case(class))
        .filter(|entry| entry.has_actor && matches!(entry.base.as_str(), "soldier" | "walkerdroid"))
        .map(|_| class.as_ref())
}

/// A human can earn the team's hero with the AI population turned off.
/// The mission has already checked each named hero against its prepared classes.
fn admit_player_heroes(spawning: &mut crate::gen::Spawning) {
    for team in spawning.teams.iter_mut().skip(1).take(2) {
        let Some(name) = team.hero_class else { continue };
        if team.classes.len() < crate::battle::spawning::CLASS_CAPACITY && team.hero_count == 0. {
            team.classes.push(crate::gen::SpawnClass { name, target: 0., hero: true });
            team.hero_count = 1.;
            spawning.heroes = true;
        }
    }
}

/// Display facts resolved from the mission's load scripts during admission.
pub struct SceneSetup {
    pub asteroid_fills: Vec<bfe_content::asteroids::Fill>,
    pub skin_requests: Vec<String>,
    pub side_reads: Vec<String>,
    pub factions: [Option<String>; 2],
    pub camera_shots: ContentValue,
    pub bird_flock: Option<ContentValue>,
    /// Each team's name and how the teams regard each other, in the form of a composed mission.
    pub team_sides: ContentValue,
}

fn team_relations(setup: &crate::battle::script::state::LoadSetup) -> ContentValue {
    ContentValue::Array(Rc::new(setup.team_relations.iter().map(|&(team, other, value)| {
        ContentValue::Array(Rc::new([team, other, i32::from(value)].map(|n| ContentValue::Number(n.into())).to_vec()))
    }).collect()))
}

fn team_sides(setup: &crate::battle::script::state::LoadSetup) -> ContentValue {
    let object = |rows| ContentValue::Object(Rc::new(Object::from_written(rows)));
    let names = setup.teams.iter().filter_map(|(id, team)| {
        Some((id.to_string().into(), object(vec![("name".into(), ContentValue::str(team.name.as_deref()?))])))
    }).collect();
    object(vec![("teams".into(), object(names)), ("relations".into(), team_relations(setup))])
}

fn army_reads(map: &Value, entry: &str, setup: &crate::battle::script::state::LoadSetup) -> Vec<String> {
    if map["missions"][entry].get("sideReads").is_none() {
        return Vec::new();
    }
    setup.data_files.iter().map(|read| read.path.clone()).collect()
}

/// A type table alone does not ask for a flock. The signed height stays
/// separate from vehicle limits and is passed only to the scene.
fn bird_flock(setup: &crate::battle::script::state::BirdSetup) -> Option<ContentValue> {
    let height = setup.min_height?;
    let types: Vec<_> = setup.types.iter().flatten().map(|(kind, scale)| {
        ContentValue::Object(Rc::new(Object::from_written(vec![
            ("name".into(), ContentValue::str(kind)),
            ("scale".into(), ContentValue::Number((*scale).into())),
        ])))
    }).collect();
    if types.is_empty() { return None; }
    Some(ContentValue::Object(Rc::new(Object::from_written(vec![
        ("minHeight".into(), ContentValue::Number(height.into())),
        ("types".into(), ContentValue::Array(Rc::new(types))),
    ]))))
}

/// GetPathPoint can retain a numeric handle from ScriptInit until a later
/// SpawnCharacter call. Compose the table once, before any script runs. The
/// ordinary deployment list contains only paths already used by a post.
fn script_spawn_paths(map: &Value, entry: &str) -> Vec<(String, Vec<[f64; 4]>)> {
    let mut sources = vec![map];
    if let Some(layers) = map["layers"].as_object() {
        let mut active: Vec<&str> = Vec::new();
        for read in map["missions"][entry]["layers"].as_array().into_iter().flatten() {
            let Some(wanted) = read.as_str() else { continue };
            let Some(key) = bfe_content::map::resolve_layer_name(
                wanted,
                layers.iter().map(|(k, v)| (k.as_str(), v["name"].as_str(), v["hash"].as_str())),
                map["layerIndex"].as_object().into_iter().flatten()
                    .filter_map(|(k, v)| Some((k.as_str(), v.as_str()?))),
            ) else { continue };
            if !active.iter().any(|s| s.eq_ignore_ascii_case(key)) {
                active.push(key);
                sources.push(&layers[key]);
            }
        }
    }
    // The game searches its paths in load order and takes the first of a
    // name, in any letter case, even when that one has no points.
    enum PathRows<'a> { Nodes(&'a Value), Points(&'a Value) }
    let mut selected = BTreeMap::new();
    for path in sources.iter().flat_map(|source| source["paths"].as_array().into_iter().flatten()) {
        if let Some(name) = path["name"].as_str() {
            selected.entry(name.to_ascii_lowercase()).or_insert(PathRows::Nodes(&path["nodes"]));
        }
    }
    // Maps may supply only the compact table. Keep those script paths,
    // without replacing even an empty first definition in the ordered list.
    for source in sources {
        for (name, rows) in source["spawns"].as_object().into_iter().flatten() {
            selected.entry(name.to_ascii_lowercase()).or_insert(PathRows::Points(rows));
        }
    }
    selected.into_iter().filter_map(|(name, path)| {
        let rows = match path { PathRows::Nodes(v) | PathRows::Points(v) => v.as_array()? };
        let points = rows.iter().map(|node| {
            if matches!(path, PathRows::Points(_)) {
                let yaw = node.get(3).map_or(Some(0.), Value::as_f64)?;
                return Some([node[0].as_f64()?, node[1].as_f64()?, node[2].as_f64()?, yaw]);
            }
            let [position, rotation] = [&node["position"], &node["rotation"]];
            let yaw = 2. * bfe_content::js::js_atan2(rotation[2].as_f64()?, rotation[0].as_f64()?);
            Some([position[0].as_f64()?, position[1].as_f64()?, position[2].as_f64()?, yaw])
        }).collect::<Option<Vec<_>>>()?;
        (!points.is_empty()).then_some((name, points))
    }).collect()
}

fn camera_shots(shots: &[[f64; 7]]) -> ContentValue {
    let numbers = |values: &[f64]| ContentValue::Array(Rc::new(values.iter().copied().map(ContentValue::Number).collect()));
    let mut cameras = Vec::with_capacity(shots.len());
    for &[w, x, y, z, px, py, pz] in shots {
        let length = w.hypot(x).hypot(y).hypot(z);
        if length == 0. { continue; }
        cameras.push(ContentValue::Object(Rc::new(Object::from_written(vec![
            ("position".into(), numbers(&[px, py, pz])),
            ("quaternion".into(), numbers(&[x / length, y / length, z / length, w / length])),
        ]))));
    }
    ContentValue::Array(Rc::new(cameras))
}

/// Team names used to attach a mission's vehicles to their pads.
pub fn team_factions(files: &dyn Files, selection: &MissionSelection) -> Result<[Option<String>; 2], AdmitError> {
    Ok(scene_setup(files, selection)?.factions)
}

fn mission_world(files: &dyn Files, selection: &MissionSelection) -> Result<Value, AdmitError> {
    let path = format!("maps/{}/map.json", selection.map);
    let raw = files.read(&path).ok_or_else(|| error("missing mission world"))?;
    let map: Value = serde_json::from_slice(&raw).map_err(|e| error(format!("{path}: {e}")))?;
    if map["family"] != "swbf2" || map["name"] != selection.map {
        return Err(error("mission entry is absent from the selected world"));
    }
    Ok(map)
}

/// A joined client loads its scene from the same fingerprinted mission scripts as the authority.
pub fn scene_setup(files: &dyn Files, selection: &MissionSelection) -> Result<SceneSetup, AdmitError> {
    let map = mission_world(files, selection)?;
    let (chain, order) = selection.read_chain(files, &map)?;
    let mut fresh = World::new();
    let mut rules = ScriptRules::with_goal_handles(
        chain,
        ScriptRulesConfig { network: true, seed: selection.seed, world_filename: selection.map.clone(), ..Default::default() },
        fresh.goal_handles(),
    )
    .map_err(|e| error(e.to_string()))?;
    rules.host_mut().spawn_paths = script_spawn_paths(&map, &order[0]);
    rules.run_load().map_err(|e| error(e.to_string()))?;
    let setup = &rules.host().setup;
    if !rules.matches_prepared_load(&order).map_err(|e| error(e.to_string()))? {
        return Err(error("executed mission setup differs from prepared chain"));
    }
    Ok(SceneSetup {
        asteroid_fills: rules.host().asteroid_fills.clone(),
        skin_requests: rules.host().skin_requests.clone(),
        side_reads: army_reads(&map, &order[0], setup),
        factions: [1, 2].map(|team| setup.teams.get(&team).and_then(|t| t.name.clone())),
        camera_shots: camera_shots(&setup.camera_shots),
        bird_flock: bird_flock(&rules.host().birds),
        team_sides: team_sides(setup),
    })
}

pub fn admit_developer_mission(
    world: &mut World,
    files: &dyn Files,
    options: &Options,
    selection: &MissionSelection,
    preferences: MissionPreferences,
) -> Result<(Admitted, MissionJournal, ScriptTelemetryHandle), AdmitError> {
    admit_developer_mission_announcing(world, files, options, selection, preferences, &mut |_, _| {})
}

/// [`admit_developer_mission`], telling `announce` the mission's query and
/// its description (the JSON its journal keeps) as soon as the mission script
/// has composed them, before the world is built: a client reads the battle's
/// scene from them while the rest of the admission runs.
pub fn admit_developer_mission_announcing(
    world: &mut World,
    files: &dyn Files,
    options: &Options,
    selection: &MissionSelection,
    preferences: MissionPreferences,
    announce: &mut dyn FnMut(&str, &str),
) -> Result<(Admitted, MissionJournal, ScriptTelemetryHandle), AdmitError> {
    selection.validate(options)?;
    let mut rows = Rows::default();
    let (admitted, telemetry, resources) = prepare(
        world,
        files,
        options,
        selection,
        preferences,
        false,
        announce,
        |w, content, files, opt| sequence::run_into(w, &content, files, opt, &mut rows),
    )?;
    Ok((
        admitted,
        MissionJournal {
            local_spawn_path: world.units.spawn_path.clone(),
            selection: selection.clone(),
            preferences,
            options: options.clone(),
            rows,
            resources,
        },
        telemetry,
    ))
}

pub(super) fn prepare<T>(
    world: &mut World,
    files: &dyn Files,
    options: &Options,
    selection: &MissionSelection,
    preferences: MissionPreferences,
    network: bool,
    announce: &mut dyn FnMut(&str, &str),
    construct: impl FnOnce(
        &mut World,
        bfe_content::content::Content,
        &dyn Files,
        &Options,
    ) -> Result<T, AdmitError>,
) -> Result<(T, ScriptTelemetryHandle, MissionResources), AdmitError> {
    selection.validate(options)?;
    if !world.can_admit_mission() {
        return Err(error("mission requires a fresh authority"));
    }
    if preferences
        .assault_target
        .is_some_and(|v| v == 0 || v > crate::battle::script::adapter::MAX_EXACT_LUA_HANDLE)
        || preferences.bots_per_team.is_some_and(|v| v > 64)
        || preferences.time_limit_minutes.is_some_and(|v| v > 600)
        || preferences.score_limit.is_some_and(|v| v == 0 || v > 100_000)
        || preferences.reinforcement_percent.is_some_and(|v| v == 0 || v > 1000)
        || preferences.heroes.is_some_and(|h| !h.valid())
    {
        return Err(error("invalid mission preferences"));
    }
    let tracked = AdmissionFiles {
        files,
        reads: RefCell::new(BTreeMap::new()),
    };
    let map = mission_world(&tracked, selection)?;
    let (chain, order) = selection.read_chain(&tracked, &map)?;
    let mut fresh = World::new();
    if !network && preferences.direct_spawn {
        fresh.units.spawn_path.clone_from(&world.units.spawn_path);
    }
    fresh.battle.goal_handles = Some(world.goal_handles());
    // A battle's own limits go to its mode's script functions; a battle without them is as before.
    let mode = selection.mode.as_str();
    let seconds = |minutes: u32| minutes.saturating_mul(60);
    let mut rules = ScriptRules::with_goal_handles(
        chain,
        ScriptRulesConfig {
            network,
            network_wave_seconds: preferences.spawn_wave_seconds,
            seed: selection.seed,
            assault_num_bots: preferences.bots_per_team,
            assault_score_limit: preferences.assault_target.or(preferences.score_limit.filter(|_| matches!(mode, "ass" | "eli"))),
            hunt_score_limit: preferences.score_limit.filter(|_| mode == "hunt"),
            uber_score_limit: preferences.score_limit.filter(|_| mode == "xl"),
            hunt_max_time_limit: preferences.time_limit_minutes.filter(|_| mode == "hunt").map(seconds),
            is_campaign: mode == "c",
            world_filename: selection.map.clone(),
            ..Default::default()
        },
        fresh.goal_handles(),
    )
    .map_err(|e| error(e.to_string()))?;
    // Record only the resulting play rules. The same files also contain local HUD and audio choices.
    let battle_rules = bfe_content::mod_rules::battle::Rules::read(
        files, if network { None } else { preferences.disable_award_weapons },
    );
    let conquest = matches!(mode, "con" | "conquest");
    if conquest {
        let limits = &mut rules.host_mut().mode_limits;
        limits.conquest_max_time_limit = preferences.time_limit_minutes.map(seconds);
        limits.reinforcement_percent = preferences.reinforcement_percent.filter(|pct| *pct != 100);
    } else if matches!(mode, "ctf" | "1flag") {
        let limits = &mut rules.host_mut().mode_limits;
        limits.ctf_capture_limit = preferences.score_limit;
        limits.ctf_max_time_limit = preferences.time_limit_minutes.map(seconds);
    } else if mode == "xl" {
        rules.host_mut().mode_limits.uber_score_limit = preferences.score_limit;
    }
    rules.host_mut().spawn_paths = script_spawn_paths(&map, &order[0]);
    let refused = || {
        let common = files.read("common/common.json").and_then(|bytes| bfe_content::json::parse_bytes(&bytes).ok());
        let title = selection.menu_title(common.as_ref().unwrap_or(&ContentValue::Null));
        AdmitError::MissionSetup(ScriptRules::startup_message(Some(&title)))
    };
    if let Err(e) = rules.run_load() {
        if rules.setup_failure().is_some() { return Err(refused()); }
        return Err(error(e.to_string()));
    }
    if !rules.matches_prepared_load(&order).map_err(|e| error(e.to_string()))? {
        return Err(error("executed mission setup differs from prepared chain"));
    }
    let setup = &rules.host().setup;
    // The player's team is the one the script names after his side (many missions put the
    // Republic or the Alliance on team 2); a mission naming neither side keeps the usual order.
    let named = setup.teams.iter()
        .find(|(_, team)| team.name.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(&options.side)))
        .map(|(number, _)| *number);
    // Campaigns start on the objective container's primary team. The launcher's
    // era default can name the opposing faction (e.g. Republic on Kamino).
    // Preserve explicit class choices and the network rotation's side.
    let own = if mode == "c" && !network && options.unit.is_none() {
        setup.attacking_team.unwrap_or(rules.host().config.own_team)
    } else {
        named.unwrap_or(if matches!(options.side.as_str(), "cis" | "imp") { 2 } else { 1 })
    };
    let wave = crate::battle::spawning::mission::wave_rule(setup.spawn_wave_delay.unwrap_or(10.0), network, preferences.spawn_wave_seconds).0;
    let stagger = setup.spawn_slot_delay.unwrap_or(0.25);
    if wave <= 0.0 || stagger <= 0.0 {
        return Err(error("invalid spawn period"));
    }
    let declared = &setup.teams.get(&own)
        .ok_or_else(|| error("selected team has no classes"))?.classes;
    // A script error came before the mission named the player's soldiers.
    if declared.is_empty() && rules.setup_stopped() { return Err(refused()); }
    let side_reads = army_reads(&map, &order[0], setup);
    let (selected, mut battle) = load_starting_battle(declared, options.unit.as_deref(), |selected| {
        let side = selected.split('_').next().unwrap();
        let ai = options.ai();
        let mut query = format!(
            "?map={}&side={side}&era={}&ai={ai}&seed={}&unit={selected}&family=swbf2&mode={}&mission={}",
            selection.map, selection.era, selection.seed, selection.mode, order[0]
        );
        if !network && !preferences.direct_spawn {
            query.push_str("&spawnscreen=1");
        }
        Battle::load_swbf2_with_sides(
            &Loader::new(&tracked), &selection.map, &query, &rules.host().asteroid_fills,
            MissionSides::Reads(&side_reads),
        ).map_err(error)
    })?;
    let query = battle.query_text.clone();
    // The pads' craft for the two teams' factions and roles (a ground map only: space craft fly
    // in the space battlefield).
    let vehicle_teams = bfe_content::vehicle_swbf2::TeamSetup {
        factions: [1, 2].map(|team| setup.teams.get(&team).and_then(|t| t.name.clone())),
    };
    bfe_content::vehicle_swbf2::attach(&mut battle, &vehicle_teams).map_err(error)?;
    let selected = selected.to_owned();
    let roster = battle.roster_report().ok_or_else(|| error("missing prepared roster"))?;
    let host = rules.host_mut();
    let mut selected_failure = None;
    for (&id, team) in &mut host.setup.teams {
        let before: Vec<_> = team.classes.iter().map(|c| c.class_name.clone()).collect();
        retain_infantry(team, roster);
        for name in before {
            if !team.classes.iter().any(|c| c.class_name == name) {
                let reason = unavailable_infantry(&battle, roster, &host.setup.data_files, &name);
                eprintln!("map {} mission {} team {id}: skipping infantry class {name:?}: {reason}",
                    selection.map, order[0]);
                if id == own && name == selected {
                    selected_failure = Some(reason);
                }
                host.diagnostics.record_note(format!("team {id}: unavailable infantry class {name}"));
            }
        }
    }
    let setup = &rules.host().setup;
    if let Some(reason) = selected_failure {
        let available = setup.teams[&own].classes.iter().take(8)
            .map(|entry| entry.class_name.as_str()).collect::<Vec<_>>();
        return Err(error(format!(
            "map {} mission {}: selected mission soldier {selected:?} could not be loaded \
             for team {own} (available {available:?}): {reason}. For an add-on, choose Prepare Again.", selection.map, order[0],
        )));
    }
    let building_sources = super::rows::props::live_sources(&battle);
    let bots = preferences.bots_per_team.or(rules.host().match_flags.num_bots)
        .unwrap_or_else(|| rules.host().config.effective_assault_num_bots()).min(64);
    // An explicit non-Conquest count still requests a smaller roster. With
    // no override, keep the script's reserves independently of living AI.
    let ceiling = if conquest { CONQUEST_MAX_ARMY_UNITS } else { preferences.bots_per_team.unwrap_or(64) };
    let reason = if conquest { "Conquest roster limit" }
        else if preferences.bots_per_team.is_some() { "requested team size" }
        else { "scripted team capacity" };
    let (mut teams, mut notes) = team_rows(&rules, &battle, ceiling, bots, reason)?;
    let scale = options.bots.unit_scale();
    if options.bots.fielded {
        let limit = roster_limit(&battle, mode, &building_sources, &teams, scale, ceiling, network)?;
        if limit < ceiling {
            (teams, notes) = team_rows(&rules, &battle, limit, bots, "protocol capacity")?;
        }
    }
    let reserves = conquest || (1..=2).any(|id| teams.get(&id.to_string())
        .and_then(|row| row.get("units")).and_then(ContentValue::as_f64).is_some_and(|n| n > f64::from(bots)));
    let bot_limit = reserves.then_some(crate::battle::spawning::mission::BotLimit {
        per_team: bots,
        unit_scale: scale,
    });
    let mut opt = options.clone();
    opt.side = selected.split('_').next().unwrap().to_owned();
    opt.unit = Some(selected);
    // Heroes take the field when the player's battle has heroes on (as for the 2004 game) and the mission
    // names a prepared hero for a team.
    opt.heroes = options.heroes
        && rules.host().setup.teams.keys().any(|&team| mission_hero(rules.host(), team, battle.roster_report().expect("checked by team_rows")).is_some());

    let composed = battle.world.get("mission").and_then(ContentValue::as_object)
        .ok_or_else(|| error("missing composed mission"))?;
    let mut mission = Object::from_written(composed.entries()
        .filter(|(key, _)| !matches!(*key, "synthesized" | "standIn" | "scriptedClasses"))
        .map(|(key, value)| (key.into(), value.clone())).collect());
    mission.set("teams".into(), teams);
    // Some missions name their AI heroes in ScriptPostLoad. By that point
    // the body and weapon factories have been sealed. Reserve cold stock
    // only for additional soldiers in this mission's loaded side packages.
    // The declaration itself must still name one of them at deployment.
    let ai_heroes = battle_rules.ai_heroes && !preferences.heroes.is_some_and(|page| page.humans_only);
    let scripted_classes = (options.heroes && options.bots.fielded && bots > 0 && scale > 0.
        && ai_heroes && rules.host().selects_classes).then(|| {
        let mut names = Vec::new();
        for class in &roster.classes {
            if class.has_actor && matches!(class.base.as_str(), "soldier" | "walkerdroid")
                && !setup.teams.values().any(|t| t.classes.iter().any(|c| c.class_name == class.class))
                && !rules.host().post_rules.heroes.iter().any(|(_, name)| name.eq_ignore_ascii_case(&class.class))
                && !names.contains(&class.class)
            {
                names.push(class.class.clone());
                if names.len() == crate::battle::spawning::CLASS_CAPACITY { break; }
            }
        }
        names
    });
    if let Some(names) = scripted_classes.as_ref().filter(|names| !names.is_empty()) {
        let values = names.iter().map(|name| ContentValue::str(name)).collect();
        mission.set("scriptedClasses".into(), ContentValue::Array(Rc::new(values)));
    }
    // How one team regards another as the script declared it ([team, other, 1 friend / -1 enemy / 0 neutral]).
    if !setup.team_relations.is_empty() {
        mission.set("relations".into(), team_relations(setup));
    }
    mission.set("era".into(), ContentValue::str(&selection.era));
    // The regions the script made deadly before the battle runs (AddDeathRegion in its setup).
    if !setup.death_regions.is_empty() {
        let names = setup.death_regions.iter().map(|name| ContentValue::str(name)).collect();
        mission.set("deathRegions".into(), ContentValue::Array(Rc::new(names)));
    }
    for (key, height) in [
        ("maxFlyHeight", setup.max_fly_height),
        ("maxPlayerFlyHeight", setup.max_player_fly_height),
        ("minFlyHeight", setup.min_fly_height),
    ] {
        if let Some(height) = height {
            mission.set(key.into(), ContentValue::Number(height));
        }
    }
    let delays = vec![ContentValue::Number(wave), ContentValue::Number(stagger)];
    mission.set("spawnDelay".into(), ContentValue::Array(Rc::new(delays)));
    let attacker = setup.attacking_team.map_or(ContentValue::Null, |team| ContentValue::Number(team.into()));
    mission.set("attacker".into(), attacker);
    if let Some(stay) = setup.stay_in_turrets {
        mission.set("stayInTurrets".into(), ContentValue::Bool(stay));
    }
    mission.set("liveAudio".into(), live_audio_value(setup, &rules.host().match_flags));
    let max_fly_height = mission.get("maxFlyHeight").and_then(ContentValue::as_f64).unwrap_or(200.0);
    let mut display = mission.clone();
    if !rules.host().asteroid_fills.is_empty() {
        let bytes = serde_json::to_vec(&rules.host().asteroid_fills).map_err(|e| error(e.to_string()))?;
        display.set("asteroidFills".into(), bfe_content::json::parse_bytes(&bytes).map_err(|e| error(e.to_string()))?);
        if let Some(data) = &battle.swbf2 {
            notes.extend(data.map_admission.asteroid_notes.iter().cloned());
        }
    }
    if !rules.host().skin_requests.is_empty() {
        let names = rules.host().skin_requests.iter().map(|name| ContentValue::str(name)).collect();
        display.set("skinRequests".into(), ContentValue::Array(Rc::new(names)));
    }
    display.set("cameraShots".into(), camera_shots(&setup.camera_shots));
    if let Some(flock) = bird_flock(&rules.host().birds) {
        display.set("birdFlock".into(), flock);
    }
    let resolved = ContentValue::Object(Rc::new(mission));
    battle.policy = bfe_content::mission::spawn_policy(&battle.query, Some(&resolved));
    if battle.unit != battle.policy.class_name {
        return Err(error(format!(
            "map {} mission {}: selected mission soldier {:?} could not be loaded \
             for team {own} (resolved {:?})", selection.map, order[0], battle.unit, battle.policy.class_name,
        )));
    }
    let mut world_data = battle
        .world
        .as_object()
        .cloned()
        .ok_or_else(|| error("invalid composed mission world"))?;
    let mission_json = bfe_content::js::json_stringify(Some(&ContentValue::Object(Rc::new(display))));
    announce(&query, &mission_json);
    world_data.set("mission".into(), resolved);
    battle.world = bfe_content::value::Value::Object(world_data.into());
    rules.menu_title = Some(selection.menu_title(&battle.common));
    for note in notes {
        rules.host_mut().diagnostics.record_note(note);
    }
    for (&team, setup) in &rules.host().setup.teams {
        if (0..crate::battle::spawning::TEAM_COUNT as i32).contains(&team) {
            let world_name = map["world"].as_str().unwrap_or(&selection.map);
            let names = mission_bot_names(&battle.common, world_name, setup.name.as_deref());
            fresh.battle.mission_bot_names.push((team as usize, names));
        }
    }
    rules.host_mut().post_rules.bleeds = post_bleeds(&battle.world);
    rules.host_mut().hero_settings = preferences.heroes;
    let content = bfe_content::content::Content::build(battle).map_err(error)?;
    let mut resources = MissionResources {
        selection: selection.clone(),
        preferences,
        query,
        max_fly_height,
        admission_digest: String::new(),
        mission_json,
        building_sources,
        definitions: bfe_content::defs::Defs::build(&content).map_err(error)?,
        registry: bfe_content::registry::registry_content(&content),
    };
    let defs = &resources.definitions;
    for team in rules.host_mut().setup.teams.values_mut() {
        for class in &mut team.classes {
            if let Some(def) = defs.classes.iter().find(|c| defs.names.text(c.name) == class.class_name) {
                class.points_to_unlock = def.points_to_unlock();
            }
        }
    }
    let score_limit = match selection.mode.as_str() {
        "con" | "conquest" => None,
        "hunt" => Some(rules.host().config.effective_hunt_score_limit()),
        "ctf" | "1flag" => Some(preferences.score_limit.unwrap_or(crate::battle::script::DEFAULT_CTF_CAPTURE_LIMIT)),
        "xl" => Some(rules.host().config.effective_uber_score_limit()),
        _ => Some(rules.host().config.effective_assault_score_limit(None)),
    };
    let params = ModeParameters {
        command_limit: DEFAULT_SCRIPT_COMMAND_LIMIT,
        timer_limit: DEFAULT_SCRIPT_TIMER_LIMIT,
        score_limit,
        time_limit: None,
    };
    let declared_regions = rules.host().setup.landing_regions.clone();
    let declared_extents = rules.host().setup.world_extents;
    let stay_in_turrets = rules.host().setup.stay_in_turrets;
    let declared_notify = rules.host().setup.ai_vehicle_notify_radius;
    let notify_override = content.battle.world.get("modVehicleNotifyRadius")
        .and_then(ContentValue::as_f64)
        .filter(|radius| Some(*radius) != declared_notify);
    let telemetry = rules.attach_telemetry();
    fresh
        .prepare_script_rules(&selection.mode, params, rules)
        .map_err(|e| error(format!("{e:?}")))?;
    let result = construct(&mut fresh, content, &tracked, &opt)?;
    if let Some(names) = scripted_classes {
        let classes = names.into_iter().filter_map(|name| {
            let id = fresh.sim.strings.intern_str(&name);
            // A model alone cannot spawn. Its clips and factory body must
            // have been admitted as well, just like an ordinary soldier's.
            crate::units::f3::class_body_in(&fresh, id).map(|_| (name, id))
        }).collect();
        if let Some(script) = fresh.event_rules_mut().and_then(|mode| mode.mission_mut()) {
            script.host_mut().scripted_heroes = Some(classes);
        }
    }
    // Bind the admitted local connection before ScriptPostLoad can look up
    // character zero, even while the player is still choosing a spawn.
    if mode == "c" && !network {
        let players = &fresh.input.players;
        let local = players.order.first().and_then(|&key| players.pool.get(key))
            .and_then(|p| p.character.as_ref())
            .and_then(|h| crate::battle::f4_connections::wire_character_in(&fresh.battle, &fresh.sim.store, h));
        if let Some((who, team)) = local.and_then(|r| fresh.sim.store.character.get(r).filter(|c| c.human).map(|c| (r, c.team))) {
            if let Some(script) = fresh.event_rules_mut().and_then(|mode| mode.mission_mut()) {
                script.host_mut().ensure_character(who, team as i32, Some(true));
            }
        }
    }
    if let Some(limit) = bot_limit {
        let waves = fresh.event_rules_mut().and_then(|rules| rules.waves.as_mut())
            .ok_or_else(|| error("missing mission spawn waves"))?;
        waves.live_bot_limit = Some(limit);
    }
    // A network battle's medals give their bonus at once; Instant Action's by the player's career.
    fresh.set_medal_career(if network {
        crate::battle::rules::awards::MedalCareer::Network
    } else {
        crate::battle::rules::awards::MedalCareer::Career(preferences.career.unwrap_or_default())
    });
    fresh.set_award_weapons_disabled(!battle_rules.award_weapons);
    fresh.battle.ai_heroes = ai_heroes;
    if opt.heroes && !opt.bots.fielded {
        admit_player_heroes(&mut fresh.sim.store.spawning);
    }
    if fresh.space().is_some() {
        landing_regions(&declared_regions, selection.mode == "c", |name| {
            fresh.space_add_landing_region(name).is_some()
        })?;
        if let Some(n) = declared_extents { fresh.space_set_world_extents(n); }
        if let Some(stay) = stay_in_turrets { fresh.space_set_pilot_stay_in_turrets(stay); }
        if let Some(r) = notify_override.or(declared_notify) { fresh.space_set_pilot_notify_radius(r); }
    }
    resources.admission_digest = tracked.admission_digest(selection, battle_rules, notify_override.filter(|_| fresh.space().is_some()));
    if fresh.mission_state().is_none() {
        return Err(error("mission rules were not installed"));
    }
    std::mem::swap(world, &mut fresh);
    Ok((result, telemetry, resources))
}

fn mission_bot_names(common: &ContentValue, world: &str, team: Option<&str>) -> crate::battle::names::BotNames {
    use crate::battle::{names::{BotNames, LOCALS}, spawning::faction_of};
    let strings = common.get("strings");
    let label = |key: String| strings?.get(&bfe_content::zero_hash::fnv1a_hex(&key))?.as_str().filter(|s| !s.is_empty());
    let faction = faction_of(team);
    if faction == LOCALS {
        let team = team.unwrap_or("local");
        let name = label(format!("level.{world}.{team}"))
            .or_else(|| label(format!("level.{world}.local")));
        return BotNames::Locals(name.unwrap_or("LOCAL").to_owned());
    }
    let side = ["neu", "all", "imp", "rep", "cis"][faction as usize];
    let list = |kind: &str| (1..=64)
        .map_while(|i| label(format!("common.sides.{side}.{kind}.{i:02}")).map(str::to_owned))
        .collect();
    BotNames::Side {
        random: jsrt::rng::ClassicRandom::new(faction),
        first: list("firstnames"),
        last: list("lastnames"),
    }
}

fn live_audio_value(
    setup: &crate::battle::script::LoadSetup,
    flags: &crate::battle::script::MatchFlags,
) -> ContentValue {
    let mut out = Object::new();
    let streams: Vec<ContentValue> = setup
        .audio_streams
        .iter()
        .map(|s| ContentValue::Array(Rc::new(vec![ContentValue::str(&s.lvl_path), ContentValue::str(&s.stream_id)])))
        .collect();
    out.set("streams".into(), ContentValue::Array(Rc::new(streams)));

    let mut appended = Vec::new();
    for s in &setup.audio_streams {
        for (_, app_id) in &s.appended {
            appended.push(ContentValue::Array(Rc::new(vec![
                ContentValue::str(&s.stream_id),
                ContentValue::str(app_id),
            ])));
        }
    }
    out.set("appendedStreams".into(), ContentValue::Array(Rc::new(appended)));

    let cfg = &setup.audio_config;
    let mut music_by_team: std::collections::BTreeMap<i32, Vec<ContentValue>> = std::collections::BTreeMap::new();
    for (team, threshold, sound, start_end, mode) in &cfg.ambient_music {
        music_by_team.entry(*team).or_default().push(ContentValue::Array(Rc::new(vec![
            ContentValue::Number(*threshold),
            ContentValue::str(sound),
            ContentValue::Number(f64::from(*start_end)),
            ContentValue::Number(f64::from(*mode)),
        ])));
    }
    let mut music_obj = Object::new();
    for (team, rows) in music_by_team {
        music_obj.set(team.to_string().into(), ContentValue::Array(Rc::new(rows)));
    }
    out.set("music".into(), ContentValue::Object(Rc::new(music_obj)));

    let mut victory = Object::new();
    for (team, sound) in &cfg.victory_music {
        victory.set(team.to_string().into(), ContentValue::str(sound));
    }
    out.set("victory".into(), ContentValue::Object(Rc::new(victory)));

    let mut defeat = Object::new();
    for (team, sound) in &cfg.defeat_music {
        defeat.set(team.to_string().into(), ContentValue::str(sound));
    }
    out.set("defeat".into(), ContentValue::Object(Rc::new(defeat)));

    let mut effects = Object::new();
    for (event, sound, _) in &cfg.sound_effects {
        effects.set(event.as_str().into(), ContentValue::str(sound));
    }
    out.set("effects".into(), ContentValue::Object(Rc::new(effects)));

    let bleeding: Vec<ContentValue> = cfg
        .bleeding_vo
        .iter()
        .map(|(team, losing, sound, state)| {
            ContentValue::Array(Rc::new(vec![
                ContentValue::Number(f64::from(*team)),
                ContentValue::Number(f64::from(*losing)),
                ContentValue::str(sound),
                ContentValue::Number(f64::from(*state)),
            ]))
        })
        .collect();
    out.set("bleeding".into(), ContentValue::Array(Rc::new(bleeding)));

    // Matches `zero_sound::low_voice_rule`: [watched, threshold, voice, is_fraction, listener].
    let low_reinf: Vec<ContentValue> = cfg
        .low_reinforcements_vo
        .iter()
        .map(|(listener, watched, sound, threshold, state)| {
            ContentValue::Array(Rc::new(vec![
                ContentValue::Number(f64::from(*watched)),
                ContentValue::Number(*threshold),
                ContentValue::str(sound),
                ContentValue::Bool(*state != 0),
                ContentValue::Number(f64::from(*listener)),
            ]))
        })
        .collect();
    out.set("lowReinforcementsVo".into(), ContentValue::Array(Rc::new(low_reinf)));

    let mut oob = Object::new();
    for (team, sound) in &cfg.out_of_bounds_vo {
        oob.set(team.to_string().into(), ContentValue::str(sound));
    }
    out.set("outOfBounds".into(), ContentValue::Object(Rc::new(oob)));

    if let Some(factor) = cfg.doppler_factor {
        out.set("dopplerFactor".into(), ContentValue::Number(factor));
    }
    let scaled: Vec<ContentValue> = cfg
        .scaled_parameters
        .iter()
        .map(|(target, param, scale)| {
            ContentValue::Array(Rc::new(vec![
                ContentValue::str(target),
                ContentValue::str(param),
                ContentValue::Number(*scale),
            ]))
        })
        .collect();
    out.set("scaledParameters".into(), ContentValue::Array(Rc::new(scaled)));
    out.set("enableHeroMusic".into(), ContentValue::Bool(flags.hero_music_enabled));
    out.set("enableHeroVo".into(), ContentValue::Bool(flags.hero_vo_enabled));
    ContentValue::Object(Rc::new(out))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use super::*;
    use bfe_content::files::MemFiles;

    #[test]
    fn a_truncated_mission_world_names_the_prepared_file() {
        let mut files = MemFiles::default();
        files.insert("maps/bay1/map.json", b"{".to_vec());
        let selection = MissionSelection {
            family: GameFamily::Swbf2, map: "bay1".into(), era: "cw".into(), mode: "con".into(), seed: 1,
        };
        let message = scene_setup(&files, &selection).err().unwrap().to_string();
        assert!(message.contains("maps/bay1/map.json") && message.contains("EOF"), "{message}");
    }

    #[test]
    fn a_seeded_army_read_selects_the_same_soldier_model_for_the_host_join_and_local_scene() {
        let mut files = super::super::bot_settings::bay_files();
        let entry = "bay1c_ass";
        let body = crate::battle::script::tests::army_variants_fixture();
        let digest = format!("{:x}", Sha256::digest(&body));
        let file = format!("scripts/{digest}.luac");
        let path = "maps/bay1/scripts/cw-ass.json";
        let rows = json!([{"name":entry,"id":entry,"archive":"mission.lvl","file":file,
            "length":body.len(),"sha256":digest}]);
        files.insert(&file, body);
        files.insert(path, serde_json::to_vec(&json!({
            "version":1,"family":"swbf2","map":"bay1","era":"cw","mode":"ass",
            "entry":entry,"chunks":[entry],"scripts":rows
        })).unwrap());
        let map_path = "maps/bay1/map.json";
        let mut map: Value = serde_json::from_slice(&files.read(map_path).unwrap()).unwrap();
        map["name"] = crate::test_json(r#""bay1""#);
        map["missions"][entry] = json!({"layers":[], "scripts":rows,"scriptManifest":path,
            "sides":{"rep":["bay_demo"],"gold":["bay_demo"]},
            "sideReads":[{"recorded":"rep","paths":{"dc:sides/guard/blue.lvl":"rep","dc:sides/guard/gold.lvl":"gold"}}]});
        files.insert(map_path, serde_json::to_vec(&map).unwrap());
        for (path, data) in files.files.clone() {
            if let Some(rel) = path.strip_prefix("sides/rep/") {
                let bytes = if rel == "units.json" {
                    let mut side: Value = serde_json::from_slice(&data).unwrap();
                    side["units"]["bay_demo"]["model"] = crate::test_json(r#""gold_rig""#);
                    side["units"]["bay_demo"]["actor"] = crate::test_json(r#""actors/gold_rig.json""#);
                    serde_json::to_vec(&side).unwrap()
                } else { data.to_vec() };
                files.insert(&format!("sides/gold/{}", rel.replace("demo_rig", "gold_rig")), bytes);
            }
        }
        let loader = Loader::new(&files);
        fn load(loader: &Loader, sides: MissionSides<'_>) -> Battle {
            Battle::load_swbf2_with_sides(loader, "bay1",
                "?mission=bay1c_ass&side=rep&unit=bay_demo", &[], sides).unwrap()
        }
        assert_eq!(load(&loader, MissionSides::Recorded).sides[0].name, "rep");
        let mut seen = std::collections::BTreeSet::new();
        for seed in 1..=32 {
            let selection = MissionSelection {
                family: GameFamily::Swbf2, map: "bay1".into(), era: "cw".into(), mode: "ass".into(), seed,
            };
            let (chain, _) = selection.read_chain(&files, &map).unwrap();
            let mut host = ScriptRules::new(chain, ScriptRulesConfig { seed, ..Default::default() }).unwrap();
            let paths = army_reads(&map, entry, host.run_load().unwrap());
            let scene = scene_setup(&files, &selection).unwrap();
            assert_eq!(scene.side_reads, paths);
            let battle = load(&loader, MissionSides::Reads(&paths));
            let admitted = battle.world.get("mission").unwrap().get("sides").unwrap().as_array().unwrap();
            let local = load(&loader, MissionSides::Admitted(admitted));
            let expected = if paths[0].contains("Gold") { "gold_rig" } else { "demo_rig" };
            for b in [&battle, &local] {
                assert_eq!(b.sides.len(), 1);
                assert_eq!(b.soldier_def.get("model").and_then(ContentValue::as_str), Some(expected));
            }
            seen.insert(expected);
            if seen.len() == 2 { break; }
        }
        assert_eq!(seen.len(), 2);
        assert_eq!(load(&loader, MissionSides::Recorded).sides[0].name, "rep");
    }

    #[test]
    fn missing_opening_slot_uses_the_first_loaded_soldier_of_the_same_team() {
        use crate::battle::script::state::UnitClassSetup;
        let mut files = super::super::bot_settings::bay_files();
        let path = "sides/rep/units.json";
        let mut side: Value = serde_json::from_slice(&files.read(path).unwrap()).unwrap();
        let mut other = side["units"]["bay_demo"].clone();
        other["class"] = crate::test_json(r#""opponent""#);
        side["units"]["opponent"] = other;
        side["units"]["guard"] = crate::test_json(r#"{"class":"guard","base":"soldier","actor":null}"#);
        side["units"]["roller"] = crate::test_json(r#"{"class":"roller","base":"walkerdroid",
            "model":"demo_rig","actor":"actors/demo_rig.json"}"#);
        files.insert(path, serde_json::to_vec(&side).unwrap());
        let path = "maps/bay1/map.json";
        let mut map: Value = serde_json::from_slice(&files.read(path).unwrap()).unwrap();
        map["missions"]["bay1c_ass"]["sides"]["rep"] = crate::test_json(r#"["opponent","guard","roller","bay_demo"]"#);
        files.insert(path, serde_json::to_vec(&map).unwrap());
        let classes = ["missing", "guard", "roller", "bay_demo"].map(|name| UnitClassSetup {
            class_name: name.into(), min_units: 0, max_units: None, points_to_unlock: 0,
        });
        let load = |name: &str| Battle::load_swbf2(&Loader::new(&files), "bay1",
            &format!("?mission=bay1c_ass&side=rep&unit={name}"), &[]).map_err(error);
        let mut attempts = Vec::new();
        let (selected, battle) = load_starting_battle(&classes, None, |name| {
            attempts.push(name.to_owned());
            load(name)
        }).unwrap();
        assert_eq!(attempts, ["missing", "bay_demo"]);
        assert_eq!(selected, "bay_demo");
        assert_eq!(battle.unit, selected);
        assert_eq!(battle.query.get("unit"), selected);
        let roster = battle.roster_report().unwrap();
        let reads = [crate::battle::script::state::DataFileRequest {
            path: "dc:Entity/Guard.lvl;platoon".into(), args: vec![],
        }];
        let missing = unavailable_infantry(&battle, roster, &reads, "missing");
        assert!(missing.contains("sides/rep/units.json") && missing.contains("dc:Entity/Guard.lvl"));
        let guard = unavailable_infantry(&battle, roster, &reads, "guard");
        assert!(guard.contains("sides/rep/units.json") && guard.contains("no actor"));
        // An explicit choice or a team with no available soldiers is left
        // to normal admission. Never substitute the opposing team's soldier.
        for (requested, expected) in [(Some("BAY_DEMO"), "bay_demo"), (Some("roller"), "roller"),
                                      (Some("guard"), "guard"), (None, "missing")] {
            let team = if requested.is_some() { &classes[..] } else { &classes[..3] };
            let (selected, battle) = load_starting_battle(team, requested, load).unwrap();
            assert_eq!(selected, expected);
            assert_eq!(battle.query.get("unit"), expected);
        }
        assert!(load_starting_battle(&classes, Some("opponent"), load).is_err());
    }

    #[test]
    fn admitted_classes_keep_script_order_and_omit_unavailable_specialists() {
        use crate::battle::script::state::{TeamSetup, UnitClassSetup};
        use bfe_content::battle::{ClassEntry, RosterReport, SimulationSupport};
        let mut team = TeamSetup::new(2);
        for name in ["engineer", "missing", "guard", "turret", "roller", "rifleman"] {
            team.classes.push(UnitClassSetup {
                class_name: name.into(), min_units: 0, max_units: Some(1), points_to_unlock: 0,
            });
        }
        let mut roster = RosterReport::default();
        for (name, base, has_actor) in [
            ("rifleman", "soldier", true), ("guard", "soldier", false),
            ("turret", "armedbuilding", true), ("engineer", "soldier", true),
            ("roller", "walkerdroid", true),
        ] {
            roster.classes.push(ClassEntry {
                side: "blue".into(), class: name.into(), base: base.into(), has_actor,
                model: None, weapons: 0, anim_banks: vec![], support: SimulationSupport::InfantryBaseline,
            });
        }
        retain_infantry(&mut team, &roster);
        let names: Vec<_> = team.classes.iter().map(|class| class.class_name.as_str()).collect();
        assert_eq!(names, ["engineer", "roller", "rifleman"]);
        retain_infantry(&mut team, &RosterReport::default());
        assert!(team.classes.is_empty());
    }

    #[test]
    fn mission_roster_uses_faction_lists_and_the_worlds_local_team_label() {
        let mut entries = Object::new();
        for (key, value) in [
            ("common.sides.all.firstnames.01", "Ash"),
            ("common.sides.all.lastnames.01", "Leaf"),
            ("common.sides.rep.firstnames.01", "Larch"),
            ("common.sides.cis.firstnames.01", "Cedar"),
            ("level.grove.locals", "Willows"),
            ("level.grove.local", "Oak"),
        ] {
            entries.set(bfe_content::zero_hash::fnv1a_hex(key).into(), ContentValue::str(value));
        }
        let common = ContentValue::Object(Object::from_written(vec![
            ("strings".into(), ContentValue::Object(entries.into())),
        ]).into());
        let name = |team| mission_bot_names(&common, "grove", Some(team)).next();
        assert_eq!(name("Alliance"), "Ash Leaf");
        assert_eq!(name("locals"), "Willows");
        assert_eq!(name("visitors"), "Oak");
        for (team, prefix) in [("Republic", "Larch"), ("CIS", "Cedar"), ("Empire", "")] {
            let generated = name(team);
            let (first, last) = generated.split_once(' ').unwrap();
            if prefix.is_empty() {
                assert!(first.len() == 2 && first.bytes().all(|b| b.is_ascii_uppercase()));
            } else {
                assert_eq!(first, prefix);
            }
            assert!(last.len() == 3 && last.bytes().all(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn a_mission_can_offer_its_hero_with_empty_bot_quotas() {
        use crate::{gen::{SpawnClass, Spawning}, store::Strings};
        let mut spawning = Spawning { teams: crate::battle::spawning::make_teams(4.), ..Default::default() };
        let mut names = Strings::default();
        let scout = names.intern_str("scout");
        let envoy = names.intern_str("envoy");
        spawning.teams[1].classes.push(SpawnClass { name: scout, target: 0., hero: false });
        spawning.teams[1].hero_class = Some(envoy);
        admit_player_heroes(&mut spawning);
        admit_player_heroes(&mut spawning);
        assert!(spawning.heroes);
        let team = &spawning.teams[1];
        assert_eq!(team.classes.len(), 2);
        assert!(team.classes[1].hero);
        assert_eq!(team.classes[1].name, envoy);
        assert_eq!((team.unit_count, team.classes[0].target, team.classes[1].target), (0., 0., 0.));
        assert!(spawning.teams[2].classes.is_empty());
    }

    #[test]
    fn the_scene_of_a_joined_battle_has_the_team_names_and_alliances_of_its_script() {
        use crate::battle::script::state::{LoadSetup, TeamSetup};
        let locals = TeamSetup { name: Some("locals".into()), ..TeamSetup::new(3) };
        let setup = LoadSetup {
            teams: [(3, locals), (4, TeamSetup::new(4))].into(),
            team_relations: vec![(1, 3, 1), (2, 3, -1), (4, 1, 0)],
            ..Default::default()
        };
        let calls = crate::world::admit::rows::ai::calls_from_map_mission(Some(&team_sides(&setup)));
        let read: Vec<_> = calls.iter().map(|call| bfe_content::js::json_stringify(Some(call))).collect();
        assert_eq!(read, [
            r#"{"name":"SetTeamName","args":[3,"locals"]}"#,
            r#"{"name":"SetTeamAsFriend","args":[1,3]}"#,
            r#"{"name":"SetTeamAsEnemy","args":[2,3]}"#,
            r#"{"name":"SetTeamAsNeutral","args":[4,1]}"#,
        ]);
    }

    #[test]
    fn bird_flock_requires_an_explicit_floor_and_a_populated_type() {
        let mut setup = crate::battle::script::state::BirdSetup::default();
        setup.types.push(Some(("bird".into(), 1.)));
        assert!(bird_flock(&setup).is_none());
        setup.min_height = Some(-28.);
        let flock = bird_flock(&setup).unwrap();
        assert_eq!(flock.get("minHeight").unwrap().as_f64(), Some(-28.));
        setup.types[0] = None;
        assert!(bird_flock(&setup).is_none());
    }

    #[test]
    #[ignore = "requires the prepared 2005 Naboo library"]
    fn prepared_bird_flock_matches_the_joined_scene_and_stays_out_of_conquest() {
        use bfe_content::files::DirFiles;
        let root = std::env::var_os("BFE_SWBF2_PREPARED").unwrap();
        for mode in ["ctf", "con"] {
            let files = DirFiles::from_resolved_root(&root, GameFamily::Swbf2);
            let selection = MissionSelection {
                family: GameFamily::Swbf2, map: "nab2".into(), era: "gcw".into(), mode: mode.into(), seed: 7,
            };
            let options = Options {
                family: selection.family, map: selection.map.clone(), mode: selection.mode.clone(),
                side: "all".into(), seed: 7, ..Default::default()
            };
            let mut world = World::new();
            let (_, journal, _) = admit_developer_mission(
                &mut world, &files, &options, &selection, MissionPreferences::default(),
            ).unwrap();
            let display: Value = serde_json::from_str(&journal.resources.mission_json).unwrap();
            let joined = scene_setup(&files, &selection).unwrap();
            let joined_json = bfe_content::js::json_stringify(joined.bird_flock.as_ref());
            if mode == "ctf" {
                assert_eq!(display["birdFlock"]["minHeight"].as_f64(), Some(-28.));
                assert_eq!(display["birdFlock"]["types"][0]["name"], "bird");
                assert_eq!(display["birdFlock"], serde_json::from_str::<Value>(&joined_json).unwrap());
            } else {
                assert!(display.get("birdFlock").is_none() && joined.bird_flock.is_none());
            }
        }
    }

    #[test]
    fn mission_cameras_keep_their_position_and_scalar_last_rotation() {
        let shots = camera_shots(&[[0., 0., 3., 4., 12., -2., 9.], [0.; 7]]);
        let shots = shots.as_array().unwrap();
        assert_eq!(shots.len(), 1);
        let values = |key| shots[0].get(key).unwrap().as_array().unwrap().iter()
            .map(|n| n.as_f64().unwrap()).collect::<Vec<_>>();
        assert_eq!(values("position"), [12., -2., 9.]);
        assert_eq!(values("quaternion"), [0., 0.6, 0.8, 0.]);
    }

    #[test]
    #[ignore = "requires the prepared stock 2005 library"]
    fn stock_flag_xl_and_hero_assault_honor_score_and_time_overrides() {
        use bfe_content::files::DirFiles;
        let root = std::env::var_os("BFE_SWBF2_PREPARED").unwrap();
        for (map, era, mode) in [("cor1", "cw", "ctf"), ("hot1", "gcw", "1flag"),
            ("geo1", "cw", "xl"), ("tat2", "gcw", "eli")] {
            let files = DirFiles::from_resolved_root(&root, GameFamily::Swbf2);
            let selection = MissionSelection {
                family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: mode.into(), seed: 59,
            };
            let options = Options {
                family: selection.family, mode: mode.into(), practice_target: None,
                map: map.into(), side: if era == "cw" { "rep" } else { "all" }.into(),
                seed: selection.seed, unit: None, heroes: false, enhanced: false, name: None, bots: Default::default(),
            };
            let mut world = World::new();
            let preferences = MissionPreferences {
                score_limit: Some(7), time_limit_minutes: Some(3), bots_per_team: Some(4), ..Default::default()
            };
            let (admitted, _, _) = admit_developer_mission(&mut world, &files, &options, &selection, preferences).unwrap();
            world.step_init(&admitted.setup);
            crate::battle::script::tests::tick_world(&mut world, 0.0);
            let view = world.mission_view().unwrap();
            assert_eq!(view.score().target, Some(7), "{map} {mode}");
            if matches!(mode, "ctf" | "1flag") {
                assert_eq!(view.shown_timer(0).map(|timer| timer.left), Some(180 * 60), "{map} {mode}");
            }
        }
    }

    #[test]
    #[ignore = "requires the prepared stock 2005 library"]
    fn stock_conquest_keeps_the_declared_armies_at_full_size() {
        use bfe_content::files::DirFiles;
        let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").unwrap());
        let index = DirFiles::from_resolved_root(&root, GameFamily::Swbf2);
        let menu: Value = serde_json::from_slice(&index.read("missions.json").unwrap()).unwrap();
        let mut checked = 0;
        for row in menu["missions"].as_array().unwrap().iter().filter(|m| m["mode"] == "con" && m["plays"] == true) {
            let selection = MissionSelection {
                family: GameFamily::Swbf2, map: row["map"].as_str().unwrap().to_owned(),
                era: row["era"].as_str().unwrap().to_owned(), mode: "con".into(), seed: 59,
            };
            let options = Options {
                family: selection.family, mode: selection.mode.clone(), practice_target: None,
                map: selection.map.clone(), side: if selection.era == "cw" { "rep" } else { "all" }.into(),
                seed: selection.seed, unit: None, heroes: false, enhanced: false, name: None, bots: Default::default(),
            };
            // A reader's file cache and byte budget belong to one admission.
            let files = DirFiles::from_resolved_root(&root, GameFamily::Swbf2);
            let mut world = World::new();
            let (_, journal, _) = admit_developer_mission(
                &mut world, &files, &options, &selection, MissionPreferences::default(),
            ).unwrap_or_else(|e| panic!("{}: {e:?}", row["id"]));
            let admitted: Value = serde_json::from_str(&journal.resources.mission_json).unwrap();
            let teams = &world.mission_state().unwrap().0.host().setup.teams;
            for id in [1, 2] {
                let declared = teams[&id].unit_count.unwrap();
                assert_eq!(admitted["teams"][id.to_string()]["units"], declared, "{} team {id}", row["id"]);
                assert_eq!(world.sim.store.spawning.teams[id as usize].characters.len(), declared as usize,
                    "{} team {id} final roster", row["id"]);
            }
            checked += 1;
        }
        assert!(checked > 0);
    }

    #[test]
    #[ignore = "requires prepared 2005 missions"]
    fn prepared_rosters_follow_script_declarations() {
        use crate::world::admit::Bots;
        use bfe_content::files::DirFiles;
        let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), bfe_family::GameFamily::Swbf2);
        for (map, era, mode, side, own) in [
            ("tat2", "gcw", "eli", "all", 1), ("tat2", "gcw", "eli", "imp", 2),
            ("spa6", "cw", "ass", "rep", 1), ("spa6", "cw", "ass", "cis", 2),
        ] {
            let selection = MissionSelection {
                family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: mode.into(), seed: 59,
            };
            let options = Options {
                family: selection.family, mode: selection.mode.clone(), practice_target: None,
                map: map.into(), side: side.into(), seed: selection.seed, unit: None, heroes: false,
                enhanced: false, name: None, bots: Bots::read("classic", "medium", "full"),
            };
            let raw = files.read(&format!("maps/{map}/map.json")).unwrap();
            let source = bfe_content::json::parse_bytes(&raw).unwrap();
            let mut world = World::new();
            let mut rows = Rows::default();
            let mut flight_limits = [None; 3];
            let (_, _, resources) = prepare(&mut world, &files, &options, &selection,
                MissionPreferences { bots_per_team: Some(3), ..Default::default() }, false, &mut |_, _| {},
                |w, content, files, opt| {
                    let battle = &content.battle;
                    let mission = battle.world.get("mission").unwrap();
                    flight_limits = ["maxFlyHeight", "maxPlayerFlyHeight", "minFlyHeight"]
                        .map(|key| mission.get(key).and_then(ContentValue::as_f64));
                    let entry = battle.query.get("mission");
                    let prepared = source.get("missions").unwrap().get(entry).unwrap();
                    let packages = prepared.get("sides").unwrap().as_object().unwrap();
                    let sides: Vec<_> = mission.get("sides").unwrap().as_array().unwrap()
                        .iter().map(|s| s.as_str().unwrap()).collect();
                    assert_eq!(sides, packages.keys().collect::<Vec<_>>());
                    for key in ["layers", "sound"] {
                        assert_eq!(mission.get(key).is_some(), prepared.get(key).is_some());
                    }
                    sequence::run_into(w, &content, files, opt, &mut rows)
                }).unwrap();
            let query = bfe_content::mission::Query::parse(&resources.query);
            let setup = &world.mission_state().unwrap().0.host().setup;
            assert_eq!(flight_limits, [setup.max_fly_height, setup.max_player_fly_height, setup.min_fly_height]);
            let mut soldiers = world.sim.store.unit.iter().filter_map(|(_, unit)| match &unit.soldier {
                crate::gen::UnitBody::Soldier(body) => Some(body.max_fly_height),
                _ => None,
            }).peekable();
            assert!(soldiers.peek().is_some());
            assert!(soldiers.all(|height| Some(height) == setup.max_fly_height));
            for (&team, declaration) in &setup.teams {
                let expected: Vec<_> = declaration.classes.iter()
                    .map(|class| class.class_name.as_str()).collect();
                let slots: Vec<_> = world.sim.store.spawning.teams[team as usize].classes.iter()
                    .map(|slot| String::from_utf16(world.sim.strings.units(slot.name)).unwrap()).collect();
                assert_eq!(slots, expected);
                if team == own { assert_eq!(query.get("unit"), expected[0]); }
            }
        }
    }

    #[test]
    #[ignore = "requires prepared 2005 missions"]
    fn the_mission_is_announced_once_before_its_world_is_built() {
        use crate::world::admit::Bots;
        use bfe_content::files::DirFiles;
        let files = DirFiles::from_resolved_root(std::env::var_os("BFE_SWBF2_PREPARED").unwrap(), bfe_family::GameFamily::Swbf2);
        let selection = MissionSelection {
            family: GameFamily::Swbf2, map: "tat2".into(), era: "gcw".into(), mode: "eli".into(), seed: 59,
        };
        let options = Options {
            family: selection.family, mode: selection.mode.clone(), practice_target: None,
            map: "tat2".into(), side: "all".into(), seed: selection.seed, unit: None, heroes: false,
            enhanced: false, name: None, bots: Bots::read("classic", "medium", "full"),
        };
        let heard = RefCell::new(Vec::new());
        let mut rows = Rows::default();
        let (_, _, resources) = prepare(&mut World::new(), &files, &options, &selection, MissionPreferences::default(), false,
            &mut |query, mission| heard.borrow_mut().push((query.to_string(), mission.to_string())),
            |w, content, files, opt| {
                assert_eq!(heard.borrow().len(), 1, "the mission is announced before its world is built");
                sequence::run_into(w, &content, files, opt, &mut rows)
            }).unwrap();
        assert_eq!(*heard.borrow(), vec![(resources.query.clone(), resources.mission_json.clone())]);
        // The public admission passes the same announcement through.
        let mut announced = Vec::new();
        let (_, journal, _) = admit_developer_mission_announcing(&mut World::new(), &files, &options, &selection,
            MissionPreferences::default(), &mut |query, mission| announced.push((query.to_string(), mission.to_string()))).unwrap();
        assert_eq!(announced, vec![(journal.resources.query.clone(), journal.resources.mission_json.clone())]);
    }

    #[test]
    fn every_2005_mode_name_is_admitted_for_its_manifest_to_decide() {
        let options = |mode: &str| Options {
            family: GameFamily::Swbf2, map: "valley".into(), mode: mode.into(), side: "rep".into(), seed: 3,
            ..Default::default()
        };
        let selection = |mode: &str| MissionSelection {
            family: GameFamily::Swbf2, map: "valley".into(), era: "cw".into(), mode: mode.into(), seed: 3,
        };
        for mode in ["eli", "ass", "tide", "2gate"] {
            assert!(selection(mode).validate(&options(mode)).is_ok(), "{mode}");
        }
        for mode in ["", "Tide", "ti-de"] {
            assert!(selection(mode).validate(&options(mode)).is_err(), "{mode:?}");
        }
        assert!(selection("tide").validate(&options("eli")).is_err());
        // Single-character extended eras are admitted with any standard side code.
        let custom_sel = MissionSelection {
            family: GameFamily::Swbf2, map: "valley".into(), era: "k".into(), mode: "siege".into(), seed: 3,
        };
        let custom_opt = Options {
            family: GameFamily::Swbf2, map: "valley".into(), mode: "siege".into(), side: "rep".into(), seed: 3,
            ..Default::default()
        };
        assert!(custom_sel.validate(&custom_opt).is_ok());
    }

    #[test]
    fn journal_checks_native_float_bits_and_call_payloads() {
        use super::super::rows::Call;
        let payload = f64::from_bits(0x7ff8_0000_0000_0037);
        let mut expected = Rows::default();
        expected.setup.water_height = payload;
        let call = Call { args: vec![-0.0], heap: vec![payload], scratch: vec![3],
            strings: vec![vec![48]], ..Default::default() };
        expected.calls.push((Stage::Units, vec![(Stage::Units, "f3_init", call)]));
        let mut replay = expected.clone();
        assert!(compare_rows(&expected, &replay).is_ok());
        replay.calls[0].1[0].2.args[0] = 0.0;
        assert!(compare_rows(&expected, &replay).is_err());
        replay.calls[0].1[0].2.args[0] = -0.0;
        replay.calls[0].1[0].2.heap[0] = f64::NAN;
        assert!(compare_rows(&expected, &replay).is_err());
        replay.calls[0].1[0].2.heap[0] = payload;
        replay.calls[0].1[0].2.strings[0].clear();
        assert!(compare_rows(&expected, &replay).is_err());
    }

    #[test]
    fn selected_manifest_shares_verified_bodies_and_rejects_mismatches() {
        let bytes = include_bytes!("../../../tests/lua/12_beacon.luac");
        let hash = format!("{:x}", Sha256::digest(bytes));
        let body_path = format!("scripts/{hash}.luac");
        let path = "maps/valley/scripts/cw-eli.json";
        let selection = MissionSelection {
            family: GameFamily::Swbf2,
            map: "valley".into(),
            era: "cw".into(),
            mode: "eli".into(),
            seed: 3,
        };
        let row = |id: &str| json!({"name":id,"id":id,"archive":"trials.lvl","file":body_path,"length":bytes.len(),"sha256":hash});
        let absent = crate::test_json(r#"{"name":"Spool","id":"spool","archive":"trials.lvl","error":"absent",
            "file":null,"length":null,"sha256":null}"#);
        let rows = json!([row("bell"), absent, row("spare"), row("bell")]);
        let manifest = json!({"version":1,"family":"swbf2","map":"valley","mode":"eli","era":"cw","entry":"bell",
            "scripts":rows,"chunks":["bell","spare","bell"],"presentFiles":["side/cw.lvl","common.lvl","side/cw.lvl"]});
        let map = json!({"missions":{"bell":{"scriptManifest":path,"scripts":rows}}});
        let mut files = MemFiles::default();
        files.insert(&body_path, bytes.to_vec());
        files.insert(path, serde_json::to_vec(&manifest).unwrap());
        let (chain, order) = selection.read_chain(&files, &map).unwrap();
        assert_eq!(order, ["bell", "spare", "bell"]);
        assert_eq!(chain.present_files.as_ref(), ["common.lvl", "side/cw.lvl"]);
        assert_eq!(chain.chunks.len(), 2);
        assert!(Rc::ptr_eq(&chain.chunks[0].bytes, &chain.chunks[1].bytes));
        for (index, key, bad) in [(0, "archive", Value::Null), (1, "length", json!(0)), (1, "name", crate::test_json(r#""Ribbon""#))] {
            let mut changed = manifest.clone();
            changed["scripts"][index][key] = bad;
            let mut changed_map = map.clone();
            changed_map["missions"]["bell"]["scripts"] = changed["scripts"].clone();
            files.insert(path, serde_json::to_vec(&changed).unwrap());
            assert!(selection.read_chain(&files, &changed_map).is_err());
        }
        for (key, value) in [
            ("family", crate::test_json(r#""swbf1""#)),
            ("era", crate::test_json(r#""gcw""#)),
            ("map", crate::test_json(r#""other""#)),
            ("mode", crate::test_json(r#""ass""#)),
            ("chunks", crate::test_json(r#"["bell", "bell", "spare"]"#)),
        ] {
            let mut changed = manifest.clone();
            changed[key] = value;
            files.insert(path, serde_json::to_vec(&changed).unwrap());
            assert!(selection.read_chain(&files, &map).is_err());
        }
        files.insert(path, serde_json::to_vec(&manifest).unwrap());
        files.insert(&body_path, vec![0u8; bytes.len()]);
        let failure = selection.read_chain(&files, &map).err().unwrap().to_string();
        assert!(failure.contains("prepared mission scripts: mission script size or digest mismatch"), "{failure}");
    }

    #[test]
    fn live_audio_value_preserves_streams_appends_and_vo_argument_order() {
        let mut setup = crate::battle::script::LoadSetup::default();
        setup.audio_streams.push(crate::battle::script::AudioStreamRecord {
            handle: 1,
            lvl_path: "sound\\alpha.lvl".into(),
            stream_id: "vo_main".into(),
            appended: vec![("sound\\beta.lvl".into(), "vo_extra".into())],
        });
        setup.audio_config.ambient_music.push((1, 1.0, "mus_start".into(), 0, 1));
        setup.audio_config.low_reinforcements_vo.push((1, 2, "vo_low".into(), 0.25, 1));
        setup.audio_config.doppler_factor = Some(0.5);
        let mut flags = crate::battle::script::MatchFlags::default();
        flags.hero_music_enabled = false;
        let val = live_audio_value(&setup, &flags);
        assert_eq!(
            val.get("streams").and_then(|s| s.at(0)).and_then(|s| s.at(1)).and_then(ContentValue::as_str),
            Some("vo_main")
        );
        assert_eq!(
            val.get("appendedStreams").and_then(|a| a.at(0)).and_then(|a| a.at(1)).and_then(ContentValue::as_str),
            Some("vo_extra")
        );
        let lr = val.get("lowReinforcementsVo").and_then(|a| a.at(0)).unwrap();
        assert_eq!(lr.at(0).and_then(ContentValue::as_f64), Some(2.0));
        assert_eq!(lr.at(1).and_then(ContentValue::as_f64), Some(0.25));
        assert_eq!(lr.at(2).and_then(ContentValue::as_str), Some("vo_low"));
        assert!(matches!(lr.at(3), Some(ContentValue::Bool(true))));
        assert_eq!(lr.at(4).and_then(ContentValue::as_f64), Some(1.0));
        assert_eq!(val.get("dopplerFactor").and_then(ContentValue::as_f64), Some(0.5));
        assert!(matches!(val.get("enableHeroMusic"), Some(ContentValue::Bool(false))));
        assert!(matches!(val.get("enableHeroVo"), Some(ContentValue::Bool(true))));
    }

    #[test]
    fn mission_selection_rejects_empty_era_and_accepts_custom_single_char_era() {
        let base_opt = Options {
            family: GameFamily::Swbf2,
            map: "val1".into(),
            side: "rep".into(),
            mode: "con".into(),
            seed: 1,
            ..Options::default()
        };
        let empty = MissionSelection {
            family: GameFamily::Swbf2,
            map: "val1".into(),
            era: String::new(),
            mode: "con".into(),
            seed: 1,
        };
        assert!(empty.validate(&base_opt).is_err());

        let custom = MissionSelection { era: "k".into(), ..empty.clone() };
        assert!(custom.validate(&base_opt).is_ok());

        let cw = MissionSelection { era: "cw".into(), ..empty };
        assert!(cw.validate(&base_opt).is_ok());
    }

    #[test]
    fn optional_specialist_has_no_minimum_and_keeps_its_single_place() {
        assert_eq!(class_limits(-1, Some(1), 24).unwrap(), (0, 1));
        assert_eq!(class_limits(4, None, 2).unwrap(), (2, 2));
        assert!(class_limits(-2, Some(1), 24).is_err());
        assert!(class_limits(0, Some(-1), 24).is_err());
    }

    #[test]
    fn shared_landing_list_registers_all_present_hangars() {
        let names = ["absent", "port", "starboard"].map(str::to_owned);
        let mut found = Vec::new();
        landing_regions(&names, false, |name| {
            if name == "absent" { return false; }
            found.push(name.to_owned());
            true
        }).unwrap();
        assert_eq!(found, ["port", "starboard"]);
        assert!(landing_regions(&names, false, |_| false).is_err());
        assert!(landing_regions(&names, true, |_| false).is_ok());
        assert!(landing_regions(&[], false, |_| false).is_ok());
    }

    #[test]
    fn crowded_conquest_reserves_locals_and_both_lives_before_allocating_armies() {
        use crate::wire::bounds::{Capacity, Census};
        let teams = |a, b, locals| bfe_content::json::parse_bytes(json!({
            "1": {"units": a}, "2": {"units": b}, "3": {"units": locals}
        }).to_string().as_bytes()).unwrap();
        let map = Census { hulls: 40, items: 139, turrets: 81, ..Default::default() };
        let places = (Capacity::FULL.slots - map.hulls - map.items - map.turrets) / 4;
        for (locals, expected) in [(0, 31), (20, 21)] {
            let limit = army_limit(&teams(36, 36, locals), 1.0, 36, |n| n <= places);
            assert_eq!(limit, expected);
            let bodies = 2 * (2 * limit as usize + locals);
            assert!(Census { bodies, remotes: bodies, ..map }.check(Capacity::FULL).is_ok());
            assert!(Census { bodies: bodies + 4, remotes: bodies + 4, ..map }.check(Capacity::FULL).is_err());
        }
        assert_eq!(army_limit(&teams(36, 36, 0), 0.75, 36, |n| n <= places), 36);
        assert_eq!(army_limit(&teams(8, 36, 0), 1.0, 36, |n| n <= places), 36);
        assert_eq!(army_limit(&teams(36, 36, 0), 1.0, 36, |_| false), 36);
    }

    // A fixed sample of payloads exercises both sides of the capacity cut.
    // Real missions include further fields and can fit fewer soldiers.
    #[test]
    fn sample_conquest_fields_fit_at_36_per_army_and_exceed_the_budget_at_37() {
        use crate::wire::{
            bounds::{json_field_largest, summaries, unit_field_largest, Capacity, Census, Producer},
            PositionBounds,
        };

        let check_with = |army_units: usize, props: usize, both_sides: usize| {
            let places = 2 * army_units;
            let bodies = 2 * places;
            let remotes = bodies;
            let hulls = 8usize;
            let items = 50 + 25;
            let posts = 6usize;
            let mut producers = vec![
                Producer { schema: 6, count: bodies, largest: unit_field_largest(12) },
                Producer {
                    schema: crate::movement::soldier::swbf2::body::DISPLAY_SCHEMA,
                    count: bodies,
                    largest: crate::movement::soldier::swbf2::body::MAX_DISPLAY_BYTES,
                },
                Producer {
                    schema: 7,
                    count: props,
                    largest: json_field_largest(6, 1, &["destroyed".len(), "waiting".len()], 2),
                },
                Producer { schema: 8, count: hulls, largest: json_field_largest(8, 0, &[64], 0) + 4 },
            ];
            producers.extend(summaries(posts, places, both_sides));
            let fields: usize = producers.iter().map(|p| p.count).sum();
            let census = Census {
                bodies,
                hulls,
                items,
                turrets: 0,
                remotes,
                fields,
                identities: bodies + hulls,
            };
            let bounds = PositionBounds::from_map_extents([-2048.0; 3], [2048.0; 3]).unwrap();
            let slots = census.check(Capacity::FULL);
            let keyframe = census.check_keyframe(&producers, 4, &bounds, Capacity::FULL);
            (slots, keyframe)
        };

        let check_for = |army_units: usize, props: usize| check_with(army_units, props, usize::MAX);
        let (slots_ok, keyframe_ok) = check_for(CONQUEST_MAX_ARMY_UNITS as usize, 16);
        assert!(slots_ok.is_ok(), "36 units per army must fit protocol slots: {slots_ok:?}");
        let kf = keyframe_ok.expect("36 units per army must fit 256-part keyframe budget");
        assert!(kf.parts <= Capacity::FULL.parts, "parts={}", kf.parts);
        let (_, keyframe_over) = check_for(CONQUEST_MAX_ARMY_UNITS as usize + 1, 16);
        // A denser map fits the same entity slots, but its extra prop fields
        // force the largest admissible armies down before the session starts.
        let teams = bfe_content::json::parse_bytes(br#"{"1":{"units":36},"2":{"units":36}}"#).unwrap();
        let limit = army_limit(&teams, 1.0, 36, |places| check_for(places / 2, 128).1.is_ok()) as usize;
        assert!(limit < 36);
        assert!(check_for(limit, 128).1.is_ok());
        let (slots, keyframe) = check_for(limit + 1, 128);
        assert!(slots.is_ok() && keyframe.is_err());
        assert!(
            keyframe_over.is_err(),
            "37 units per army must exceed 256-part keyframe budget: got {keyframe_over:?} (36 had {kf:?})"
        );
        // Local play reserves both armies for the player and the initial viewpoint.
        let (slots, keyframe) = check_with(CONQUEST_MAX_ARMY_UNITS as usize + 4, 16, crate::world::admit::session::both_sides(true));
        assert!(slots.is_ok() && keyframe.is_ok(), "{keyframe:?}");
    }
}
