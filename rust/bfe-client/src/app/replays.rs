//! Opening a player recording uses the same world, publication receiver and spectator cameras as a live battle.
use super::{battle::InstantAdmission, settings::AppSettingsStore};
use crate::{
    local::{tape::Track, thread::WorldThread},
    scene::{Prepared, Scene, TextureOptions},
};
use bfe_content::{files::DirFiles, mods::HeldRoot, GameFamily};
use bfe_shell::launch::BattleRequest;
use bfe_sim::world::admit::{
    mission::{MissionPreferences, MissionSelection},
    Options,
};
use bfe_storage::replay::{Header, Recorder, Records, Source, Tape};
use bfe_transport::layout::network_contract;
use std::path::{Path, PathBuf};

#[derive(serde::Deserialize, serde::Serialize)]
pub struct LocalSetup {
    pub options: Options,
    pub mission: Option<(MissionSelection, MissionPreferences)>,
    pub request: BattleRequest,
    pub index: u32,
    pub era: String,
    /// What the recorded battle took from the craft rigs (`AdmittedWorldInfo::craft_rigs`). None in
    /// a recording of a battle without craft, or made before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub craft_rigs: Option<String>,
}
impl LocalSetup {
    /// Whether craft stop rounds and rest on their decks as in the recording.
    fn same_craft(&self, now: Option<&str>) -> bool {
        self.craft_rigs.is_none() || self.craft_rigs.as_deref() == now
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub family: GameFamily,
    pub map: String,
    pub tick: u32,
    pub quarters: u32,
    pub paused: bool,
}
impl Target {
    pub fn open(path: PathBuf, tick: u32) -> Result<Self, String> {
        let tape = Tape::open(&path).map_err(|e| e.to_string())?;
        let family = GameFamily::parse(&tape.header.family).ok_or("Unknown replay game.")?;
        let map = tape.header.map;
        if !valid_map(&map) {
            return Err("Invalid replay map.".into());
        }
        Ok(Self {
            path,
            family,
            map,
            tick: tick.min(tape.duration),
            quarters: 4,
            paused: false,
        })
    }
}

/// Every replay clock displays whole seconds. Keep its text through
/// intermediate frames, including when paused or seeking.
#[derive(Default)]
struct ClockLabel {
    stamp: Option<(usize, u32, u32, bool, bool, bool)>,
    text: String,
}

impl ClockLabel {
    fn changed(&mut self, tick: u32, speed: u32, paused: bool, seeking: bool, finished: bool) -> bool {
        let stamp = (bfe_render::hud_model2::language::active().index(), tick / 60, speed, paused, seeking, finished);
        self.stamp.replace(stamp) != Some(stamp)
    }
}

pub struct Playback {
    label: ClockLabel,
    target: Target,
    pub duration: u32,
    keys: Vec<u32>,
    pub quarters: u32,
    pub paused: bool,
    pub leave: bool,
    local: Option<(PathBuf, crate::local::thread::AdmittedWorldInfo)>,
    pub(super) seek: Option<super::replay_seek::Seek>,
    pub(super) error: Option<String>,
}
/// Elapsed recording time and interpolation time. They move together until
/// the final record, when the display still has a few buffered ticks to show.
pub(super) fn playback_deltas(dt: f64, quarters: u32, stopped: bool, at_end: bool) -> (f64, f64) {
    let elapsed = if stopped { 0. } else { dt * f64::from(quarters) / 4. };
    (if at_end { 0. } else { elapsed }, elapsed)
}

#[test]
fn playback_pause_freezes_the_display_and_eof_drains_the_last_snapshot() {
    use crate::online::clock::Clock;
    let mut clock = Clock::online();
    clock.arrive(90., 0., 3.).unwrap();
    let shown = clock.advance(0.).unwrap();
    assert!(shown < 90.);
    for quarters in [1, 4, 8, 32] {
        let dt = 1. / 60.;
        let scaled = dt * f64::from(quarters) / 4.;
        assert_eq!(playback_deltas(dt, quarters, false, false), (scaled, scaled));
        for at_end in [false, true] {
            let (read, draw) = playback_deltas(dt, quarters, true, at_end);
            assert_eq!(read, 0.);
            assert_eq!(clock.advance(draw).unwrap(), shown);
        }
    }
    for _ in 0..10 {
        let (read, draw) = playback_deltas(1. / 60., 4, false, true);
        assert_eq!(read, 0.);
        clock.advance(draw).unwrap();
    }
    assert_eq!(clock.shown, 90.);
}

impl Playback {
    fn new(tape: &Tape, target: &Target) -> Self {
        Self {
            label: ClockLabel::default(),
            target: target.clone(),
            duration: tape.duration,
            keys: tape
                .segments
                .iter()
                .filter(|s| s.key)
                .map(|s| s.tick)
                .collect(),
            quarters: target.quarters,
            paused: target.paused,
            leave: false,
            local: None,
            seek: None,
            error: None,
        }
    }

    pub fn poll_seek(
        &mut self,
        world: &mut WorldThread,
        shown: &mut Box<crate::online::receiver::Receiver>,
        catching: &mut Option<Box<crate::online::receiver::Receiver>>,
        now: &mut f64,
    ) -> Result<bool, String> {
        if let (Some(seek), Some((_, info))) = (&mut self.seek, &self.local) {
            if let Some(fresh) = seek.poll(info, self.target.family, shown, catching, now)? {
                *world = fresh;
                self.seek = None;
                world.playback_speed(if self.paused { 0 } else { self.quarters });
            }
            return Ok(true);
        }
        Ok(false)
    }
    pub fn label(&mut self, tick: u32) -> &str {
        let clock = |ticks: u32| format!("{}:{:02}", ticks / 3600, ticks / 60 % 60);
        let tick = self.seek.as_ref().map_or(tick, |s| s.tick);
        if !self.label.changed(tick, self.quarters, self.paused, self.seek.is_some(), tick >= self.duration) {
            return &self.label.text;
        }
        let rate = if self.seek.is_some() {
            super::text_language::caption("Seeking").to_owned()
        } else if tick >= self.duration {
            super::text_language::caption("Finished").to_owned()
        } else if self.paused {
            super::text_language::caption("Paused").to_owned()
        } else {
            format!("{}x", self.quarters as f32 / 4.)
        };
        self.label.text = bfe_render::say!("Replay   {time} / {duration}    {status}",
            time = clock(tick.min(self.duration)), duration = clock(self.duration), status = rate);
        &self.label.text
    }
    pub(super) fn owns_key(key: &str) -> bool {
        matches!(
            key,
            "KeyP" | "BracketLeft" | "BracketRight" | "PageUp" | "PageDown" | "F6"
        )
    }

    pub fn key(&mut self, key: &str, pressed: bool, world: &mut WorldThread) -> bool {
        if !Self::owns_key(key) {
            return false;
        }
        if !pressed {
            return true;
        }
        match key {
            "F6" => self.leave = true,
            "KeyP" => self.paused = !self.paused,
            "BracketLeft" => self.quarters = (self.quarters / 2).max(1),
            "BracketRight" => self.quarters = (self.quarters * 2).min(32),
            _ => {
                let tick = world.latest_tick() as u32;
                let to = if key == "PageDown" {
                    self.keys
                        .iter()
                        .copied()
                        .find(|v| *v > tick)
                        .unwrap_or(self.duration)
                } else {
                    self.keys
                        .iter()
                        .rev()
                        .copied()
                        .find(|v| *v < tick.saturating_sub(1))
                        .unwrap_or(0)
                };
                if let Some(stream) = &mut world.stream {
                    stream.seek(to);
                } else if let Some((root, _)) = &self.local {
                    if self.seek.is_none() {
                        match super::replay_seek::Seek::start(&self.target.path, root, to) {
                            Ok(seek) => self.seek = Some(seek),
                            Err(e) => self.error = Some(e),
                        }
                    }
                }
            }
        }
        world.playback_speed(if self.paused || self.seek.is_some() {
            0
        } else {
            self.quarters
        });
        true
    }
}
pub(super) fn valid_map(map: &str) -> bool {
    !map.is_empty()
        && map.len() <= 96
        && map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn fingerprint(root: &Path, family: GameFamily, query: &str) -> Result<String, String> {
    bfe_content_native::fingerprint::hash_for_family(
        &DirFiles::from_resolved_root(root, family),
        family,
        query,
    )
}
/// Whether the prepared data in `root` is what the recording was made with.
fn made_with(root: &Path, family: GameFamily, query: &str, recorded: &str) -> Result<bool, String> {
    let files = DirFiles::from_resolved_root(root, family);
    bfe_content_native::fingerprint::plays_recorded(&files, family, query, recorded)
}
/// The root a recorded battle is played from: the game's prepared data, else that data with the
/// mods that are on, whichever it was made with. Held while the replay reads it.
fn recorded_root(root: &Path, planned: bfe_shell::launch::PlannedBattle<'_>, query: &str, recorded: &str) -> Result<HeldRoot, String> {
    recorded_root_of(root, planned.family, query, recorded, || super::instant::battle_root(root, planned))
}
fn recorded_root_of(root: &Path, family: GameFamily, query: &str, recorded: &str, with_mods: impl FnOnce() -> HeldRoot) -> Result<HeldRoot, String> {
    let library = super::instant::content_root(root, family).into_owned();
    let read = made_with(&library, family, query, recorded);
    if read == Ok(true) {
        return Ok(HeldRoot { root: library, hold: None });
    }
    let modded = with_mods();
    if modded.root != library && made_with(&modded.root, family, query, recorded) == Ok(true) {
        return Ok(modded);
    }
    read?;
    Err("Prepared game content differs from this recording.".into())
}
pub fn enabled(settings: &AppSettingsStore) -> bool {
    settings.desktop.record_battles == Some(true)
}
pub fn record(admission: &InstantAdmission, root: &Path, dir: &Path) -> Result<(), String> {
    // Developer input playback also owns the world. Do not create a second tape for it.
    if admission.world.is_playback() { return Ok(()); }
    // The root it plays from, with the mods that are on.
    let root = admission.played.as_ref().map_or_else(|| super::instant::content_root(root, admission.family), |played| played.root.as_path().into());
    let mut setup = serde_json::to_value(&admission.setup).map_err(|e| e.to_string())?;
    if let (Some(setup), Some(rigs)) = (setup.as_object_mut(), &admission.admitted.craft_rigs) {
        setup.insert("craft_rigs".into(), rigs.as_str().into());
    }
    let header = Header {
        source: Source::InstantAction,
        family: admission.family.as_str().into(),
        map: admission.map_id.clone(),
        query: admission.admitted.query.clone(),
        simulation: network_contract::SIMULATION.into(),
        protocol: network_contract::PROTOCOL as u32,
        fingerprint: fingerprint(&root, admission.family, &admission.admitted.query)?,
        tick_rate: 60,
        setup,
    };
    let mut writer = Recorder::create(dir, &header).map_err(|e| e.to_string())?;
    writer.segment(0, true).map_err(|e| e.to_string())?;
    eprintln!("Recording Instant Action to {}", writer.path.display());
    admission.world.install_tape(Track::Record(writer));
    Ok(())
}

pub fn open(
    root: &Path,
    target: Target,
    textures: TextureOptions,
    audio_language: &str,
    scene_ready: impl FnOnce(Result<Prepared, String>),
) -> Result<InstantAdmission, String> {
    let tape = Tape::open(&target.path).map_err(|e| e.to_string())?;
    if tape.header.source != Source::InstantAction {
        return open_stream(root, target, tape, textures, audio_language, scene_ready);
    }
    if tape.header.simulation != network_contract::SIMULATION {
        return Err(say!("This battle was recorded with {recorded}. This build runs {running}.", recorded = tape.header.simulation, running = network_contract::SIMULATION));
    }
    if tape.header.protocol != network_contract::PROTOCOL as u32 {
        return Err("Unsupported replay publication format.".into());
    }
    let setup: LocalSetup =
        serde_json::from_value(tape.header.setup.clone()).map_err(|e| e.to_string())?;
    let family = target.family;
    let map_id = target.map.clone();
    if setup.options.family != family
        || setup.options.map != map_id
        || !valid_map(&map_id)
        || setup
            .mission
            .as_ref()
            .is_some_and(|(m, _)| m.family != family || m.map != map_id)
    {
        return Err("Replay admission does not name this battle.".into());
    }
    let planned = bfe_shell::launch::PlannedBattle {
        family, map: &map_id, era: Some(&setup.era), mode: &setup.options.mode,
    };
    let played = recorded_root(root, planned, &tape.header.query, &tape.header.fingerprint)?;
    let root = played.root.clone();
    let (world, admitted) = super::replay_seek::admit(&root, &setup)?;
    if admitted.query != tape.header.query {
        return Err("Replay admission differs from the recorded battle.".into());
    }
    if !setup.same_craft(admitted.craft_rigs.as_deref()) {
        return Err("Prepared game content differs from this recording.".into());
    }
    let graphics = match admitted.mission_json.as_deref() {
        Some(mission) => {
            Scene::prepare_scripted(&root, &map_id, &admitted.query, mission, textures, true, audio_language)
        }
        None => Scene::prepare_selected(&root, family, &map_id, &admitted.query, textures, true, audio_language),
    };
    scene_ready(graphics);
    let mut playback = Playback::new(&tape, &target);
    playback.local = Some((root, admitted.clone()));
    world.playback_speed(if target.paused { 0 } else { target.quarters });
    world.fast_forward_to(target.tick);
    world.install_tape(Track::Play(Records::new(tape)));
    Ok(InstantAdmission {
        request: setup.request.clone(),
        playlist_index: setup.index as usize,
        family,
        map_id,
        era: setup.era.clone(),
        mode: setup.options.mode.clone(),
        world,
        admitted,
        ai: super::battle::ai_words_of(&setup.options),
        setup: Some(setup),
        playback: Some(playback),
        played: Some(played),
    })
}

fn open_stream(
    root: &Path,
    target: Target,
    tape: Tape,
    textures: TextureOptions,
    audio_language: &str,
    scene_ready: impl FnOnce(Result<Prepared, String>),
) -> Result<InstantAdmission, String> {
    if tape.header.protocol != network_contract::PROTOCOL as u32 {
        return Err("Unsupported snapshot replay format.".into());
    }
    let setup: bfe_storage::replay::stream::Setup =
        serde_json::from_value(tape.header.setup.clone()).map_err(|e| e.to_string())?;
    if setup.scores_only {
        return Err("This recording contains public scores only.".into());
    }
    let family = target.family;
    if (family == GameFamily::Swbf2) != setup.table.is_some() {
        return Err("The recording has no matching record table.".into());
    }
    let map = target.map.clone();
    let original = tape.header.query.clone();
    let query = match family {
        GameFamily::Swbf1 => original.clone(),
        GameFamily::Swbf2 => bfe_family::swbf2::content_query(&original, &map)
            .ok_or("Invalid Battlefront II replay query.")?,
    };
    if bfe_content::mission::Query::parse(&query).get("map") != map {
        return Err("The recording names a different map.".into());
    }
    let planned = bfe_shell::launch::PlannedBattle { family, map: &map, era: Some(&setup.era), mode: &setup.mode };
    let played = recorded_root(root, planned, &query, &tape.header.fingerprint)?;
    let root = played.root.clone();
    let scene = match family {
        GameFamily::Swbf1 => Scene::prepare_online(&root, &query, textures, audio_language),
        GameFamily::Swbf2 => Scene::online_content_swbf2(&root, &map, &query, textures, None)
            .and_then(|mut c| {
                // Weapons later builds added stay out of an older recording's list.
                let named = setup.registry["registry"]["combatDefinitions"].as_array();
                let named: Vec<&str> = named.into_iter().flatten().filter_map(|name| name.as_str()).collect();
                c.follow_recorded(&named)?;
                Scene::prepare_online_content(c, &map, audio_language)
            }),
    };
    scene_ready(scene);
    let playback = Playback::new(&tape, &target);
    let era = setup.era.clone();
    let mode = setup.mode.clone();
    let world = WorldThread::from_stream(crate::online::stream_player::Player::new(
        tape,
        setup,
        target.tick,
    )?);
    let request = BattleRequest {
        family,
        map: map.clone(),
        era: Some(era.clone()),
        mode: mode.clone(),
        mission: None,
        side: None,
        playlist: None,
        ai: None,
        seed: None,
    };
    let admitted = crate::local::thread::AdmittedWorldInfo {
        space_counts: Default::default(),
        craft_rigs: None,
        wire_bounds: bfe_sim::wire::PositionBounds::LEGACY,
        query: original,
        mission_json: None,
        registry: serde_json::Value::Null,
        player_id: -1.,
    };
    Ok(InstantAdmission {
        setup: None,
        world,
        playback: Some(playback),
        request,
        playlist_index: 0,
        family,
        map_id: map,
        era,
        mode,
        admitted,
        ai: "AI of the recorded battle".to_string(),
        played: Some(played),
    })
}

pub struct ScorePlayback {
    label: ClockLabel,
    rows: Records,
    tick: f64,
    speed: u32,
    paused: bool,
    pub board: Option<crate::online::lobby::Board>,
}
impl ScorePlayback {
    pub fn open(path: &Path) -> Result<Option<Self>, String> {
        let tape = Tape::open(path).map_err(|e| e.to_string())?;
        if tape.header.source == Source::InstantAction || tape.header.setup["scores_only"] != true {
            return Ok(None);
        }
        if tape.header.protocol != network_contract::PROTOCOL as u32 {
            return Err("Unsupported score table format.".into());
        }
        Ok(Some(Self {
            label: ClockLabel::default(),
            rows: Records::new(tape),
            tick: 0.,
            speed: 4,
            paused: false,
            board: None,
        }))
    }
    pub fn advance(&mut self, dt: f64) -> Result<(), String> {
        if !self.paused {
            self.tick = (self.tick + dt.max(0.) * 15. * f64::from(self.speed))
                .min(f64::from(self.rows.tape.duration));
        }
        while let Some((tick, kind)) = self.rows.peek().map_err(|e| e.to_string())? {
            if f64::from(tick) > self.tick {
                break;
            }
            if kind != bfe_storage::replay::stream::BOARD {
                return Err("Unexpected data in a public score recording.".into());
            }
            let (_, _, payload) = self
                .rows
                .take()
                .map_err(|e| e.to_string())?
                .ok_or("Missing score table.")?;
            self.board = Some(serde_json::from_slice(payload).map_err(|e| e.to_string())?);
        }
        Ok(())
    }
    pub fn key(&mut self, code: &str) -> bool {
        match code {
            "KeyP" => self.paused = !self.paused,
            "BracketLeft" => self.speed = (self.speed / 2).max(1),
            "BracketRight" => self.speed = (self.speed * 2).min(32),
            "PageUp" | "PageDown" => {
                let mut keys = self
                    .rows
                    .tape
                    .segments
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.key);
                let to = if code == "PageUp" {
                    keys.rfind(|(_, s)| f64::from(s.tick) < self.tick - 1.)
                } else {
                    keys.find(|(_, s)| f64::from(s.tick) > self.tick)
                };
                if let Some((index, s)) = to {
                    self.tick = s.tick.into();
                    self.rows.restart(index);
                }
            }
            "Escape" | "F6" => return true,
            _ => {}
        }
        false
    }
    pub fn label(&mut self) -> &str {
        let tick = self.tick as u32;
        if !self.label.changed(tick, self.speed, self.paused, false, false) {
            return &self.label.text;
        }
        let duration = self.rows.tape.duration;
        let status = if self.paused {
            super::text_language::caption("Paused").to_owned()
        } else {
            format!("{}x", f64::from(self.speed) / 4.)
        };
        let clock = |ticks: u32| format!("{}:{:02}", ticks / 3600, ticks / 60 % 60);
        self.label.text = bfe_render::say!("Replay  {time} / {duration}   {status}     P: pause    [ / ]: speed    Page Up / Down: seek    Esc: leave",
            time = clock(tick), duration = clock(duration), status = status);
        &self.label.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_clock_reuses_text_until_the_display_changes() {
        let mut label = ClockLabel::default();
        assert!(label.changed(0, 4, false, false, false));
        assert!(!label.changed(59, 4, false, false, false));
        assert!(label.changed(60, 4, false, false, false));
        assert!(label.changed(61, 4, true, false, false));
        assert!(label.changed(61, 4, true, true, false));
        assert!(label.changed(61, 4, true, false, true));
    }

    #[test]
    fn a_recording_plays_only_with_the_craft_it_was_made_with() {
        let mut setup = LocalSetup {
            options: Options::default(),
            mission: None,
            request: BattleRequest::single("swbf2/spa7", Some("cw")).unwrap(),
            index: 0,
            era: "cw".into(),
            craft_rigs: Some("one".into()),
        };
        assert!(setup.same_craft(Some("one")));
        assert!(!setup.same_craft(Some("other")) && !setup.same_craft(None));
        // A recording of a battle without craft, or made before this was kept, says nothing of them.
        setup.craft_rigs = None;
        assert!(setup.same_craft(Some("one")) && setup.same_craft(None));
        assert!(serde_json::to_value(&setup).unwrap().get("craft_rigs").is_none());
    }

    fn textures() -> TextureOptions {
        TextureOptions { compressed: false, max_size: 4096, capabilities: 0 }
    }

    // A recording a server or a client made with an earlier preview names the digest of that time,
    // which counted the font reader's number. It opens on the same data, with the number or without,
    // and a changed class still refuses it.
    #[test]
    fn an_earlier_multiplayer_recording_opens_on_the_same_data() {
        use bfe_content_native::fingerprint::{manifest_for_family, manifest_hash};
        use sha2::{Digest, Sha256};
        const QUERY: &str = "?map=swbf2/yard&mission=yard_c&side=blue&mode=con&era=cw";
        const UNITS: &str = r#"{"units":{"pilot":{"base":"soldier","health":300}}}"#;
        let shared = |number: &str| format!(r#"{{{number}"family":"swbf2"}}"#);
        let root = std::env::temp_dir().join(format!("bfe-earlier-recording-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = GameFamily::Swbf2.content_dir(&root);
        let write = |path: &str, text: &str| {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("maps/yard/map.json", r#"{"family":"swbf2","missions":{"yard_c":{"sides":{"blue":["pilot"]}}}}"#);
        write("sides/blue/units.json", UNITS);
        let numbered = shared(r#""fontCatalogVersion":1,"#);
        write("common/common.json", &numbered);
        let query = bfe_family::swbf2::content_query(QUERY, "yard").unwrap();
        let mut rows = manifest_for_family(&DirFiles::from_resolved_root(&folder, GameFamily::Swbf2), GameFamily::Swbf2, &query).unwrap();
        let now = manifest_hash(&rows).unwrap();
        // Preview 502 hashed the numbered file's canonical text, keys in order.
        let canonical = br#"{"family":"swbf2","fontCatalogVersion":1}"#;
        rows.iter_mut().find(|(path, _)| path == "/common/common.json").unwrap().1 = Some(format!("{:x}", Sha256::digest(canonical)));
        let before = manifest_hash(&rows).unwrap();
        assert_ne!(now, before);
        let opens = |source: Source, digest: &str| {
            let header = Header {
                source, family: "swbf2".into(), map: "yard".into(), query: QUERY.into(), simulation: "bfe-sim-62".into(),
                protocol: network_contract::PROTOCOL as u32, fingerprint: digest.into(), tick_rate: 60,
                setup: serde_json::json!({"era": "cw", "mode": "con", "registry": {}, "scores_only": false, "show_names": true,
                    "table": bfe_sim::wire::revisions::Table::of(bfe_sim::wire::revisions::WRITES).text()}),
            };
            let mut recorder = Recorder::create(&root, &header).unwrap();
            let path = recorder.path.clone();
            recorder.segment(0, true).unwrap();
            recorder.record(0, 10, &[0]).unwrap();
            recorder.finish(1).unwrap();
            let mut scene = false;
            let refused = open(&root, Target::open(path, 0).unwrap(), textures(), "english", |_| scene = true).err();
            assert_eq!(scene, refused.as_deref() != Some("Prepared game content differs from this recording."), "{refused:?}");
            scene
        };
        for text in [&numbered, &shared("")] {
            write("common/common.json", text);
            for source in [Source::Server, Source::Client] {
                assert!(opens(source, &before) && opens(source, &now));
            }
        }
        write("sides/blue/units.json", &UNITS.replace("300", "310"));
        for source in [Source::Server, Source::Client] {
            assert!(!opens(source, &before) && !opens(source, &now));
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    // A recording opens on the data it was made with: the game's own with mods turned on since, or
    // the mods' that are still on. With them off, or changed, it is refused.
    #[test]
    fn a_recording_finds_the_data_it_was_made_with() {
        use bfe_content_native::fingerprint::hash_for_family;
        const QUERY: &str = "?map=swbf2/yard&mission=yard_c&side=blue&mode=con&era=cw";
        let dir = std::env::temp_dir().join(format!("bfe-recorded-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let query = bfe_family::swbf2::content_query(QUERY, "yard").unwrap();
        let data = |name: &str, health: u32| {
            let root = dir.join(name);
            let folder = GameFamily::Swbf2.content_dir(&root);
            for (path, text) in [
                ("maps/yard/map.json", r#"{"family":"swbf2","missions":{"yard_c":{"sides":{"blue":["pilot"]}}}}"#.to_string()),
                ("sides/blue/units.json", format!(r#"{{"units":{{"pilot":{{"base":"soldier","health":{health}}}}}}}"#)),
                ("common/common.json", r#"{"family":"swbf2"}"#.to_string()),
            ] {
                std::fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
                std::fs::write(folder.join(path), text).unwrap();
            }
            let digest = hash_for_family(&DirFiles::from_resolved_root(&folder, GameFamily::Swbf2), GameFamily::Swbf2, &query).unwrap();
            (root, folder, digest)
        };
        let (library, game, plain) = data("library", 300);
        let (_, mods, modded) = data("mods", 310);
        let found = |recorded: &str, on: &Path| {
            recorded_root_of(&library, GameFamily::Swbf2, &query, recorded, || HeldRoot { root: on.to_path_buf(), hold: None }).map(|held| held.root)
        };
        assert_eq!(found(&plain, &mods), Ok(game.clone()));
        assert_eq!(found(&modded, &mods), Ok(mods.clone()));
        for (recorded, on) in [(&modded, &game), (&"other".to_string(), &mods)] {
            assert_eq!(found(recorded, on), Err("Prepared game content differs from this recording.".into()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Opens each recording in `BFE_RECORDINGS` (a folder) on the prepared data in `BFE_CONTENT_DIR`
    /// it was made with, scene and all.
    #[test]
    #[ignore = "requires BFE_RECORDINGS and BFE_CONTENT_DIR"]
    fn real_recordings_open_on_the_data_they_were_made_with() {
        let folder = |name| std::path::PathBuf::from(std::env::var_os(name).unwrap());
        let root = folder("BFE_CONTENT_DIR");
        let mut opened = 0;
        for path in std::fs::read_dir(folder("BFE_RECORDINGS")).unwrap().map(|entry| entry.unwrap().path()) {
            let target = Target::open(path.clone(), 0).unwrap();
            let mut scene = None;
            let result = open(&root, target, textures(), "english", |ready| scene = Some(ready.map(|_| ()))).map(|_| ());
            println!("{}: {result:?}, scene {scene:?}", path.display());
            assert!(result.is_ok() && scene == Some(Ok(())), "{}", path.display());
            opened += 1;
        }
        assert!(opened > 0);
    }
}
