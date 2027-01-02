//! Native cold admission: building a battle's owners from the player's
//! content the way the JavaScript host builds them before the first tick
//! (createGame headless, then createLocalServer), inside one owning
//! World. The host hands over files and options; every row the JavaScript
//! marshals from content (`rows`) and every owner construction call it makes
//! (`sequence`) are made here, in its order, so a natively admitted world
//! equals the module-admitted one bank for bank.
pub mod mission;
pub mod network;
pub mod banks;
pub mod bodies;
pub mod dispatch;
pub mod fleet;
pub mod kernels;
pub mod rows;
pub mod sequence;
pub mod session;
pub mod spawn;
pub mod stock;
pub use dispatch::Returned;
pub use rows::{Call, Calls, Cx, Definitions, Ids, Rows};
pub use sequence::Stage;

use crate::gen::WorldTickSetup;
use crate::world::owner::World;
use bfe_content::files::Files;

/// What the battle is asked for: the setup builder's options (the battle
/// URL and tools/world-hash.mjs's arguments) as the simulation needs them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Options {
    /// The game the battle belongs to: the 2004 game unless the battle's
    /// entry named the 2005 game. It selects the movement profile, the input
    /// tables, the wire bounds and records. Admission refuses a family this
    /// build cannot play.
    pub family: bfe_family::GameFamily,
    pub map: String,
    pub side: String,
    /// The mode (`"conquest"`; a 2005 battle may name another, such as `"eli"`).
    /// A 2004 battle carries it without using or writing it.
    pub mode: String,
    /// `?ai=enhanced`; false is the Classic AI.
    pub enhanced: bool,
    pub seed: u32,
    pub heroes: bool,
    /// `?unit=`: the player's class, else the side's first.
    pub unit: Option<String>,
    /// Opposing infantry class for a local stand-in roster.
    pub practice_target: Option<String>,
    /// The name createLocalServer gives its one player (the profile's
    /// playerName); None is addPlayer's default, "Player".
    pub name: Option<String>,
    /// The player's bot settings (aiMode off, aiDifficulty, battleSize).
    pub bots: Bots,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(),
            side: "rep".into(),
            mode: bfe_family::DEFAULT_MODE.into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            practice_target: None,
            name: None,
            bots: Bots::default(),
        }
    }
}

/// The player's settings the world is built with: whether any bots are
/// fielded (aiMode "off" fields none: the player is alone), the Classic
/// difficulty tier (easy 1, medium 2, hard 3), the battle size's unit scale
/// in percent (full 100, reduced 75, small 50), and whether a hit from the
/// victim's own team hurts (friendlyFire, on by default as in the 2004 game).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Bots {
    pub fielded: bool,
    pub tier: u8,
    pub scale_percent: u8,
    pub friendly_fire: bool,
    /// The host's spawn protection in whole seconds (the 2004 game's Spawn Invincibility,
    /// 0 to 10): a player's soldier takes no damage for this long after it enters. 0, the
    /// default, is none, and is left out of a written record so one stays as it was.
    #[serde(default, skip_serializing_if = "no_spawn_protection")]
    pub spawn_protection: u8,
    /// A Conquest battle's starting reinforcements as a percentage of the map's
    /// own count (1..=1000). `None` (and 100%) keeps the map's authored count
    /// and is omitted when serialized so default records stay identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reinforcement_percent: Option<u32>,
}
fn no_spawn_protection(seconds: &u8) -> bool { *seconds == 0 }
/// Normalizes a Conquest reinforcement percentage: values outside 1..=1000 or
/// equal to the default 100% map to `None`.
pub fn normalize_reinforcement_percent(percent: Option<u32>) -> Option<u32> {
    percent.filter(|pct| (1..=1000).contains(pct) && *pct != 100)
}
impl Default for Bots {
    fn default() -> Self {
        Self {
            fielded: true,
            tier: 2,
            scale_percent: 100,
            friendly_fire: true,
            spawn_protection: 0,
            reinforcement_percent: None,
        }
    }
}
impl Bots {
    /// SetUnitCount's multiplier: none at all when no bots are fielded.
    pub fn unit_scale(&self) -> f64 {
        if self.fielded { f64::from(self.scale_percent.clamp(1, 100)) / 100.0 } else { 0.0 }
    }
    /// The difficulty tier the AI is built with, easy to hard.
    pub fn tier(&self) -> f64 { f64::from(self.tier.clamp(1, 3)) }
    /// The settings' words, as game.js reads them: aiMode ("off" fields no
    /// bots), aiDifficulty (`TIER`: easy, medium, hard, else medium) and
    /// battleSize (`BATTLE_SIZES`: full, large 3/4, small 1/2).
    pub fn read(mode: &str, difficulty: &str, size: &str) -> Self {
        let tier = match difficulty.to_ascii_lowercase().as_str() { "easy" => 1, "hard" => 3, _ => 2 };
        let scale_percent = match size { "large" => 75, "small" => 50, _ => 100 };
        Self {
            fielded: mode != "off",
            tier,
            scale_percent,
            friendly_fire: true,
            spawn_protection: 0,
            reinforcement_percent: None,
        }
    }
}
/// Whether a battle's query names one whose parked craft stop rounds where they are drawn: its bots
/// are Enhanced or off. A query that names no bots is Classic, as the server reads it.
pub fn query_draws_hulls(query: &bfe_content::mission::Query) -> bool {
    matches!(query.get("ai"), "enhanced" | "off")
}
impl Options {
    /// Whether parked craft stop rounds where they are drawn: every battle but one that is Classic
    /// by the player's or the host's choice. One without bots has no Classic bots, so it counts too.
    pub fn drawn_hulls(&self) -> bool { self.enhanced || !self.bots.fielded }
    /// The bots' word in the battle's query: `enhanced`, `off` when none are fielded, else `classic`.
    pub fn ai(&self) -> &'static str {
        if self.enhanced { "enhanced" } else if self.bots.fielded { "classic" } else { "off" }
    }
    /// `['rep', 'cis'].includes(side) ? 'cw' : 'gcw'`.
    pub fn era(&self) -> &'static str {
        if self.side == "rep" || self.side == "cis" { "cw" } else { "gcw" }
    }
    /// The battle's query, word for word as the client and the harness compose it.
    /// A 2005 battle adds `family=swbf2` and a mode other than conquest.
    pub fn query(&self) -> String {
        let mut query = format!("?map={}&side={}&era={}&ai={}&seed={}", self.map, self.side, self.era(),
            self.ai(), self.seed);
        if self.heroes { query.push_str("&heroes=1"); }
        if let Some(unit) = &self.unit { query.push_str("&unit="); query.push_str(unit); }
        if self.family == bfe_family::GameFamily::Swbf2 {
            query.push_str("&family=swbf2");
            if let Some(target) = &self.practice_target { query.push_str("&practiceTarget="); query.push_str(target); }
            if self.mode != bfe_family::DEFAULT_MODE { query.push_str("&mode="); query.push_str(&self.mode); }
        }
        query
    }
}

/// Pool keys of the owners a live host drives after admission. Keys inside
/// this World only, never addresses or process-global identities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Handles {
    /// The local human's input mailbox (input_mailbox_create).
    pub mailbox: u32,
    /// The local human's players entry (players_create).
    pub player: u32,
    /// The publication session (wire_publish_create) and its host (wire_host_create).
    pub publication: u32,
    pub host: u32,
    /// The entity edge queue (wire_edges_create) and the client's store source.
    pub edges: u32,
    pub client: u32,
    /// What the per-tick host's presentation capture writes through
    /// (sim::host::Capture): the wire's combat capture (wire_combat_create),
    /// the presentation encoder (wire_presentation_create) and the store
    /// source whose registry names weapons and definitions
    /// (wire_store_source_create).
    pub combat: u32,
    pub presentation: u32,
    pub store_source: u32,
}

/// An admitted battle: what createLocalServer's welcome tells the client and
/// what the first tick row needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Admitted {
    /// The battle's game, as admitted.
    pub family: bfe_family::GameFamily,
    /// WorldOperation's setup row (the water clock), already applied.
    pub setup: WorldTickSetup,
    pub handles: Handles,
    /// Position codebook resolved from the map before the welcome snapshot.
    pub wire_bounds: crate::wire::PositionBounds,
    /// `world.player(id).playerId`: the local human's id in publications.
    pub player_id: f64,
    /// The entity registry descriptor the welcome carries (entity-registry).
    pub registry: serde_json::Value,
    /// preparePhase's foreign-row count for the first tick (WorldTickInput.units).
    pub units: u32,
    /// createLocalServer.welcome's two text events (entity-registry, then
    /// welcome) and the initial publication's packet bytes that follow them.
    pub welcome: [String; 2],
    pub publication: Vec<u8>,
    /// Exact spans and reliable records produced with the welcome byte arena.
    pub publication_output: crate::gen::WirePublicationOutput,
}

/// Why admission did not produce a world. Every variant names the stage, so
/// a host can tell a missing body (Unavailable) from content it cannot play.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmitError {
    /// The selected script failed during setup and the battle is a draw.
    MissionSetup(String),
    /// The stage has no native body yet.
    Unavailable(Stage),
    /// The requested game family is not available in this build.
    Family(bfe_family::UnavailableFamily),
    /// Content the stage could not load or read (the message is the loader's).
    Content { stage: Stage, message: String },
    /// An owner refused a row, as the export would answer null.
    Refused { stage: Stage, call: String },
    /// The sequence has no body for an export of that name.
    NoBody { stage: Stage, call: String },
}
impl std::fmt::Display for AdmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdmitError::MissionSetup(message) => f.write_str(message),
            AdmitError::Unavailable(stage) => write!(f, "native admission has no body for {stage:?}"),
            AdmitError::Family(err) => write!(f, "{err}"),
            AdmitError::Content { stage, message } => write!(f, "{stage:?}: {message}"),
            AdmitError::Refused { stage, call } => write!(f, "{stage:?}: {call} refused its row"),
            AdmitError::NoBody { stage, call } => write!(f, "{stage:?}: the sequence has no body for {call}"),
        }
    }
}

/// Whether the sequence has bodies. True now that owner construction is wired.
pub const fn provided() -> bool { true }

/// The unit registry's members (Units.list) as admission left
/// them, for the replay driver's comparison with a recorded host's.
pub fn registry_members(world: &World) -> &[crate::gen::Member] { &world.sim.store.units.list }

/// A text of the world's string table, for the replay driver's comparison
/// of admitted rows with a recorded host's (each side's ids are its own).
pub fn string_text(world: &World, id: crate::store::StrId) -> String {
    world.sim.strings.list.get(id.0 as usize).map(|units| String::from_utf16_lossy(units)).unwrap_or_default()
}

/// The world's string table as admission left it (the replay driver checks
/// the host's interns against it).
pub fn string_table(world: &World) -> &crate::store::Strings { &world.sim.strings }

/// The whole path: load the battle's content as game.js fetches it, make the
/// rows the JavaScript marshals, construct every owner in its order, admit the
/// local human and the publication host. One call a battle, before any tick.
pub fn admit(world: &mut World, files: &dyn Files, options: &Options) -> Result<Admitted, AdmitError> {
    admit_with_rows(world, files, options).map(|(admitted, _)| admitted)
}

/// The same path, also answering every call the sequence dispatched: the
/// replay driver compares them with a recorded host's calls one by one.
pub fn admit_with_rows(world: &mut World, files: &dyn Files, options: &Options) -> Result<(Admitted, Rows), AdmitError> {
    let mut rows = Rows::default();
    admit_into(world, files, options, &mut rows).map(|admitted| (admitted, rows))
}

/// `admit_with_rows` keeping the rows in the caller's buffer, so a driver
/// still has the calls dispatched before a failure.
pub fn admit_into(world: &mut World, files: &dyn Files, options: &Options, rows: &mut Rows) -> Result<Admitted, AdmitError> {
    admit_policy(world, files, options, rows, false)
}

/// Menu launches keep their admitted player parked until class/post selection.
pub fn admit_spawn_screen(world: &mut World, files: &dyn Files, options: &Options) -> Result<Admitted, AdmitError> {
    admit_policy(world, files, options, &mut Rows::default(), true)
}

/// Family-explicit battle admission (2005 targets name their family and
/// mission). `GameFamily::Swbf1` always delegates directly to the untouched
/// 2004 admission path.
pub fn admit_for_family(
    world: &mut World,
    files: &dyn Files,
    family: bfe_content::GameFamily,
    options: &Options,
    mission: Option<&str>,
    spawn_screen: bool,
) -> Result<Admitted, AdmitError> {
    if family == bfe_content::GameFamily::Swbf1 {
        if mission.is_some() {
            return Err(AdmitError::Content {
                stage: Stage::Content,
                message: "2004 admission does not accept a mission override".into(),
            });
        }
        return admit_policy(world, files, options, &mut Rows::default(), spawn_screen);
    }
    // The battle's game is one value: the options' family is the one loaded.
    let options = &Options { family, ..options.clone() };
    let loader = bfe_content::battle::Loader::new(files);
    let mut query = options.query();
    if let Some(m) = mission {
        query.push_str("&mission=");
        query.push_str(m);
    }
    if spawn_screen {
        query.push_str("&spawnscreen=1");
    }
    let battle = bfe_content::battle::Battle::load_for_family(&loader, family, &options.map, &query)
        .map_err(|message| AdmitError::Content { stage: Stage::Content, message })?;
    let content = bfe_content::content::Content::build(battle)
        .map_err(|message| AdmitError::Content { stage: Stage::Content, message })?;
    sequence::run_into(world, &content, files, options, &mut Rows::default())
}

fn admit_policy(world: &mut World, files: &dyn Files, options: &Options, rows: &mut Rows, screen: bool) -> Result<Admitted, AdmitError> {
    options.family.require_available().map_err(AdmitError::Family)?;
    let loader = bfe_content::battle::Loader::new(files);
    let mut query = options.query();
    if screen { query.push_str("&spawnscreen=1"); }
    let battle = bfe_content::battle::Battle::load(&loader, &options.map, &query)
        .map_err(|message| AdmitError::Content { stage: Stage::Content, message })?;
    let content = bfe_content::content::Content::build(battle)
        .map_err(|message| AdmitError::Content { stage: Stage::Content, message })?;
    sequence::run_into(world, &content, files, options, rows)
}

#[cfg(test)]
mod bot_settings {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingFiles(AtomicUsize);
    impl Files for CountingFiles {
        fn read(&self, _path: &str) -> Option<std::rc::Rc<[u8]>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Some(std::rc::Rc::from(&b"{}"[..]))
        }
    }

    #[test]
    fn off_fields_no_bots_and_sizes_scale_the_rosters() {
        let off = Bots::read("off", "hard", "small");
        assert!(!off.fielded);
        assert_eq!(off.unit_scale(), 0.0);
        let classic = Bots::read("classic", "Easy", "large");
        assert_eq!((classic.fielded, classic.tier(), classic.unit_scale()), (true, 1.0, 0.75));
        assert_eq!(Bots::read("enhanced", "", "full"), Bots::default());
    }

    // The build plays the 2005 game: its admission goes on to its content,
    // locally and on the network (here an empty folder, so a content error).
    #[test]
    fn a_2005_admission_goes_to_its_content_locally_and_on_network() {
        let opts = Options {
            family: bfe_family::GameFamily::Swbf2,
            map: "kam9".into(),
            side: "all".into(),
            mode: "hunt".into(),
            ..Options::default()
        };
        let files = CountingFiles(AtomicUsize::new(0));
        let mut world = World::new();
        let err = admit(&mut world, &files, &opts).unwrap_err();
        assert!(err.to_string().starts_with("Content: "), "{err}");
        assert!(files.0.load(Ordering::SeqCst) > 0);

        let ctx = crate::abi::context::Context::new();
        let net_err = ctx.world_network_admit(&files, &opts).unwrap_err();
        assert!(!net_err.message().contains("not available"), "{}", net_err.message());
        let _ = ctx.dispose();
    }

    #[test]
    fn a_2004_query_never_carries_family_or_mode() {
        for mode in ["conquest", "duel", "ConQuest", ""] {
            let options = Options { mode: mode.into(), ..Options::default() };
            assert_eq!(options.query(), "?map=nab2&side=rep&era=cw&ai=classic&seed=1", "{mode}");
        }
        let later = Options { family: bfe_family::GameFamily::Swbf2, map: "kam9".into(), side: "all".into(), ..Options::default() };
        assert_eq!(later.query(), "?map=kam9&side=all&era=gcw&ai=classic&seed=1&family=swbf2");
        let named = Options { mode: "hunt".into(), ..later };
        assert_eq!(named.query(), "?map=kam9&side=all&era=gcw&ai=classic&seed=1&family=swbf2&mode=hunt");
    }

    /// A small 2005 battle on a Space-style map (no terrain): a moving ship,
    /// a crate, one Republic soldier with a rocket, a guided droid and a
    /// detpack.
    pub(super) fn bay_files() -> bfe_content::files::MemFiles {
        use bfe_content::{files::MemFiles, zero_hash};

        let f32b = |xs: &[f32]| -> Vec<u8> { xs.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let u32b = |xs: &[u32]| -> Vec<u8> { xs.iter().flat_map(|x| x.to_le_bytes()).collect() };

        let mut files = MemFiles::default();
        files.insert("common/common.json", br#"{"family":"swbf2","textures":{}}"#.to_vec());
        let root_crc = zero_hash::crc_hex("DummyRoot");
        let idle_crc = zero_hash::crc_hex("human_rifle_stand_idle_emote_full");
        files.insert(
            "common/anim_banks.json",
            format!(
                r#"{{"fps":30,"banks":{{"human_0":{{"clips":[{{"crc":"{idle_crc}","flags":0,"frames":2,"offset":0,"tracks":["{root_crc}"]}}]}}}}}}"#
            )
            .into_bytes(),
        );
        files.insert("common/anim_banks.bin", f32b(&[0.0; 14]));
        files.insert("maps/bay1/collision.bin", f32b(&[-20.0, 0.0, -20.0, 20.0, 0.0, -20.0, 0.0, 0.0, 20.0]));
        files.insert("maps/bay1/collision_index.bin", u32b(&[0, 1, 2]));
        files.insert("maps/bay1/collision_poly.bin", u32b(&[0]));
        files.insert("maps/bay1/props.bin", f32b(&[0.0; 24]));
        files.insert("maps/bay1/props_index.bin", u32b(&[0, 1, 2]));
        files.insert(
            "maps/bay1/props_collision.bin",
            f32b(&[-1.0, 0.0, -1.0, 1.0, 0.0, -1.0, 0.0, 2.0, 1.0]),
        );
        files.insert("maps/bay1/props_collision_index.bin", u32b(&[0, 1, 2]));
        files.insert("maps/bay1/props_collision_poly.bin", u32b(&[0]));
        files.insert(
            "maps/bay1/props.json",
            br#"{
                "family": "swbf2",
                "models": {
                    "cruiser_hull": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}],
                    "static_crate": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}]
                },
                "collision": {
                    "cruiser_hull": {"firstTriangle": 0, "triangleCount": 1},
                    "static_crate": {"firstTriangle": 0, "triangleCount": 1}
                },
                "instances": [
                    {"name":"orbit_ship","class":"ship_cls","base":"destructablebuilding","model":"cruiser_hull","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,50,10,0,1],"properties":[["MaxHealth","5000"]]},
                    {"name":"deck_crate","class":"crate_cls","base":"destructablebuilding","model":"static_crate","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-10,0,0,1],"properties":[["MaxHealth","500"]]}
                ]
            }"#
            .to_vec(),
        );
        files.insert(
            "maps/bay1/map.json",
            br#"{
                "family": "swbf2",
                "bounds": {"min": [-100, -50, -100], "max": [100, 50, 100]},
                "wireBounds": {"min": [-120, -60, -120], "max": [120, 60, 120]},
                "meshes": [], "lights": [], "regions": [], "deathRegions": [], "paths": [],
                "spawns": {"sp_blue": [[0, 1, 0, 0]]},
                "commandPosts": [{"name":"cp1","team":1,"spawnPath":"sp_blue","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}],
                "worldAnimations": {
                    "clips": {"orbit": {"duration": 10.0, "loop": true, "localTranslation": false, "positions": [{"time":0,"value":[0,0,0],"type":1},{"time":10,"value":[20,0,0],"type":1}], "rotations": []}},
                    "groups": {"g1": {"defaultOn": true, "bindings": [{"clip":"orbit","object":"orbit_ship"}]}},
                    "hierarchies": []
                },
                "missions": {"bay1c_ass": {"layers": [], "sides": {"rep": ["bay_demo"]}}},
                "layers": {}
            }"#
            .to_vec(),
        );
        files.insert(
            "sides/rep/units.json",
            br#"{
                "units": {
                    "bay_demo": {
                        "class": "bay_demo",
                        "base": "soldier",
                        "model": "demo_rig",
                        "actor": "actors/demo_rig.json",
                        "properties": [
                            ["MaxHealth", "300"], ["ControlSpeed", "stand 4 3 2"],
                            ["ControlSpeed", "crouch 2 1 2"], ["ControlSpeed", "jump 3 2 2"],
                            ["ControlSpeed", "jet 1 1 2"], ["ControlSpeed", "sprint 6 2 1"],
                            ["ControlSpeed", "roll 4 1 1"], ["ControlSpeed", "tumble 2 2 1"],
                            ["SprintAccelerateTime", "2"], ["EnergyBar", "18"],
                            ["EnergyRestore", "1"], ["EnergyRestoreIdle", "2"],
                            ["EnergyDrainSprint", "1"], ["EnergyMinSprint", "3"],
                            ["EnergyCostJump", "1"], ["EnergyCostRoll", "2"], ["JumpHeight", "1"],
                            ["JumpForwardSpeedFactor", "1"], ["JumpStrafeSpeedFactor", "1"],
                            ["RollSpeedFactor", "1"]
                        ],
                        "weapons": [
                            {
                                "class": "bay_rocket",
                                "base": "launcher",
                                "RoundsPerClip": "4",
                                "ordnance": {
                                    "class": "bay_rocket_ord",
                                    "base": "missile",
                                    "Velocity": "60",
                                    "LifeSpan": "4",
                                    "MaxDamage": "150",
                                    "ExplosionName": {
                                        "class": "bay_rocket_exp",
                                        "base": "explosion",
                                        "Damage": "300",
                                        "DamageRadius": "5.5"
                                    }
                                }
                            },
                            {
                                "class": "bay_seeker",
                                "base": "remote",
                                "SwitchImmediately": "1",
                                "ordnance": {
                                    "class": "bay_seeker_body",
                                    "base": "flyer",
                                    "GuidedMissile": "1",
                                    "MinSpeed": "10.0",
                                    "MaxSpeed": "20.0",
                                    "BoostSpeed": "50.0",
                                    "GuidedMissileBoostExplosionSpeedThreshold": "0.6",
                                    "ExplosionDestruct": {
                                        "class": "bay_seeker_exp",
                                        "base": "explosion",
                                        "Damage": "90",
                                        "DamageRadius": "3.5"
                                    },
                                    "ExplosionCritical": {
                                        "class": "bay_seeker_crit",
                                        "base": "explosion",
                                        "Damage": "410",
                                        "DamageRadius": "9.5"
                                    }
                                }
                            },
                            {
                                "class": "bay_detpack",
                                "base": "detonator",
                                "RoundsPerClip": "2",
                                "ordnance": {
                                    "class": "bay_detpack_mine",
                                    "base": "mine",
                                    "MaxHealth": "50",
                                    "ExplosionTrigger": {
                                        "class": "bay_detpack_exp",
                                        "base": "explosion",
                                        "Damage": "450",
                                        "DamageRadiusInner": "4.0",
                                        "DamageRadiusOuter": "7.0"
                                    }
                                }
                            }
                        ]
                    }
                }
            }"#
            .to_vec(),
        );
        files.insert("sides/rep/weapons.json", br#"{"models":{},"firePoints":{}}"#.to_vec());
        files.insert("sides/rep/weapons.bin", Vec::new());
        files.insert("sides/rep/weapons_index.bin", Vec::new());
        files.insert("sides/rep/anim_banks.json", br#"{"fps":30,"banks":{},"packages":{}}"#.to_vec());
        files.insert("sides/rep/anim_banks.bin", Vec::new());
        files.insert(
            "sides/rep/actors/demo_rig.json",
            br#"{"bones":[{"name":"DummyRoot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}]}"#.to_vec(),
        );
        files.insert("sides/rep/actors/demo_rig.bin", f32b(&[0.0; 27]));
        files.insert("sides/rep/actors/demo_rig_index.bin", u32b(&[0, 1, 2]));
        files
    }

    fn bay_options() -> super::Options {
        super::Options {
            family: bfe_content::GameFamily::Swbf2,
            mode: "ass".into(),
            map: "bay1".into(),
            side: "rep".into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            practice_target: None,
            name: None,
            bots: Bots::default(),
            ..super::Options::default()
        }
    }

    #[test]
    fn scripted_field_uses_active_sources_and_independent_moving_damage_targets() {
        use bfe_content::{asteroids::Fill, battle::{Battle, Loader}, content::Content};
        let mut files = bay_files();
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["classes"] = crate::test_json(r#"{"rock": {"base": "asteroid", "properties": [
            ["GeometryName", "STATIC_CRATE"], ["MaxHealth", "7000"], ["MaxOmega", "0.5"],
            ["DestroyedGeometryName", "STATIC_CRATE"], ["UnbuiltGeometryName", "STATIC_CRATE"]
        ]}}"#);
        map["paths"] = crate::test_json(r#"[{"name":"trail","spline":"Linear",
            "nodes":[{"position":[0,10,0]},{"position":[40,10,0]}]},
            {"name":"TRAIL","spline":"Linear","nodes":[{"position":[0,90,0]},{"position":[40,90,0]}]}]"#);
        map["layers"]["other"] = crate::test_json(r#"{"regions":[{"name":"hidden","type":"box","size":[1,1,1],"center":[0,0,0]}]}"#);
        map["layers"]["belt"] = crate::test_json(r#"{"regions":[{"name":"field","type":"box","size":[9,8,7],"center":[40,0,30]}]}"#);
        map["missions"]["bay1c_ass"]["layers"] = crate::test_json(r#"["belt"]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        let options = bay_options();
        let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
        let load = |fills: &[Fill]| Battle::load_swbf2(&Loader::new(&files), "bay1", &query, fills);
        let field = Fill {
            source: " FIELD ".into(), class: " Rock.ODF ".into(), count: 198, offset: None,
            min: [1., 0., 0.], max: [1., 0., 0.],
        };
        let calls = [
            Fill { source: "trail".into(), count: 2, offset: Some(0.), ..field.clone() },
            field.clone(),
            Fill { source: "hidden".into(), count: 1, ..field.clone() },
            Fill { class: "unavailable".into(), count: 1, ..field.clone() },
        ];
        assert_eq!(load(&[]).unwrap().swbf2.unwrap().map_admission.placed.len(), 2);
        assert!(load(&[Fill { count: 512, ..field }]).is_err(), "existing animation also uses a slot");
        let battle = load(&calls).unwrap();
        let data = &battle.swbf2.as_ref().unwrap().map_admission;
        assert_eq!(data.placed.len(), 202);
        assert_eq!(data.placed[1].name, "deck_crate");
        assert!(data.placed[2..].iter().all(|p| p.destroyed_model.is_none() && p.unbuilt_model.is_none()
            && p.destroyed_collision.is_none() && p.unbuilt_collision.is_none()));
        assert_eq!(data.placed[2].position, [10., 10., 0.]);
        assert_eq!(data.placed[3].position, [30., 10., 0.]);
        assert!(data.placed[4..].iter().all(|p| p.visible && p.collision.is_some()
            && (31.0..=49.0).contains(&p.position[0]) && (23.0..=37.0).contains(&p.position[2])));
        assert_eq!(data.asteroid_notes.len(), 2);
        assert!(data.asteroid_notes[0].contains("hidden") && data.asteroid_notes[1].contains("unavailable"));
        let second = load(&calls).unwrap();
        let same = &second.swbf2.as_ref().unwrap().map_admission.placed;
        assert!(same.iter().zip(&data.placed).all(|(a, b)| a.matrix == b.matrix));
        let (mut joined, binding) = crate::space::build_space_world_anims(&second, &[], &[]);
        assert_eq!(joined.group_count(), 1);
        assert_eq!(binding.len(), 201);
        let content = Content::build(battle).unwrap();
        assert_eq!(content.prop_bodies.iter().filter(|b| b.world_animated).count(), 201);
        let mut world = World::new();
        sequence::run_into(&mut world, &content, &files, &options, &mut Rows::default()).unwrap();
        let first = world.space_building_by_name("__asteroid_0_0").unwrap();
        let other = world.space_building_by_name("__asteroid_0_1").unwrap();
        let start = world.space_building_snapshot(first).unwrap();
        assert_eq!(start.health, 7000.);
        assert!(start.alive && start.collidable && start.visible);
        for _ in 0..60 {
            assert!(world.space_step_tick(crate::space::SPACE_FIXED_DT));
        }
        joined.pose_from_clocks(&[], 60.);
        let live = world.space_building_snapshot(first).unwrap();
        let matrix = joined.live_matrix_of("__asteroid_0_0").unwrap();
        assert_eq!(live.position, [11., 10., 0.]);
        assert_eq!(&matrix[12..15], &live.position);
        let body = |n: &str| world.space_animated_objects().iter()
            .find(|obj| obj.name == n).unwrap().bodies[0].unwrap().0;
        let (a, b) = (body("__asteroid_0_0"), body("__asteroid_0_1"));
        assert_ne!(a, b);
        assert_eq!(world.space_body_enabled(a), Some(true));
        assert!(world.space_kill_building(first, None));
        assert!(world.space_step_tick(crate::space::SPACE_FIXED_DT));
        let dead = world.space_building_snapshot(first).unwrap();
        assert!(!dead.alive && dead.health == 0.);
        // The destroyed look has no collision. Check the kernel, since
        // script visibility and collision switches persist across looks.
        assert_eq!(world.space_body_enabled(a), Some(false));
        assert_eq!(world.space_body_enabled(b), Some(true));
        assert!(world.space_building_snapshot(other).unwrap().alive);
    }

    #[test]
    fn scripted_field_on_terrain_matches_ground_view_collision_and_damage_without_groups() {
        use crate::{battle::ground_anims::{self, GroundAnims}, units::f3_props};
        use bfe_content::{asteroids::Fill, battle::{Battle, Loader}, content::Content};
        let mut files = bay_files();
        let terrain = [-40., 0., -40., 40., 0., -40., -40., 0., 40., 40., 0., 40.];
        files.insert("maps/bay1/terrain_collision.bin", terrain.into_iter().flat_map(f32::to_le_bytes).collect());
        files.insert("maps/bay1/terrain_collision_index.bin", [0, 1, 2, 1, 3, 2].into_iter().flat_map(u32::to_le_bytes).collect());
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["worldAnimations"] = crate::test_json(r#"{}"#);
        map["classes"] = crate::test_json(r#"{"rock": {"base":"asteroid","properties":[
            ["GeometryName","static_crate"],["MaxHealth","500"],["MaxOmega","0.5"]
        ]}}"#);
        map["paths"] = crate::test_json(r#"[{"name":"trail","spline":"Linear",
            "nodes":[{"position":[0,10,0]},{"position":[40,10,0]}]}]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        let options = bay_options();
        let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
        let fill = Fill { source: "trail".into(), class: "rock".into(), count: 2, offset: Some(0.),
            min: [1., 0., 0.], max: [1., 0., 0.] };
        let battle = Battle::load_swbf2(&Loader::new(&files), "bay1", &query, &[fill]).unwrap();
        let mut view = GroundAnims::admit(&battle, &[], &[]).unwrap();
        assert_eq!(view.animations().group_count(), 0);
        let content = Content::build(battle).unwrap();
        let mut world = World::new();
        sequence::run_into(&mut world, &content, &files, &options, &mut Rows::default()).unwrap();
        assert!(world.space.is_none());
        for _ in 0..60 {
            ground_anims::step_in(&mut world, crate::space::SPACE_FIXED_DT);
        }
        // A late view receives no group clocks. The shown tick alone
        // recovers both the position and the orientation of each rock.
        view.pose_from_clocks(&[], 60.);
        assert_eq!(view.asteroid_poses().len(), 2);
        assert_eq!(world.collision.blast_asteroids.len(), 2);
        for ((id, matrix), x) in view.asteroid_poses().zip([11., 31.]) {
            assert_eq!(&matrix[12..15], &[x, 10., 0.]);
            let body = f3_props::building_kernel_bodies_in(&world, id)[0].unwrap();
            assert_eq!(&world.collision.state.bodies[body as usize].matrix, matrix);
            assert!(world.collision.blast_asteroids.contains(&body));
            assert_eq!(f3_props::melee_facts_in(&mut world, id).position.x, x);
        }
    }

    #[test]
    fn scripted_asteroids_exclude_repair_rebuild_and_ai_service_while_preserving_buildings() {
        use bfe_content::{asteroids::Fill, battle::{Battle, Loader}, content::Content};
        use crate::{
            ai::owned::entities::Entity,
            battle::live::Definition as RepairDef,
            gen::{RepairTarget, Unit},
            ordnance::defs::{ExplosionDef, Field},
            space::{combat::SpaceDamagePacket, SpaceEvent, SPACE_FIXED_DT},
            store::Ref,
            units::{f3, f3_props},
        };

        let mut files = bay_files();
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["classes"] = crate::test_json(r#"{"rock": {"base": "asteroid", "properties": [
            ["GeometryName", "STATIC_CRATE"], ["MaxHealth", "7000"], ["MaxOmega", "0.5"]
        ]}}"#);
        map["paths"] = crate::test_json(r#"[{"name":"trail","spline":"Linear",
            "nodes":[{"position":[20,0,0]},{"position":[40,0,0]}]}]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        let options = bay_options();
        let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
        let fills = [Fill {
            source: "trail".into(), class: "rock".into(), count: 1, offset: Some(0.),
            min: [0., 0., 0.], max: [0., 0., 0.],
        }];
        let battle = Battle::load_swbf2(&Loader::new(&files), "bay1", &query, &fills).unwrap();
        let content = Content::build(battle).unwrap();
        let mut world = World::new();
        sequence::run_into(&mut world, &content, &files, &options, &mut Rows::default()).unwrap();

        let crate_idx = world.space_building_by_name("deck_crate").unwrap();
        let rock_idx = world.space_building_by_name("__asteroid_0_0").unwrap();
        let crate_ref = Ref::<crate::gen::Building>::new(crate_idx as u32, 1);
        let rock_ref = Ref::<crate::gen::Building>::new(rock_idx as u32, 1);
        let crate_target = RepairTarget::Building(crate_ref);
        let rock_target = RepairTarget::Building(rock_ref);

        // AI engineer service candidates include ordinary buildings and exclude scripted asteroids.
        {
            let ai = world.ai.battle().expect("admitted AI");
            let crate_wrapper = ai.state.entities.find(Entity::BuildingService(crate_ref)).unwrap();
            let rock_wrapper = ai.state.entities.find(Entity::BuildingService(rock_ref)).unwrap();
            assert!(ai.state.candidates.matches(crate_wrapper, crate_target));
            assert!(!ai.state.candidates.matches(rock_wrapper, rock_target));
            let snap = ai.state.candidates.snapshot(&world.sim.store, &ai.state.entities);
            assert!(snap.contains(&crate_wrapper));
            assert!(!snap.contains(&rock_wrapper));
        }

        // Damage both the ordinary crate and the asteroid.
        let hit = |dmg| SpaceDamagePacket {
            raw_damage: dmg, scales: [1.0; 5], shield_scale: 1.0,
            attacker_unit: None, attacker_team: 1, attacker_is_ai: false,
        };
        assert_eq!(world.space_damage_building(crate_idx, &hit(300.0)).hull_loss, 300.0);
        assert_eq!(world.space_damage_building(rock_idx, &hit(2000.0)).hull_loss, 2000.0);
        assert_eq!(world.space_building_snapshot(crate_idx).unwrap().health, 200.0);
        assert_eq!(world.space_building_snapshot(rock_idx).unwrap().health, 5000.0);

        let cutter = RepairDef {
            repair: [Field::Num(250.0), Field::Num(250.0), Field::Num(250.0), Field::Num(250.0)],
            target_vehicle: Field::Num(1.0),
            target_neutral: Field::Num(1.0),
            target_enemy: Field::Num(0.0),
            target_friendly: Field::Num(1.0),
            range: Field::Num(15.0),
            angle: Field::Num(25.0),
            shield_scale: Field::Num(1.0),
            explosion: ExplosionDef::read(|_| Field::Undefined),
        };
        let repairer = world.sim.store.unit.insert(Unit { alive: true, team: 1.0, ..Default::default() });

        // Damaged asteroid: fusion-cutter lock-on, repair_in, and space_repair_building all reject it.
        let rock_pos = world.space_building_snapshot(rock_idx).unwrap().position;
        let crate_pos = world.space_building_snapshot(crate_idx).unwrap().position;
        let mut rock_lock = None;
        let mut crate_lock = None;
        let mut rock_repaired = true;
        let mut crate_repaired = false;
        f3::with_services_in(&mut world, |w, s| {
            let mut s = s.unwrap();
            rock_lock = f3_props::lock_on_in(
                w, three::Vector3::new(rock_pos[0], rock_pos[1], rock_pos[2] - 5.0),
                three::Vector3::new(0.0, 0.0, 1.0), &cutter, None, false, 1.0, s.reborrow(),
            );
            crate_lock = f3_props::lock_on_in(
                w, three::Vector3::new(crate_pos[0], crate_pos[1], crate_pos[2] - 5.0),
                three::Vector3::new(0.0, 0.0, 1.0), &cutter, None, false, 1.0, s.reborrow(),
            );
            rock_repaired = f3_props::repair_in(w, Some(rock_target), &cutter, 1.0, repairer, s.reborrow());
            crate_repaired = f3_props::repair_in(w, Some(crate_target), &cutter, 1.0, repairer, s.reborrow());
        });
        assert_eq!(rock_lock, None);
        assert_eq!(crate_lock, Some(crate_target));
        assert!(!rock_repaired);
        assert!(crate_repaired);
        assert_eq!(world.space_building_snapshot(rock_idx).unwrap().health, 5000.0);
        assert_eq!(world.space_building_snapshot(crate_idx).unwrap().health, 450.0);
        assert_eq!(world.space_repair_building(rock_idx, 500.0, 1), 0.0);
        assert!(world.space_repair_building(crate_idx, 100.0, 1) > 0.0);
        assert_eq!(world.space_building_snapshot(crate_idx).unwrap().health, 500.0);

        // Kill both and step; dead asteroid must stay permanently dead and unrepairable,
        // while ordinary buildings remain rebuildable.
        let rock_body = world.space_animated_objects().iter()
            .find(|obj| obj.name == "__asteroid_0_0").unwrap().bodies[0].unwrap().0;
        assert!(world.space_kill_building(rock_idx, None));
        assert!(world.space_kill_building(crate_idx, None));
        assert!(world.space_step_tick(SPACE_FIXED_DT));
        assert!(!world.space_building_snapshot(rock_idx).unwrap().alive);
        assert_eq!(world.space_body_enabled(rock_body), Some(false));

        let mut dead_rock_lock = None;
        let mut dead_rock_repaired = true;
        f3::with_services_in(&mut world, |w, s| {
            let mut s = s.unwrap();
            dead_rock_lock = f3_props::lock_on_in(
                w, three::Vector3::new(rock_pos[0], rock_pos[1], rock_pos[2] - 5.0),
                three::Vector3::new(0.0, 0.0, 1.0), &cutter, None, false, 1.0, s.reborrow(),
            );
            dead_rock_repaired = f3_props::repair_in(w, Some(rock_target), &cutter, 1.0, repairer, s.reborrow());
        });
        assert_eq!(dead_rock_lock, None);
        assert!(!dead_rock_repaired);
        assert_eq!(world.space_repair_building(rock_idx, 10000.0, 1), 0.0);
        assert!(!world.space_building_snapshot(rock_idx).unwrap().alive);
        assert_eq!(world.space_building_snapshot(rock_idx).unwrap().health, 0.0);
        assert_eq!(world.space_body_enabled(rock_body), Some(false));
        assert!(!world.space().unwrap().events().iter().any(|e| matches!(
            e, SpaceEvent::BuildingRespawned { building, .. } if *building == rock_idx
        )));

        // Unrelated building can still be rebuilt normally.
        assert!(world.space_repair_building(crate_idx, 1000.0, 1) > 0.0);
        assert!(world.space_building_snapshot(crate_idx).unwrap().alive);
    }

    #[test]
    fn scripted_asteroids_honor_collidable_zero_and_model_sphere_fallback() {
        use bfe_content::{asteroids::Fill, battle::{Battle, Loader}, content::Content};
        use crate::{
            combat::impacts::{BlastPacket, HitPacket},
            gen::OrdnanceOwner,
            space::SPACE_FIXED_DT,
            units::{f3, f3_props},
        };

        let mut files = bay_files();
        let mut props: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/props.json").unwrap()).unwrap();
        props["models"]["ghost_rock"] = crate::test_json(r#"{"parts": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}], "sphere": [0.0, 0.0, 0.0, 12.0]}"#);
        props["models"]["big_rock"] = crate::test_json(r#"{"parts": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}], "sphere": [0.0, 0.0, 0.0, 24.0]}"#);
        files.insert("maps/bay1/props.json", serde_json::to_vec(&props).unwrap());

        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["classes"] = crate::test_json(r#"{
            "deco_nomesh": {"base": "asteroid", "properties": [
                ["GeometryName", "ghost_rock"], ["MaxHealth", "7000"], ["Collidable", "0"]
            ]},
            "deco_mesh": {"base": "asteroid", "properties": [
                ["GeometryName", "STATIC_CRATE"], ["MaxHealth", "7000"], ["Collidable", "0"]
            ]},
            "nomesh_big": {"base": "asteroid", "properties": [
                ["GeometryName", "big_rock"], ["MaxHealth", "7000"]
            ]}
        }"#);
        map["paths"] = crate::test_json(r#"[
            {"name":"p_deco_nomesh","spline":"Linear","nodes":[{"position":[0,30,40]},{"position":[0,30,40]}]},
            {"name":"p_deco_mesh","spline":"Linear","nodes":[{"position":[0,30,60]},{"position":[0,30,60]}]},
            {"name":"p_nomesh_big","spline":"Linear","nodes":[{"position":[40,30,0]},{"position":[40,30,0]}]}
        ]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());

        let options = bay_options();
        let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
        let fills = [
            Fill { source: "p_deco_nomesh".into(), class: "deco_nomesh".into(), count: 1, offset: Some(0.), min: [0.; 3], max: [0.; 3] },
            Fill { source: "p_deco_mesh".into(), class: "deco_mesh".into(), count: 1, offset: Some(0.), min: [0.; 3], max: [0.; 3] },
            Fill { source: "p_nomesh_big".into(), class: "nomesh_big".into(), count: 1, offset: Some(0.), min: [0.; 3], max: [0.; 3] },
        ];
        let battle = Battle::load_swbf2(&Loader::new(&files), "bay1", &query, &fills).unwrap();
        let content = Content::build(battle).unwrap();
        let mut world = World::new();
        sequence::run_into(&mut world, &content, &files, &options, &mut Rows::default()).unwrap();

        let deco_nomesh = world.space_building_by_name("__asteroid_0_0").unwrap();
        let deco_mesh = world.space_building_by_name("__asteroid_1_0").unwrap();
        let nomesh_big = world.space_building_by_name("__asteroid_2_0").unwrap();

        // Collidable=0 honored for both no-mesh and mesh-backed asteroids, disabling mesh collision body.
        assert!(!world.space_building_snapshot(deco_nomesh).unwrap().collidable);
        assert!(!world.space_building_snapshot(deco_mesh).unwrap().collidable);
        let deco_mesh_body = world.space_animated_objects().iter()
            .find(|obj| obj.name == "__asteroid_1_0").unwrap().bodies[0].unwrap().0;
        assert_eq!(world.space_body_enabled(deco_mesh_body), Some(false));

        // Collidable no-mesh asteroid uses model_sphere_in radius (24 m) instead of 4.0 m fallback.
        let big_snap = world.space_building_snapshot(nomesh_big).unwrap();
        assert!(big_snap.collidable);
        let big_att = world.space().unwrap().buildings.iter().find(|b| b.building_index == nomesh_big).unwrap();
        assert_eq!(big_att.bodies[0], None);
        assert_eq!(big_att.radius, 24.0);

        // Direct space shots through both Collidable=0 asteroids and space blasts at their origins deal zero damage.
        world.space_mut().unwrap().fire_infantry_shot(
            [0.0, 30.0, 30.0], [0.0, 0.0, 1.0], 200.0, 500.0, 1.0, 1.0, 0.0, 0.0, None, 1, false,
        );
        world.space_mut().unwrap().plant_timebomb([0.0, 30.0, 40.0], None, 1, false, SPACE_FIXED_DT, 500.0, 5.0, 10.0);
        world.space_mut().unwrap().plant_timebomb([0.0, 30.0, 60.0], None, 1, false, SPACE_FIXED_DT, 500.0, 5.0, 10.0);

        // Direct shot 15 m off-center from nomesh_big (outside 4 m, inside 24 m) strikes it.
        world.space_mut().unwrap().fire_infantry_shot(
            [40.0, 45.0, -30.0], [0.0, 0.0, 1.0], 200.0, 500.0, 1.0, 1.0, 0.0, 0.0, None, 1, false,
        );
        for _ in 0..15 {
            assert!(world.space_step_tick(SPACE_FIXED_DT));
        }

        assert_eq!(world.space_building_snapshot(deco_nomesh).unwrap().health, 7000.0);
        assert_eq!(world.space_building_snapshot(deco_mesh).unwrap().health, 7000.0);
        assert_eq!(world.space_building_snapshot(nomesh_big).unwrap().health, 6500.0);

        // Infantry f3_props::blast_in also ignores Collidable=0 asteroids.
        let packet = BlastPacket {
            hit: HitPacket { damage: 500.0, shield: 1.0, scales: [1.0; 5] },
            inner: 10.0, outer: 20.0,
            push: 0.0, push_inner: 0.0, push_outer: 0.0,
            hurt_owner: true,
            push_dead_only: true,
        };
        f3::with_services_in(&mut world, |w, s| {
            f3_props::blast_in(w, packet, three::Vector3::new(0.0, 30.0, 40.0), OrdnanceOwner::Null, s.unwrap());
        });
        assert_eq!(world.space_building_snapshot(deco_nomesh).unwrap().health, 7000.0);

        // Neither live nor dead asteroids ever enter space lock_candidates.
        let asteroid_indices = [deco_nomesh, deco_mesh, nomesh_big];
        assert!(!world.space().unwrap().lock_candidates.iter().any(|c| asteroid_indices.contains(&c.index)));
        assert!(world.space_kill_building(nomesh_big, None));
        assert!(world.space_step_tick(SPACE_FIXED_DT));
        assert!(!world.space().unwrap().lock_candidates.iter().any(|c| asteroid_indices.contains(&c.index)));
    }

    #[test]
    fn space_transport_admission_and_landing_follow_the_fighter_slot() {
        use crate::{battle::{f4_tail::space_posts, spawning::may_spawn_at}, gen::SpawnPost,
            space::{bounds::OrientedRegion, flight::SpaceFlightState, SPACE_FIXED_DT}};
        use serde_json::json;
        let mut files = bay_files();
        let mut units: serde_json::Value = serde_json::from_slice(&files.read("sides/rep/units.json").unwrap()).unwrap();
        units["units"]["rep_fighter"] = crate::test_json(r#"{"class":"rep_fighter","base":"flyer"}"#);
        units["units"]["rep_transport"] = crate::test_json(r#"{"class":"rep_transport","base":"commandflyer",
            "vehicleSections":[{"kind":"chassis","properties":[["SpawnPointCount","2"],
                ["SpawnPointLocation","5 -1 2 90"], ["SpawnPointLocation","-5 -1 2 -90"]]}]}"#);
        files.insert("sides/rep/units.json", serde_json::to_vec(&units).unwrap());
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["missions"]["bay1c_ass"]["sides"]["rep"] = crate::test_json(r#"["bay_demo", "rep_fighter", "rep_transport"]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        let mut props: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/props.json").unwrap()).unwrap();
        for (x, class) in [(-40, "unknown"), (-20, "rep_fighter"), (20, "rep_transport")] {
            props["instances"].as_array_mut().unwrap().push(json!({
                "name":class,"class":"pad","base":"vehiclespawn","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,x,0,0,1],
                "properties":[["Team","0"],["ControlZone","cp1"],["ClassRepATK","rep_fighter"],
                    [bfe_content::odf::fnv("ClassAllATK"),class],["SpawnCount","2"]]
            }));
        }
        files.insert("maps/bay1/props.json", serde_json::to_vec(&props).unwrap());
        let options = Options { enhanced: true, ..bay_options() };
        let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
        let mut battle = bfe_content::battle::Battle::load_for_family(&bfe_content::battle::Loader::new(&files),
            options.family, &options.map, &query).unwrap();
        // Joined play uses script factions even when direct loading inferred
        // another era from the package name. No ground pack is required.
        bfe_content::vehicle_swbf2::attach(&mut battle, &bfe_content::vehicle_swbf2::TeamSetup {
            factions: [Some("all".into()), Some("imp".into())],
        }).unwrap();
        let content = bfe_content::content::Content::build(battle).unwrap();
        let client = bfe_content::registry::entity_registry(&content).unwrap();
        let mut w = World::new();
        let admitted = sequence::run_into(&mut w, &content, &files, &options, &mut Rows::default()).unwrap();
        for (i, name) in client.posts.iter().enumerate() {
            assert_eq!(admitted.registry["posts"][i], json!([i + 1, name]));
        }
        let slots = space_posts(&w.battle);
        assert_eq!(slots.iter().map(|&(slot, _)| slot).collect::<Vec<_>>(), [2, 3]);
        let (first, spare) = (slots[0].1, slots[1].1);
        assert_eq!(w.sim.store.command_posts.posts.len(), 1);
        let id = (client.posts.iter().position(|name| name == "space-transport-2").unwrap() + 1) as f64;
        let listed = |w: &mut World, tick, team| crate::wire::store_source::eligible_post_ids(
            w, admitted.handles.store_source, tick, team).contains(&id);
        assert_eq!(w.sim.store.post.get(first).unwrap().name, w.sim.strings.intern_str("space-transport-2"));
        let open = |w: &World, team| may_spawn_at(&w.sim.store, SpawnPost::Post(first), team);
        let space = w.space_mut().unwrap();
        space.bounds.landing_zones.push(OrientedRegion::from_matrix("enemy".into(), 2,
            three::Matrix4::default().elements, [12., 10., 12.], 0.));
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!open(&w, 1.0), "outside the landing zone");
        assert!(!listed(&mut w, 1., 1.));
        // An empty ship parked in the enemy hangar, facing along +X.
        let craft = &mut w.space_mut().unwrap().fighters[2];
        craft.position = [1., 1., 3.];
        let half = std::f64::consts::FRAC_1_SQRT_2;
        craft.quaternion = [0., half, 0., half];
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(open(&w, 1.0));
        assert!(!open(&w, 2.0));
        assert!(listed(&mut w, 2., 1.));
        assert!(!listed(&mut w, 2., 2.));
        assert!(!w.sim.store.post.get(spare).unwrap().active);
        let post = w.sim.store.post.get(first).unwrap();
        assert_eq!(post.position, [1., 1., 3.]);
        let points = &post.ai.as_ref().unwrap().class_spawn_world;
        assert_eq!(points.len(), 2);
        for (actual, expected) in points.iter().zip([[3., 0., -2., std::f64::consts::PI], [3., 0., 8., 0.]]) {
            assert!(actual.iter().zip(expected).all(|(&a, b)| (a - b).abs() < 1e-6), "{actual:?}");
        }
        w.space_mut().unwrap().fighters[2].state = SpaceFlightState::TakingOff;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!open(&w, 1.0));
        assert!(!listed(&mut w, 3., 1.));
        let craft = &mut w.space_mut().unwrap().fighters[2];
        craft.state = SpaceFlightState::Landed;
        craft.position = [5., 1., 0.];
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(open(&w, 1.0));
        assert_eq!(w.sim.store.post.get(first).unwrap().position, [5., 1., 0.]);
        assert!(w.space_mut().unwrap().fighters[2].apply_damage(1e9));
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(!open(&w, 1.0));
        assert!(!listed(&mut w, 5., 1.));
        assert!(w.sim.store.post.get(first).unwrap().ai.as_ref().unwrap().class_spawn_world.is_empty());
        // A replacement at the home pad must not keep the previous landing.
        let space = w.space_mut().unwrap();
        let generation = space.fighters[2].generation;
        space.pads[space.fighters[2].pad_index].respawn_timer = 0.;
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let craft = &mut w.space_mut().unwrap().fighters[2];
        assert!(craft.alive && craft.generation != generation);
        assert!(!open(&w, 1.));
        w.space_mut().unwrap().fighters[2].position = [6., 1., 1.];
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        assert!(listed(&mut w, 7., 1.));
        assert_eq!(w.sim.store.post.get(first).unwrap().position, [6., 1., 1.]);
    }

    /// Every battle but a Classic one takes a parked craft's drawn hull for its shots.
    #[test]
    fn admission_gives_parked_craft_their_drawn_hull_but_not_in_classic() {
        let mut files = bay_files();
        let mut units: serde_json::Value = serde_json::from_slice(&files.read("sides/rep/units.json").unwrap()).unwrap();
        units["units"]["rep_fighter"] = crate::test_json(r#"{"class":"rep_fighter","base":"flyer","model":"Open_Craft"}"#);
        files.insert("sides/rep/units.json", serde_json::to_vec(&units).unwrap());
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["missions"]["bay1c_ass"]["sides"]["rep"] = crate::test_json(r#"["bay_demo", "rep_fighter"]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        files.insert("sides/rep/craftrigs.json", serde_json::to_vec(&crate::test_json(r#"{"models":{"open_craft":{
            "bones":[{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,2,0,1]}],
            "parts":[
                {"bone":"root","texture":"","vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3},
                {"bone":"root","texture":"glow","additive":true,"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}]
        }}}"#)).unwrap());
        let mut vertices = [0f32; 24];
        (vertices[8], vertices[18]) = (3., 4.);
        files.insert("sides/rep/craftrigs.bin", vertices.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        files.insert("sides/rep/craftrigs_index.bin", [0u32, 1, 2].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let mut rigs = Vec::new();
        for (ai, drawn) in [("classic", false), ("off", true), ("enhanced", true)] {
            let options = Options { enhanced: ai == "enhanced", bots: Bots::read(ai, "medium", "full"), ..bay_options() };
            assert_eq!(options.drawn_hulls(), drawn);
            let query = format!("{}&mission=bay1c_ass&spawnscreen=1", options.query());
            assert_eq!(query_draws_hulls(&bfe_content::mission::Query::parse(&query)), drawn, "{query}");
            let battle = bfe_content::battle::Battle::load_for_family(&bfe_content::battle::Loader::new(&files),
                options.family, &options.map, &query).unwrap();
            // The glow is light, not hull.
            let hull = &battle.swbf2.as_ref().unwrap().parked_hulls[0];
            assert_eq!((hull.craft.as_str(), &hull.positions[..]), ("rep/rep_fighter", &[0., 2., 0., 3., 2., 0., 0., 2., 4.][..]));
            // The names and the reticle, which read the query, take the hull the rounds take.
            let shown = crate::space::SpaceClientData::from_battle(&battle, &mut Default::default(), 0).unwrap();
            let content = bfe_content::content::Content::build(battle).unwrap();
            let mut w = World::new();
            sequence::run_into(&mut w, &content, &files, &options, &mut Rows::default()).unwrap();
            for profiles in [&shown.profiles, &w.space().unwrap().profiles] {
                let profile = profiles.iter().find(|p| p.class_name == "rep_fighter").unwrap();
                assert_eq!(profile.parked_hull.map(|h| (h.bounds_min, h.bounds_max)),
                    drawn.then_some(([0., 2., 0.], [3., 2., 4.])), "{query}");
            }
            assert_eq!(w.space().unwrap().drawn_hulls, drawn);
            rigs.push(w.craft_rigs_digest().unwrap());
        }
        // A recording tells a battle with other hulls apart.
        assert!(rigs[0] != rigs[1] && rigs[1] == rigs[2]);
        assert!(!query_draws_hulls(&bfe_content::mission::Query::parse("?map=bay1")), "a query without bots is Classic");
    }

    #[test]
    fn swbf2_family_admission_wires_explosions_moving_props_and_network_entry() {
        use crate::abi::context::Context;
        use bfe_content::GameFamily;
        let files = bay_files();
        let opts = bay_options();

        // 1. Local admission: single moving body for animated ship, single fixed body for crate,
        //    and both rocket + detpack explosions admitted into world.ordnance + content_tables_files_for_family.
        // A 2005 battle admits its soldier classes with the movement numbers
        // their prepared properties give.
        let ctx = Context::new();
        let admitted = ctx
            .world_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass"), false)
            .unwrap();
        let bounds = ctx.collision_body_bounds().unwrap();
        assert_eq!(bounds.len(), 2, "exactly 2 bodies (no duplicate static/moving frigate body)");
        assert!(bounds[0].1, "world-animated ship must be admitted as a moving body");
        assert!((bounds[0].2[0] - 49.0).abs() < 1e-6 && (bounds[0].2[3] - 51.0).abs() < 1e-6);
        assert!(!bounds[1].1, "static crate must remain a fixed body");
        assert!((bounds[1].2[0] - (-11.0)).abs() < 1e-6 && (bounds[1].2[3] - (-9.0)).abs() < 1e-6);

        let exps = ctx.world_explosion_defs().unwrap();
        assert!(exps.iter().any(|&(d, _, r)| (d - 300.0).abs() < 1e-6 && (r - 5.5).abs() < 1e-6));
        assert!(exps.iter().any(|&(d, _, r)| (d - 450.0).abs() < 1e-6 && (r - 7.0).abs() < 1e-6));
        // A guided rocket's ordinary and critical explosions are both admitted.
        assert!(exps.iter().any(|&(d, _, r)| (d - 90.0).abs() < 1e-6 && (r - 3.5).abs() < 1e-6));
        assert!(exps.iter().any(|&(d, _, r)| (d - 410.0).abs() < 1e-6 && (r - 9.5).abs() < 1e-6));

        let (exp_ids, _) = crate::host::content_tables_files_for_family(
            &ctx,
            &files,
            GameFamily::Swbf2,
            &opts,
            Some("bay1c_ass"),
            admitted.handles.store_source,
        )
        .unwrap();
        assert!(exp_ids.iter().filter(|&&id| id > 0).count() >= 2);
        // Every admitted explosion has a host entry, so no blast can be refused
        // by the wire's combat capture, and the critical one is named by its droid.
        assert_eq!(crate::host::unmapped_explosions(&ctx, admitted.handles.store_source, &exp_ids).unwrap(), Vec::<usize>::new());
        assert!(ctx.explosion_owners().unwrap().iter().any(|owned| {
            matches!(owned.owner, crate::abi::context_step::ExplosionOwner::ReconCritical(_))
        }));

        // 2. Network admission via world_network_admit_for_family also succeeds cleanly.
        let net_ctx = Context::new();
        let net_adm = net_ctx
            .world_network_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass"))
            .unwrap();
        assert!(net_adm.handles.host != 0);
        // A server's battle has its map's bounds and its space battlefield as
        // a local one has them, when it starts, when a player joins it and
        // when it starts again in a fresh world.
        let attached = |w: &mut World| (w.units.map_world_bounds, w.space.as_ref().map(|s| (s.bounds.min, s.bounds.max, s.doors.len(), s.buildings.len(), s.world_anims.objects.len())));
        let local = ctx.owned(attached).unwrap();
        assert!(local.0.is_some() && local.1.is_some_and(|space| space.4 > 0), "{local:?}");
        assert_eq!(net_ctx.owned(attached).unwrap(), local);
        let mailbox = net_ctx
            .owned(|w| {
                let codes = session::input_codes_for(GameFamily::Swbf2).iter().map(|code| w.sim.strings.intern_str(code)).collect();
                let setup = crate::gen::InputMailboxSetup { epoch: 1., capacity: 256., codes };
                w.sim.calls.result(crate::gen::InputMailboxSetup::WORDS, |row, heap| setup.put(row, heap));
                crate::input::module::input_mailbox_create_in(w)
            })
            .unwrap();
        net_ctx.world_network_join(&files, 1, "late", "Late", false, false, false, mailbox, 1000.).unwrap();
        assert_eq!(net_ctx.owned(attached).unwrap(), local);
        let again = Context::new();
        again.world_network_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass")).unwrap();
        assert_eq!(again.owned(attached).unwrap(), local);
        // Its bodies stay within the identities a 2005 publication keeps,
        // less those its hulls take when they are born. The AI's own
        // reservation, all that bounds a 2004 battle, is past them.
        net_ctx
            .owned(|w| {
                let unborn = crate::units::f3_hulls::unborn_in(&w.units);
                let most = network::body_ids(w).unwrap();
                assert_eq!(most as usize + unborn, crate::wire::bounds::Capacity::FULL.known);
                assert_eq!(rows::battle::stock::id_limit(w, GameFamily::Swbf2), most);
                assert!(rows::battle::stock::id_limit(w, GameFamily::Swbf1) > most);
            })
            .unwrap();
        // 3. 2005 destructible buildings are admitted as ObjectiveTargets with
        //    live AI target entries whose team follows SetProperty("Team", ...).
        ctx.owned(|w| {
            let id = crate::units::f3_props::building_target_id_in(&w.units, 0)
                .expect("destructablebuilding must receive a registry target id");
            let member = w.sim.store.units.by_id(id).expect("registry member for destructablebuilding");
            assert!(matches!(member, crate::gen::Member::ObjectiveTarget(_)));
            let battle = w.ai.battle().expect("AI battle prepared");
            let obj = battle
                .state
                .queries
                .object(&battle.state.entities, member)
                .expect("AI target query must resolve destructablebuilding");
            let entity = battle.state.entities.get(obj).expect("ObjectiveEntry entity");
            assert!(matches!(entity, crate::ai::owned::entities::Entity::ObjectiveEntry(_)));
            // Initial team is 0; SetProperty("Team", 2) must propagate to AI scene.
            crate::units::f3_props::rule_property(
                w,
                0,
                crate::battle::rules::objects::ObjectProperty::Team(2.0),
            )
            .unwrap();
            let battle = w.ai.battle().unwrap();
            let live = crate::battle::f4::live_if(&w.battle).unwrap();
            let target = match entity {
                crate::ai::owned::entities::Entity::ObjectiveEntry(r) => crate::gen::RepairTarget::Building(r),
                _ => unreachable!(),
            };
            let view = battle
                .state
                .buildings
                .combat(&live.buildings, Some(&live.traps), target, true)
                .expect("combat view for ObjectiveEntry");
            assert_eq!(view.team, 2.0, "SetProperty Team must reach AI building target");
        })
        .unwrap();
    }

    // A 2005 ground map's supply droid sets off the explosion its class
    // names when it is destroyed, as the game's own does: the blast is
    // admitted with the droid as its owner and has a combat id for the wire,
    // so it deals its damage and is seen and heard.
    #[test]
    fn a_2005_ground_buildings_explosion_name_is_admitted_as_its_blast() {
        use crate::abi::context::Context;
        use bfe_content::GameFamily;
        let f32b = |xs: &[f32]| -> Vec<u8> { xs.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let u32b = |xs: &[u32]| -> Vec<u8> { xs.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let mut files = bay_files();
        files.insert("maps/bay1/terrain_collision.bin", f32b(&[-40.0, 0.0, -40.0, 40.0, 0.0, -40.0, -40.0, 0.0, 40.0, 40.0, 0.0, 40.0]));
        files.insert("maps/bay1/terrain_collision_index.bin", u32b(&[0, 1, 2, 1, 3, 2]));
        files.insert(
            "maps/bay1/props.json",
            br#"{
                "family": "swbf2",
                "models": {"health_droid": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}]},
                "collision": {"health_droid": {"firstTriangle": 0, "triangleCount": 1}},
                "instances": [
                    {"name":"droid1","class":"droid_cls","base":"powerupstation","model":"health_droid","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-10,0,0,1],"properties":[["Team","0"]]}
                ]
            }"#
            .to_vec(),
        );
        files.insert(
            "maps/bay1/map.json",
            br#"{
                "family": "swbf2",
                "bounds": {"min": [-100, -50, -100], "max": [100, 50, 100]},
                "wireBounds": {"min": [-120, -60, -120], "max": [120, 60, 120]},
                "meshes": [], "lights": [], "regions": [], "deathRegions": [], "paths": [],
                "spawns": {"sp_blue": [[0, 1, 0, 0]]},
                "commandPosts": [{"name":"cp1","team":1,"spawnPath":"sp_blue","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}],
                "classes": {"droid_cls": {"base": "powerupstation", "properties": [["MaxHealth","200"],["SoldierHealth","25.0"],["ExplosionName","droid_exp"]]}},
                "missions": {"bay1c_ass": {"layers": [], "sides": {"rep": ["bay_demo"]}}},
                "layers": {}
            }"#
            .to_vec(),
        );
        // The blast's class inherits from a parent, as the game's classes do.
        files.insert(
            "maps/bay1/classes.json",
            br#"{
                "expc": {
                    "droid_exp_root": {"name": "droid_exp_root", "base": "explosion", "properties": [["Damage","20.0"],["DamageRadius","2.0"],["ArmorScale","5.0"]]},
                    "droid_exp": {"name": "droid_exp", "base": "droid_exp_root", "properties": [["HealthScale","1.0"],["SoundProperty","small_exp defer"]]}
                }
            }"#
            .to_vec(),
        );
        let opts = bay_options();
        let ctx = Context::new();
        let admitted = ctx.world_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass"), false).unwrap();
        let exps = ctx.world_explosion_defs().unwrap();
        let owned = ctx.explosion_owners().unwrap();
        let blast = owned
            .iter()
            .find(|o| matches!(o.owner, crate::abi::context_step::ExplosionOwner::Building(0)))
            .expect("the droid owns its ExplosionName blast");
        let (damage, _, radius) = exps[blast.explosion as usize];
        assert_eq!((damage, radius), (20.0, 2.0), "the blast is the class's, its parent's numbers inherited");
        let (exp_ids, _) =
            crate::host::content_tables_files_for_family(&ctx, &files, GameFamily::Swbf2, &opts, Some("bay1c_ass"), admitted.handles.store_source)
                .unwrap();
        assert!(exp_ids.get(blast.explosion as usize).is_some_and(|&id| id > 0), "the blast has a combat id for the wire");
        assert_eq!(crate::host::unmapped_explosions(&ctx, admitted.handles.store_source, &exp_ids).unwrap(), Vec::<usize>::new());

        // This station has no wreck model. Its explosion reaches its own
        // still-visible model, which must not set it off again.
        ctx.owned(|w| {
            use crate::gen::{Attacker, F3BlastNotice, F3BlastStage, EVENT_F3_BLAST};
            use crate::units::{f3, f3_props};
            for swbf2 in [true, true, false, false] {
                if !swbf2 {
                    // The 2004 game's own damage path, which a mod's turret without a wreck reaches.
                    w.units.map_world_bounds = None;
                    w.battle.rule_events = None;
                }
                let (alive, _, health, maximum, ..) = f3_props::building_core_in(w, 0).unwrap();
                assert!(alive && health > 0.);
                // A 2004 building without a wreck still stands after its blast, and a later hit
                // sets it off again, as it always has.
                for blasts in [1, usize::from(!swbf2)] {
                    let first = w.sim.events.words().len();
                    f3::with_services_in(w, |w, services| {
                        f3_props::command_hit_in(w, 0, maximum, Some(Attacker::Null), None, services.unwrap());
                    });
                    assert!(!f3_props::building_core_in(w, 0).unwrap().0);
                    let mut records = &w.sim.events.words()[first..];
                    let mut finished = 0;
                    while !records.is_empty() {
                        let (event, rest) = records.split_at(2 + records[1] as usize);
                        if event[0] as u32 == EVENT_F3_BLAST {
                            let (row, heap) = event[2..].split_at(F3BlastNotice::WORDS);
                            let notice = F3BlastNotice::take(row, heap);
                            if notice.stage == F3BlastStage::Finished && notice.explosion == blast.explosion {
                                finished += 1;
                            }
                        }
                        records = rest;
                    }
                    assert_eq!(finished, blasts);
                }
                f3::with_services_in(w, |w, services| {
                    f3_props::command_hit_in(w, 0, maximum, None, None, services.unwrap());
                });
            }
        }).unwrap();
    }

    // On a 2005 map without terrain (Space or interior ground maps like Coruscant
    // and Mygeeto), an armedbuilding starting unbuilt must not fire a fake Tick-1
    // BuildingDestroyed event, and a turret naming its blast with the hashed
    // ExplosionDestruct key (8a323f32) must receive its death_explosion.
    fn bay_turret_files() -> bfe_content::files::MemFiles {
        let mut files = bay_files();
        files.insert(
            "maps/bay1/props.json",
            br#"{
                "family": "swbf2",
                "models": {
                    "turret_built": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}],
                    "turret_pad": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"texture":""}]
                },
                "collision": {
                    "turret_built": {"firstTriangle": 0, "triangleCount": 1},
                    "turret_pad": {"firstTriangle": 0, "triangleCount": 1}
                },
                "instances": [
                    {"name":"pad_turret","class":"unbuilt_gun","base":"armedbuilding","model":"turret_built","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-10,0,0,1],"properties":[["Team","0"]]},
                    {"name":"heavy_turret","class":"heavy_gun","base":"armedbuilding","model":"turret_built","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,10,0,0,1],"properties":[["Team","0"]]}
                ]
            }"#
            .to_vec(),
        );
        files.insert(
            "maps/bay1/map.json",
            br#"{
                "family": "swbf2",
                "bounds": {"min": [-100, -50, -100], "max": [100, 50, 100]},
                "wireBounds": {"min": [-120, -60, -120], "max": [120, 60, 120]},
                "meshes": [], "lights": [], "regions": [], "deathRegions": [], "paths": [],
                "spawns": {"sp_blue": [[0, 1, 0, 0]]},
                "commandPosts": [{"name":"cp1","team":1,"spawnPath":"sp_blue","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}],
                "classes": {
                    "unbuilt_gun": {"base": "armedbuilding", "properties": [["MaxHealth","800"],["UnbuiltGeometryName","turret_pad"],["ExplosionName","pad_exp"]]},
                    "heavy_gun": {"base": "armedbuilding", "properties": [["MaxHealth","4000"],["8a323f32","heavy_exp"]]}
                },
                "missions": {"bay1c_ass": {"layers": [], "sides": {"rep": ["bay_demo"]}}},
                "layers": {}
            }"#
            .to_vec(),
        );
        files.insert(
            "maps/bay1/classes.json",
            br#"{
                "entc": {
                    "unbuilt_gun": {"base": "armedbuilding", "properties": [["MaxHealth","800"],["UnbuiltGeometryName","turret_pad"],["ExplosionName","pad_exp"]]},
                    "heavy_gun": {"base": "armedbuilding", "properties": [["MaxHealth","4000"],["8a323f32","heavy_exp"]]}
                },
                "expc": {
                    "pad_exp": {"name": "pad_exp", "base": "explosion", "properties": [["Damage","30.0"],["DamageRadius","3.0"]]},
                    "heavy_exp": {"name": "heavy_exp", "base": "explosion", "properties": [["Damage","10.0"],["DamageRadius","30.0"]]}
                }
            }"#
            .to_vec(),
        );
        files
    }

    #[test]
    fn turret_charge_blends_damage_at_release_for_each_delayed_bolt() {
        use crate::abi::context::Context;
        use crate::gen::{F2SeatCommand, F2SeatOp, SeatReason};
        use crate::units::f3;
        use crate::vehicles::module::f2::live_seats;

        let mut files = bay_turret_files();
        let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
        map["missions"]["bay1c_ass"]["sides"]["rep"] = crate::test_json(r#"["bay_demo", "heavy_gun"]"#);
        files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
        let mut units: serde_json::Value = serde_json::from_slice(&files.read("sides/rep/units.json").unwrap()).unwrap();
        units["units"]["heavy_gun"] = crate::test_json(r#"{"class":"heavy_gun","base":"armedbuilding","weapons":[{
            "class":"test_cannon","base":"cannon","MaxPressedTime":"2","InitialSalvoDelay":"0.1","ShotDelay":"0.25",
            "ordnance":{"class":"test_bolt","base":"bolt","Velocity":"120","LifeSpan":"3","Damage":"300",
                "properties":[["Damage","100"],["NextCharge","0.5"],["Damage","125"],
                    ["NextCharge","0.75"],["Damage","150"],["NextCharge","2"],["Damage","300"]]}
        }]}"#);
        files.insert("sides/rep/units.json", serde_json::to_vec(&units).unwrap());
        let ctx = Context::new();
        let admitted = ctx.world_admit_for_family(&files, bfe_content::GameFamily::Swbf2, &bay_options(), Some("bay1c_ass"), false).unwrap();
        let bolts = ctx.owned(|w| {
            let gunner = w.sim.store.unit.iter().find(|(_, u)| u.human).unwrap().0;
            let u = w.sim.store.unit.get_mut(gunner).unwrap();
            u.network_human = Some(true);
            (u.alive, u.dead, u.removed, u.combat.dead) = (true, false, false, false);
            u.combat.health = u.combat.max_health;
            let unit_life = u.generation;
            let index = w.fleet.turret_classes.iter().position(|c| c == "heavy_gun").unwrap();
            assert!(w.fleet.seats_owner().crews.turrets[index].weapon);
            let hull_life = live_seats::turret_generation_in(w, index);
            assert!(live_seats::command_in(w, F2SeatCommand {
                op: F2SeatOp::Man, unit: Some(gunner), unit_life, index: index as f64, hull_life,
                hull: None, lease: None, placement: true, reason: SeatReason::Exit, safe: false,
                force: false, promote: None, post: None, direction: 0.0,
            }).accepted);

            // At 60 Hz the six ticks of initial delay start on the release edge.
            // Keep earlier bolts in flight to check that their damage stays fixed.
            for (i, held) in [1, 30, 45, 60, 75, 90, 119, 120, 150].into_iter().enumerate() {
                for tick in 1..=held + 30 {
                    w.sim.store.unit.get_mut(gunner).unwrap().intent.buttons[0] = if tick <= held { 1.0 } else { 0.0 };
                    f3::with_services_in(w, |w, services| live_seats::turret_tick_in(w, 1.0 / 60.0, services));
                    assert_eq!(w.sim.store.ordnance.bolts.len(), i + usize::from(tick >= held + 7), "held {held}, tick {tick}");
                }
            }
            let bolts: Vec<_> = w.sim.store.ordnance.bolts.iter().map(|&r| w.sim.store.bolt.get(r).unwrap().def).collect();
            let damage: Vec<_> = w.sim.store.ordnance.bolts.iter().map(|&r| {
                let bolt = w.sim.store.bolt.get(r).unwrap();
                bolt.charge_damage.unwrap_or_else(|| f3::hit_policy_in(&w.units, bolt.def).damage)
            }).collect();
            let expected = [100. + 50. / 120., 112.5, 118.75, 125., 137.5, 150., 179., 180., 180.];
            for (actual, expected) in damage.iter().zip(expected) {
                assert!((actual - expected).abs() < 1e-9, "expected {expected}, got {damage:?}");
            }
            bolts
        }).unwrap();
        let wire = |id: crate::store::DefId| ctx.wire_ordnance_id(admitted.handles.store_source, id.0).unwrap();
        let full = wire(*bolts.last().unwrap());
        assert!(full > 0.0);
        assert!(bolts.into_iter().all(|id| wire(id) == full));
    }

    #[test]
    fn turret_charge_steps_fire_their_own_round_and_unusable_steps_leave_the_plain_bolt() {
        use crate::abi::context::Context;
        use crate::gen::{F2SeatCommand, F2SeatOp, SeatReason};
        use crate::units::f3;
        use crate::vehicles::module::f2::live_seats;
        use serde_json::json;

        let step = |at: f64, damage: Option<&str>, radius: &str| {
            let mut step = json!({"at":at,"class":"test_bolt","base":"bolt","Velocity":"120","LifeSpan":"3",
                "ExplosionImpact":{"class":"blast","base":"explosion","Damage":"10","DamageRadius":radius}});
            if let Some(damage) = damage { step["Damage"] = json!(damage); }
            step
        };
        let good = vec![step(0., Some("100"), "1"), step(0.5, Some("200"), "2"), step(0.75, Some("300"), "3")];
        let disordered = vec![step(0., Some("100"), "1"), step(0.75, Some("200"), "2"), step(0.5, Some("300"), "3")];
        let no_damage = vec![step(0., None, "1"), step(0.5, Some("300"), "3")];
        for (steps, distinct) in [(good, 3), (disordered, 1), (no_damage, 1)] {
            let mut files = bay_turret_files();
            let mut map: serde_json::Value = serde_json::from_slice(&files.read("maps/bay1/map.json").unwrap()).unwrap();
            map["missions"]["bay1c_ass"]["sides"]["rep"] = crate::test_json(r#"["bay_demo", "heavy_gun"]"#);
            files.insert("maps/bay1/map.json", serde_json::to_vec(&map).unwrap());
            let mut units: serde_json::Value = serde_json::from_slice(&files.read("sides/rep/units.json").unwrap()).unwrap();
            let mut bolt = steps.last().unwrap().clone();
            bolt.as_object_mut().unwrap().remove("at");
            bolt["chargeLevels"] = json!(steps);
            units["units"]["heavy_gun"] = json!({"class":"heavy_gun","base":"armedbuilding","weapons":[{
                "class":"test_cannon","base":"cannon","MaxPressedTime":"2","ShotDelay":"0.25","ordnance":bolt}]});
            files.insert("sides/rep/units.json", serde_json::to_vec(&units).unwrap());
            let ctx = Context::new();
            ctx.world_admit_for_family(&files, bfe_content::GameFamily::Swbf2, &bay_options(), Some("bay1c_ass"), false).unwrap();
            let shots = ctx.owned(|w| {
                let gunner = w.sim.store.unit.iter().find(|(_, u)| u.human).unwrap().0;
                let u = w.sim.store.unit.get_mut(gunner).unwrap();
                u.network_human = Some(true);
                (u.alive, u.dead, u.removed, u.combat.dead) = (true, false, false, false);
                u.combat.health = u.combat.max_health;
                let unit_life = u.generation;
                let index = w.fleet.turret_classes.iter().position(|c| c == "heavy_gun").unwrap();
                let hull_life = live_seats::turret_generation_in(w, index);
                assert!(live_seats::command_in(w, F2SeatCommand {
                    op: F2SeatOp::Man, unit: Some(gunner), unit_life, index: index as f64, hull_life,
                    hull: None, lease: None, placement: true, reason: SeatReason::Exit, safe: false,
                    force: false, promote: None, post: None, direction: 0.0,
                }).accepted);
                // Holds of 30, 75 and 120 ticks end inside the first, second and last steps.
                for held in [30, 75, 120] {
                    for tick in 1..=held + 30 {
                        w.sim.store.unit.get_mut(gunner).unwrap().intent.buttons[0] = f64::from(u8::from(tick <= held));
                        f3::with_services_in(w, |w, services| live_seats::turret_tick_in(w, 1.0 / 60.0, services));
                    }
                }
                w.sim.store.ordnance.bolts.iter().map(|&r| {
                    let bolt = w.sim.store.bolt.get(r).unwrap();
                    (bolt.def, bolt.charge_damage)
                }).collect::<Vec<_>>()
            }).unwrap();
            assert_eq!(shots.len(), 3, "{shots:?}");
            let mut rounds: Vec<u32> = shots.iter().map(|(def, _)| def.0).collect();
            rounds.sort_unstable();
            rounds.dedup();
            assert_eq!(rounds.len(), distinct, "{shots:?}");
            assert!(shots.iter().all(|(_, damage)| damage.is_some() == (distinct == 3)), "{shots:?}");
        }
    }

    #[test]
    fn a_post_without_spawn_points_or_its_region_leaves_the_battle_playable() {
        use crate::abi::context::Context;
        use bfe_content::{files::Files, GameFamily};
        let mut files = bay_turret_files();
        let map = String::from_utf8(files.read("maps/bay1/map.json").unwrap().to_vec()).unwrap();
        let bare = r#""commandPosts": [{"name":"cp0","team":1,"spawnPath":"sp_bare","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,20,1,0,1]},"#;
        let bare = map.replace(r#""spawns": {"#, r#""spawns": {"sp_bare": [], "#).replace(r#""commandPosts": ["#, bare);
        // The same for a post naming a path and a region the mission does not have.
        let absent = bare.replace(r#""sp_bare": [], "#, "").replace(r#""spawnPath":"sp_bare""#, r#""spawnPath":"sp_bare","captureRegion":"cp0_capture""#);
        // Losing only the capture region must leave the owner's spawn available.
        let fixed = absent.replace(r#""spawnPath":"sp_bare""#, r#""spawnPath":"sp_blue""#);
        for (map, can_spawn) in [(bare, false), (absent, false), (fixed, true)] {
            files.insert("maps/bay1/map.json", map.into_bytes());
            let ctx = Context::new();
            ctx.world_admit_for_family(&files, GameFamily::Swbf2, &bay_options(), Some("bay1c_ass"), false).unwrap();
            ctx.owned(|w| {
                let posts = &w.sim.store.command_posts.posts;
                assert_eq!(posts.len(), 2);
                let post = w.sim.store.post.get(posts[0]).unwrap();
                assert!(post.active && post.team == 1. && post.capture.is_none());
                let key = crate::gen::SpawnPost::Post(posts[0]);
                assert_eq!(crate::battle::spawning::may_spawn_at(&w.sim.store, key, 1.), can_spawn);
                assert!(!crate::battle::spawning::may_spawn_at(&w.sim.store, key, 2.));
            }).unwrap();
        }
    }

    #[test]
    fn no_terrain_turret_reads_explosion_destruct_hash() {
        use crate::abi::context::Context;
        use bfe_content::GameFamily;
        let files = bay_turret_files();
        let opts = bay_options();
        let ctx = Context::new();
        ctx.world_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass"), false).unwrap();
        ctx.owned(|w| {
            let space = w.space().expect("no-terrain 2005 map attaches SpaceBattlefield");
            let heavy = space.buildings.iter().find(|b| b.name == "heavy_turret").expect("heavy_turret");
            assert!(heavy.death_explosion.is_some(), "8a323f32 ExplosionDestruct must resolve death_explosion");
        })
        .unwrap();
    }

    #[test]
    fn unbuilt_no_terrain_turret_emits_no_tick_one_death() {
        use crate::abi::context::Context;
        use crate::space::{SpaceEvent, SPACE_FIXED_DT};
        use bfe_content::GameFamily;
        let files = bay_turret_files();
        let opts = bay_options();
        let ctx = Context::new();
        ctx.world_admit_for_family(&files, GameFamily::Swbf2, &opts, Some("bay1c_ass"), false).unwrap();
        ctx.owned(|w| {
            assert!(w.enable_space_wire_observations());
            assert!(w.space_step_tick(SPACE_FIXED_DT));
            let space = w.space().unwrap();
            assert!(
                !space.events().iter().any(|e| matches!(e, SpaceEvent::BuildingDestroyed { .. })),
                "initially unbuilt turret must not emit Tick-1 BuildingDestroyed: {:?}",
                space.events()
            );
            assert!(
                space.ordnance.observations.as_ref().unwrap().wire_deaths().is_empty(),
                "initially unbuilt turret must not record a Tick-1 wire death"
            );
        })
        .unwrap();
    }
}
